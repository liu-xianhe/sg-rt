//! 实时图执行（GraphRt）与引擎线程：由声卡时钟（或空设备墙钟）持续驱动调度片，
//! 从输入一直处理到输出；没有「预览渲染 / 导出」这条离线路径。

use super::catalog::node_def;
use super::compile;
use super::*;
use crate::audio::OutputFace;
use crate::nodes::{create_processor, ProcessCtx, Processor};
use crate::scripting;
use crate::scripting::Contract;
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

// ---------------------------------------------------------------------------
// 遥测（引擎线程写，界面线程读）
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Default)]
pub struct MeterInfo {
    pub rms_db: f32,
    pub peak_db: f32,
    pub active: bool,
}

#[derive(Clone, Debug, Default)]
pub struct Telemetry {
    pub running: bool,
    pub status: String,
    pub sample_rate: f64,
    pub slice_ms: f64,
    pub frames: u64,
    pub slices: u64,
    pub cpu_load: f32,
    pub engine_ms: f32,
    pub underruns: u64,
    pub latency_ms: f32,
    pub device: String,
    pub meters: HashMap<String, MeterInfo>,
    pub analyzers: HashMap<String, AnalyzerData>,
    pub images: HashMap<String, std::sync::Arc<crate::engine::DecodedImage>>,
    pub recordings: HashMap<String, std::sync::Arc<crate::engine::RecorderData>>,
    pub fifths: HashMap<String, std::sync::Arc<crate::engine::FifthData>>,
    pub interval_buffers: HashMap<String, std::sync::Arc<crate::engine::IntervalBufferData>>,
    pub scopes: HashMap<String, std::sync::Arc<crate::engine::ScopeData>>,
    pub readings: HashMap<String, HashMap<String, f64>>,
    pub variables: HashMap<String, HashMap<String, f64>>,
    pub diagnostics: Vec<Diagnostic>,
    pub node_errors: HashMap<String, String>,
    pub output_paths: Vec<String>,
    pub seq: u64,
}

#[derive(Clone, Debug, Default)]
struct MeterAcc {
    sum_sq: f64,
    peak: f64,
    count: u64,
}

impl MeterAcc {
    fn add_signal(&mut self, sig: &Signal) {
        match &sig.data {
            Data::Real(v) => {
                for &x in v {
                    let a = x as f64;
                    self.sum_sq += a * a;
                    self.peak = self.peak.max(a.abs());
                    self.count += 1;
                }
            }
            Data::Complex(v) => {
                for z in v {
                    let m = (z.re as f64).hypot(z.im as f64);
                    self.sum_sq += m * m;
                    self.peak = self.peak.max(m);
                    self.count += 1;
                }
            }
            _ => {}
        }
    }

    /// 按声道缓冲累加电平（用于设备输出这类不产出下游信号的终端节点）。
    fn add_channels(&mut self, chans: &[Vec<f32>]) {
        for ch in chans {
            for &x in ch {
                let a = x as f64;
                self.sum_sq += a * a;
                self.peak = self.peak.max(a.abs());
                self.count += 1;
            }
        }
    }

    fn finish(&self) -> Option<MeterInfo> {
        if self.count == 0 {
            return None;
        }
        let mean = self.sum_sq / self.count as f64;
        let rms_db = if mean <= 1e-12 { -120.0 } else { (10.0 * mean.log10()) as f32 };
        let peak_db = if self.peak <= 1e-9 { -120.0 } else { (20.0 * self.peak.log10()) as f32 };
        Some(MeterInfo {
            rms_db,
            peak_db,
            active: true,
        })
    }
}

// ---------------------------------------------------------------------------
// 实时图
// ---------------------------------------------------------------------------

struct NodeRt {
    input_order: Vec<String>,
    output_order: Vec<String>,
    output_descs: HashMap<String, Descriptor>,
    bypassed: bool,
    is_sink: bool,
    sink_rate: f64,
}

/// 节点“语义指纹”：类型、参数、脚本定义与解析后的输入/输出端口描述符。
/// 不包含坐标、显示名与旁路开关 —— 拖动位置或切换旁路不会重建处理器、不会中断声音。
fn node_signature(node: &Node, ni: &compile::NodeInfo) -> String {
    let mut s = String::with_capacity(256);
    s.push_str(&node.ty);
    s.push('\u{1f}');
    s.push_str(&serde_json::to_string(&node.params).unwrap_or_default());
    s.push('\u{1f}');
    s.push_str(&serde_json::to_string(&node.script).unwrap_or_default());
    for (tag, order, map) in [
        ("in", &ni.input_order, &ni.inputs),
        ("out", &ni.output_order, &ni.outputs),
    ] {
        for p in order {
            // mod:* 控制端口连接只改变实时调制信号，不应触发处理器重建（保持相位/状态连续）
            if tag == "in" && compile::is_mod_port(p) {
                continue;
            }
            s.push('\u{1e}');
            s.push_str(tag);
            s.push(':');
            s.push_str(p);
            s.push('=');
            s.push_str(
                &serde_json::to_string(&map.get(p).and_then(|d| d.as_ref())).unwrap_or_default(),
            );
        }
    }
    s
}

/// 一个可调制参数（`mod:<key>` 输入端口）的运行时描述。
struct ModSpec {
    port: String,
    key: String,
    /// 节点参数里配置的基准值（未连接控制信号时的值）
    base: f64,
    min: Option<f64>,
    max: Option<f64>,
}

fn value_f64(v: &serde_json::Value) -> Option<f64> {
    match v {
        serde_json::Value::Number(n) => n.as_f64(),
        serde_json::Value::String(s) => s.parse::<f64>().ok(),
        serde_json::Value::Bool(b) => Some(if *b { 1.0 } else { 0.0 }),
        _ => None,
    }
}

/// 读取参数的基准值与取值范围（目录参数取 min/max，脚本参数无范围）。
fn mod_param_spec(node: &Node, key: &str) -> (f64, Option<f64>, Option<f64>) {
    if node.ty == "script" {
        let contract = node
            .script
            .as_ref()
            .and_then(|s| s.contract.as_ref())
            .and_then(|v| Contract::from_value(v).ok());
        let contract_default = contract
            .as_ref()
            .and_then(|c| c.params.iter().find(|p| p.name == key))
            .and_then(|p| p.default.as_f64());
        let base = node
            .params
            .get(key)
            .and_then(value_f64)
            .or(contract_default)
            .unwrap_or(0.0);
        return (base, None, None);
    }
    if let Some(def) = node_def(&node.ty) {
        let p = def.params.iter().find(|p| p.key == key);
        let base = node
            .params
            .get(key)
            .and_then(value_f64)
            .or_else(|| p.and_then(|p| p.default.as_ref()).and_then(value_f64))
            .unwrap_or(0.0);
        (base, p.and_then(|p| p.min), p.and_then(|p| p.max))
    } else {
        (node.params.get(key).and_then(value_f64).unwrap_or(0.0), None, None)
    }
}

/// 把某个设备输出节点的采样（可能不是引擎采样率）线性重采样到引擎时间轴。
struct SinkRes {
    ratio: f64, // 输入帧 / 输出帧
    frac: f64,
    pending: VecDeque<[f32; 2]>,
}

impl SinkRes {
    fn new(ratio: f64) -> Self {
        Self {
            ratio,
            frac: 0.0,
            pending: VecDeque::new(),
        }
    }
}

pub struct GraphRt {
    order: Vec<String>,
    info: HashMap<String, NodeRt>,
    conn_map: HashMap<(String, String), (String, String)>,
    procs: HashMap<String, Box<dyn Processor>>,
    failed: HashSet<String>,
    rate_bits: Vec<u64>,
    remainders: HashMap<u64, f64>,
    slice_index: u64,
    slice_ms: f64,
    sample_rate: f64,
    cache: HashMap<(String, String), Rc<Signal>>,
    sink_res: HashMap<String, SinkRes>,
    meter_acc: HashMap<String, MeterAcc>,
    diags: Vec<Diagnostic>,
    node_errors: HashMap<String, String>,
    project_dir: Option<PathBuf>,
    engine_bits: u64,
    /// 每个节点用于判断热重建时能否沿用处理器实例的语义指纹
    sigs: HashMap<String, String>,
    /// 每个节点的可调制参数列表（控制输入端口 → 参数 key / 基准值 / 范围）
    mod_map: HashMap<String, Vec<ModSpec>>,
}

impl GraphRt {
    pub fn build(project: &Project, trusted: &[String], project_dir: Option<PathBuf>) -> Result<Self, Vec<Diagnostic>> {
        Self::build_with(project, trusted, project_dir, None)
    }

    /// 热重建：用新工程构建图，同时尽量沿用旧图中配置未变节点的处理器实例，
    /// 保留振荡器相位、文件播放位置、滤波器状态与录制文件句柄，避免连线/旁路等编辑导致“重新播放”。
    /// 若新图校验失败，返回 Err 且不改动 `prev`，调用方可继续让旧图实时输出（不断流）。
    pub fn build_from(
        project: &Project,
        trusted: &[String],
        project_dir: Option<PathBuf>,
        prev: &mut GraphRt,
    ) -> Result<Self, Vec<Diagnostic>> {
        Self::build_with(project, trusted, project_dir, Some(prev))
    }

    fn build_with(
        project: &Project,
        trusted: &[String],
        project_dir: Option<PathBuf>,
        mut prev: Option<&mut GraphRt>,
    ) -> Result<Self, Vec<Diagnostic>> {
        let analysis = compile::analyze(project);
        if !analysis.ok {
            return Err(analysis.diagnostics);
        }
        // 实时系统里所有节点都持续运行（包括暂时没有接到输出的支路），
        // 这样断开/重连连线时信号源不会停下或从头开始。
        let order: Vec<String> = analysis.order.clone();

        let mut conn_map: HashMap<(String, String), (String, String)> = HashMap::new();
        for c in &project.connections {
            conn_map
                .entry((c.to.node.clone(), c.to.port.clone()))
                .or_insert((c.from.node.clone(), c.from.port.clone()));
        }

        let mut diags = analysis.diagnostics.clone();
        let mut node_errors: HashMap<String, String> = HashMap::new();
        let mut procs: HashMap<String, Box<dyn Processor>> = HashMap::new();
        let mut info: HashMap<String, NodeRt> = HashMap::new();
        let mut sink_res: HashMap<String, SinkRes> = HashMap::new();
        let mut sigs: HashMap<String, String> = HashMap::new();
        let mut mod_map: HashMap<String, Vec<ModSpec>> = HashMap::new();
        let sample_rate = project.sample_rate();
        let slice_ms = project.slice_ms();

        for id in &order {
            let ni = &analysis.nodes[id];
            let Some(node) = project.node(id) else { continue };
            let in_desc = ni.input_order.first().and_then(|p| ni.inputs.get(p)).and_then(|d| d.clone());
            let is_sink = node.ty == "device_output";
            let output_descs: HashMap<String, Descriptor> = ni
                .outputs
                .iter()
                .filter_map(|(p, d)| d.clone().map(|d| (p.clone(), d)))
                .collect();
            let mods: Vec<ModSpec> = ni
                .input_order
                .iter()
                .filter_map(|p| {
                    compile::mod_port_key(p).map(|key| {
                        let (base, min, max) = mod_param_spec(node, key);
                        ModSpec {
                            port: p.clone(),
                            key: key.to_string(),
                            base,
                            min,
                            max,
                        }
                    })
                })
                .collect();
            if !mods.is_empty() {
                mod_map.insert(id.clone(), mods);
            }
            let sig = node_signature(node, ni);
            sigs.insert(id.clone(), sig.clone());
            info.insert(
                id.clone(),
                NodeRt {
                    input_order: ni.input_order.clone(),
                    output_order: ni.output_order.clone(),
                    output_descs,
                    bypassed: ni.bypassed,
                    is_sink,
                    sink_rate: in_desc.as_ref().map(|d| d.sample_rate).unwrap_or(sample_rate),
                },
            );

            // 脚本未受信任时不执行，也不沿用旧处理器
            if !ni.bypassed && ni.ready && node.ty == "script" {
                let source = node.script.as_ref().map(|s| s.source.as_str()).unwrap_or("");
                let hash = scripting::sha256_hex(source);
                if !trusted.iter().any(|h| h == &hash) {
                    diags.push(
                        Diagnostic::warning(
                            "script_untrusted",
                            "脚本未受信任：在检查器里审阅源码并「信任并运行」后才会执行；当前输出静音",
                        )
                        .at_node(id),
                    );
                    continue;
                }
            }

            if !ni.bypassed && !ni.ready {
                // 新图里该节点暂时无法解析（如上游类型变化）：不占用旧处理器，
                // 留在旧图里由 finish_leftovers 统一收尾（避免录制文件句柄悬空）。
                continue;
            }

            // 配置与端口描述符都没变 → 沿用旧处理器（保留相位/播放进度/滤波状态等）
            let carried = prev
                .as_deref_mut()
                .filter(|pg| pg.sigs.get(id).map(|s| s == &sig).unwrap_or(false))
                .and_then(|pg| {
                    let p = pg.procs.remove(id)?;
                    let res = if is_sink { pg.sink_res.remove(id) } else { None };
                    Some((p, res))
                });

            if ni.bypassed {
                // 旁路时处理器不运行，但仍保留其实例，解除旁路后可无缝恢复状态。
                if let Some((p, res)) = carried {
                    procs.insert(id.clone(), p);
                    if let Some(r) = res {
                        sink_res.insert(id.clone(), r);
                    }
                }
                continue;
            }
            if let Some((p, res)) = carried {
                procs.insert(id.clone(), p);
                if is_sink {
                    let ratio = info
                        .get(id)
                        .map(|n| n.sink_rate / sample_rate)
                        .unwrap_or(1.0);
                    match res {
                        Some(mut r) if (r.ratio - ratio).abs() < 1e-12 => {
                            r.ratio = ratio;
                            sink_res.insert(id.clone(), r);
                        }
                        _ => {
                            sink_res.insert(id.clone(), SinkRes::new(ratio));
                        }
                    }
                }
                continue;
            }

            let input_descs: Vec<Option<Descriptor>> = ni
                .input_order
                .iter()
                .map(|p| ni.inputs.get(p).and_then(|d| d.clone()))
                .collect();
            let output_descs_v: Vec<Option<Descriptor>> = ni
                .output_order
                .iter()
                .map(|p| ni.outputs.get(p).and_then(|d| d.clone()))
                .collect();
            match create_processor(node, &input_descs, &output_descs_v) {
                Ok(p) => {
                    if is_sink {
                        let r = ni
                            .input_order
                            .first()
                            .and_then(|p| ni.inputs.get(p))
                            .and_then(|d| d.as_ref())
                            .map(|d| d.sample_rate)
                            .unwrap_or(sample_rate);
                        sink_res.insert(id.clone(), SinkRes::new(r / sample_rate));
                    }
                    procs.insert(id.clone(), p);
                }
                Err(e) => {
                    node_errors.insert(id.clone(), e.clone());
                    diags.push(Diagnostic::error("node_init_error", format!("节点初始化失败：{e}")).at_node(id));
                }
            }
        }

        // 所有流速率域与余数累加器（与旧调度一致的帧数计算，保证节点行为不变）
        let mut set: HashSet<u64> = HashSet::new();
        set.insert(sample_rate.to_bits());
        for ni in analysis.nodes.values() {
            for d in ni.inputs.values().flatten().chain(ni.outputs.values().flatten()) {
                if !matches!(d.kind, SampleKind::Control | SampleKind::Interval)
                    && d.sample_rate > 0.0
                    && d.sample_rate.is_finite()
                {
                    set.insert(d.sample_rate.to_bits());
                }
            }
        }
        let mut rate_bits: Vec<u64> = set.into_iter().collect();
        rate_bits.sort_unstable();
        let mut remainders: HashMap<u64, f64> = rate_bits.iter().map(|b| (*b, 0.0)).collect();
        let (slice_index, prev_remainders) = match prev.as_deref() {
            Some(pg) => (pg.slice_index, Some(&pg.remainders)),
            None => (0, None),
        };
        if let Some(prev_rem) = prev_remainders {
            for b in &rate_bits {
                if let Some(v) = prev_rem.get(b) {
                    remainders.insert(*b, *v);
                }
            }
        }

        Ok(Self {
            order,
            info,
            conn_map,
            procs,
            failed: HashSet::new(),
            rate_bits,
            remainders,
            slice_index,
            slice_ms,
            sample_rate,
            cache: HashMap::new(),
            sink_res,
            meter_acc: HashMap::new(),
            diags,
            node_errors,
            project_dir,
            engine_bits: sample_rate.to_bits(),
            sigs,
            mod_map,
        })
    }

    /// 旧图中未被新图沿用的处理器（节点被删除或配置改变）在此收尾：
    /// 文件输出回填 WAV 头/刷盘，并记录其路径。
    pub fn finish_leftovers(&mut self, telemetry: &mut Telemetry) {
        let empty: HashMap<u64, usize> = HashMap::new();
        let ctx = ProcessCtx {
            slice_index: self.slice_index,
            slice_frames: &empty,
            slice_ms: self.slice_ms,
            write_files: true,
            project_dir: self.project_dir.as_deref(),
        };
        let leftovers: Vec<(String, Box<dyn Processor>)> = self.procs.drain().collect();
        for (id, mut p) in leftovers {
            if let Err(e) = p.finish(&ctx) {
                telemetry.diagnostics.push(
                    Diagnostic::error("output_error", format!("输出收尾失败：{e}")).at_node(&id),
                );
            }
            if let Some(path) = p.output_path() {
                if !telemetry.output_paths.contains(&path) {
                    telemetry.output_paths.push(path);
                }
            }
        }
    }

    pub fn sample_rate(&self) -> f64 {
        self.sample_rate
    }

    pub fn slice_ms(&self) -> f64 {
        self.slice_ms
    }

    fn silence_for(desc: &Descriptor, ctx: &ProcessCtx) -> Signal {
        let frames = match desc.kind {
            SampleKind::Stream => ctx.frames_for(desc.sample_rate),
            _ => 0,
        };
        Signal::silence(desc, frames)
    }

    /// 处理一个调度片，返回交给声卡的立体声交织采样（引擎采样率）与本片帧数。
    pub fn step(&mut self) -> (Vec<f32>, usize) {
        let slice_seconds = self.slice_ms / 1000.0;
        let mut slice_frames: HashMap<u64, usize> = HashMap::new();
        for bits in &self.rate_bits {
            let rate = f64::from_bits(*bits);
            let exact = rate * slice_seconds;
            let rem = self.remainders.get(bits).copied().unwrap_or(0.0);
            let total = exact + rem;
            let n = total.floor().max(0.0) as usize;
            self.remainders.insert(*bits, total - n as f64);
            slice_frames.insert(*bits, n);
        }
        let engine_frames = slice_frames.get(&self.engine_bits).copied().unwrap_or(0);
        let slice_index = self.slice_index;
        self.slice_index += 1;

        let ctx = ProcessCtx {
            slice_index,
            slice_frames: &slice_frames,
            slice_ms: self.slice_ms,
            // 实时模式下文件输出逐片流式写盘，不依赖此开关
            write_files: true,
            project_dir: self.project_dir.as_deref(),
        };

        self.cache.clear();
        let order_len = self.order.len();
        for oi in 0..order_len {
            let id = self.order[oi].clone();
            let Some(ni) = self.info.get(&id) else { continue };
            let input_order = ni.input_order.clone();
            let output_order = ni.output_order.clone();
            let bypassed = ni.bypassed;
            let inputs: Vec<Option<Signal>> = input_order
                .iter()
                .map(|p| {
                    self.conn_map
                        .get(&(id.clone(), p.clone()))
                        .and_then(|(sn, sp)| self.cache.get(&(sn.clone(), sp.clone())).cloned())
                        .map(|rc| (*rc).clone())
                })
                .collect();

            let mod_updates: Vec<(String, f64)> = self
                .mod_map
                .get(&id)
                .map(|mods| {
                    mods.iter()
                        .map(|m| {
                            let ctrl = input_order
                                .iter()
                                .position(|p| p == &m.port)
                                .and_then(|idx| inputs.get(idx))
                                .and_then(|o| o.as_ref())
                                .and_then(|s| match &s.data {
                                    Data::Control(v) => Some(*v as f64),
                                    _ => None,
                                })
                                .unwrap_or(0.0);
                            let mut v = m.base + ctrl;
                            if !v.is_finite() {
                                v = m.base;
                            }
                            if let Some(mn) = m.min {
                                v = v.max(mn);
                            }
                            if let Some(mx) = m.max {
                                v = v.min(mx);
                            }
                            (m.key.clone(), v)
                        })
                        .collect()
                })
                .unwrap_or_default();

            let mut produced: Vec<Option<Signal>> = Vec::with_capacity(output_order.len());

            if bypassed {
                // 旁路：第一输出 = 第一输入（描述符换成本节点输出），其余静音
                for (idx, op) in output_order.iter().enumerate() {
                    let out_desc = ni.output_descs.get(op).cloned();
                    let sig = if idx == 0 {
                        inputs
                            .iter()
                            .flatten()
                            .next()
                            .cloned()
                            .map(|mut s| {
                                if let Some(d) = &out_desc {
                                    s.desc = d.clone();
                                }
                                s
                            })
                    } else {
                        None
                    };
                    produced.push(Some(sig.unwrap_or_else(|| match &out_desc {
                        Some(d) => Self::silence_for(d, &ctx),
                        None => Signal {
                            desc: Descriptor::stream(Format::Real, 1, 48000.0),
                            data: Data::Silent,
                        },
                    })));
                }
            } else if self.procs.contains_key(&id) && !self.failed.contains(&id) {
                let result = {
                    let proc = self.procs.get_mut(&id).unwrap();
                    // 把本片的调制值写入处理器（未连接 mod 端口时即基准值，断开后自动复位）
                    for (k, v) in &mod_updates {
                        proc.set_param(k, *v);
                    }
                    proc.process(inputs, &ctx)
                };
                match result {
                    Ok(outs) => {
                        for (idx, op) in output_order.iter().enumerate() {
                            let desc = ni.output_descs.get(op).cloned();
                            let sig = match outs.get(idx) {
                                Some(s) => s.clone(),
                                None => match desc {
                                    Some(d) => Self::silence_for(&d, &ctx),
                                    None => Signal {
                                        desc: Descriptor::stream(Format::Real, 1, 48000.0),
                                        data: Data::Silent,
                                    },
                                },
                            };
                            produced.push(Some(sig));
                        }
                    }
                    Err(e) => {
                        self.failed.insert(id.clone());
                        self.node_errors.insert(id.clone(), e.clone());
                        self.diags.push(
                            Diagnostic::error("runtime_error", format!("节点运行错误：{e}")).at_node(&id),
                        );
                        for op in output_order.iter() {
                            if let Some(d) = ni.output_descs.get(op) {
                                produced.push(Some(Self::silence_for(d, &ctx)));
                            }
                        }
                    }
                }
            } else {
                for op in output_order.iter() {
                    if let Some(d) = ni.output_descs.get(op) {
                        produced.push(Some(Self::silence_for(d, &ctx)));
                    }
                }
            }

            for (idx, op) in output_order.iter().enumerate() {
                if let Some(Some(sig)) = produced.get(idx) {
                    let acc = self.meter_acc.entry(id.clone()).or_default();
                    acc.add_signal(sig);
                    self.cache.insert((id.clone(), op.clone()), Rc::new(sig.clone()));
                }
            }
        }

        // 混合所有设备输出 → 引擎采样率立体声
        let mut mix = vec![0.0f32; engine_frames * 2];
        let sink_ids: Vec<String> = self
            .order
            .iter()
            .filter(|id| self.info.get(*id).map(|n| n.is_sink && !n.bypassed).unwrap_or(false))
            .cloned()
            .collect();
        for id in sink_ids {
            let Some(proc) = self.procs.get_mut(&id) else { continue };
            let Some(samples) = proc.sink_samples() else { continue };
            if samples.is_empty() || samples[0].is_empty() {
                continue;
            }
            self.meter_acc.entry(id.clone()).or_default().add_channels(&samples);
            let in_ch = samples.len();
            let in_frames = samples[0].len();
            let sink_rate = self.info.get(&id).map(|n| n.sink_rate).unwrap_or(self.sample_rate);
            if (sink_rate - self.sample_rate).abs() < 0.5 {
                let n = engine_frames.min(in_frames);
                for f in 0..n {
                    let l = samples[0][f];
                    let r = if in_ch > 1 { samples[1][f] } else { l };
                    mix[f * 2] += l;
                    mix[f * 2 + 1] += r;
                }
            } else {
                // 线性重采样：用 pending 队列保留跨片帧，输出数量跟随引擎片长
                let ratio = sink_rate / self.sample_rate;
                let res = self
                    .sink_res
                    .entry(id.clone())
                    .or_insert_with(|| SinkRes::new(ratio));
                res.ratio = ratio;
                for f in 0..in_frames {
                    let l = samples[0][f];
                    let r = if in_ch > 1 { samples[1][f] } else { l };
                    res.pending.push_back([l, r]);
                }
                let mut pos = res.frac;
                let mut emitted = 0usize;
                for f in 0..engine_frames {
                    let i0 = pos.floor() as usize;
                    if i0 + 1 >= res.pending.len() {
                        break;
                    }
                    let t = (pos - i0 as f64) as f32;
                    let a = res.pending[i0];
                    let b = res.pending[i0 + 1];
                    mix[f * 2] += a[0] + (b[0] - a[0]) * t;
                    mix[f * 2 + 1] += a[1] + (b[1] - a[1]) * t;
                    pos += ratio;
                    emitted += 1;
                }
                let total = res.frac + emitted as f64 * ratio;
                let consumed = (total.floor() as usize).min(res.pending.len());
                res.pending.drain(..consumed);
                res.frac = total - consumed as f64;
            }
        }
        (mix, engine_frames)
    }

    /// 收尾：通知各处理器（文件输出在此完成 WAV 头回填 / flush）。
    pub fn finish(&mut self, telemetry: &mut Telemetry) {
        let empty: HashMap<u64, usize> = HashMap::new();
        let ctx = ProcessCtx {
            slice_index: self.slice_index,
            slice_frames: &empty,
            slice_ms: self.slice_ms,
            write_files: true,
            project_dir: self.project_dir.as_deref(),
        };
        for id in &self.order {
            if let Some(p) = self.procs.get_mut(id) {
                if let Err(e) = p.finish(&ctx) {
                    self.node_errors.insert(id.clone(), e.clone());
                    self.diags
                        .push(Diagnostic::error("output_error", format!("输出收尾失败：{e}")).at_node(id));
                }
                if let Some(path) = p.output_path() {
                    if !telemetry.output_paths.contains(&path) {
                        telemetry.output_paths.push(path);
                    }
                }
            }
        }
        telemetry.node_errors = self.node_errors.clone();
        telemetry.diagnostics = self.diags.clone();
    }

    /// 把当前窗口的计量、观测数据、读数与变量写入遥测快照。
    pub fn collect(&mut self, t: &mut Telemetry) {
        t.meters.clear();
        for (id, acc) in self.meter_acc.drain() {
            if let Some(m) = acc.finish() {
                t.meters.insert(id, m);
            }
        }
        t.analyzers.clear();
        t.images.clear();
        t.recordings.clear();
        t.fifths.clear();
        t.interval_buffers.clear();
        t.scopes.clear();
        t.readings.clear();
        t.variables.clear();
        for id in &self.order {
            if let Some(p) = self.procs.get(id) {
                let r = p.readings();
                if !r.is_empty() {
                    t.readings.insert(id.clone(), r);
                }
                let v = p.vars();
                if !v.is_empty() {
                    t.variables.insert(id.clone(), v);
                }
                if let Some(a) = p.analyzer() {
                    t.analyzers.insert(id.clone(), a);
                }
                if let Some(img) = p.image() {
                    t.images.insert(id.clone(), img);
                }
                if let Some(rec) = p.recording() {
                    t.recordings.insert(id.clone(), rec);
                }
                if let Some(fifth) = p.fifth() {
                    t.fifths.insert(id.clone(), fifth);
                }
                if let Some(buf) = p.interval_buffer() {
                    t.interval_buffers.insert(id.clone(), buf);
                }
                if let Some(scope) = p.scope() {
                    t.scopes.insert(id.clone(), scope);
                }
                if let Some(path) = p.output_path() {
                    if !t.output_paths.contains(&path) {
                        t.output_paths.push(path);
                    }
                }
            }
        }
        t.diagnostics = self.diags.clone();
        t.node_errors = self.node_errors.clone();
    }
}

// ---------------------------------------------------------------------------
// 引擎线程
// ---------------------------------------------------------------------------

pub enum EngineCmd {
    Rebuild {
        project: Project,
        trusted: Vec<String>,
        project_dir: Option<PathBuf>,
    },
}

pub struct EngineHandle {
    pub stop: Arc<AtomicBool>,
    /// 暂停标志：为 true 时引擎线程不推进图（冻结全部节点内部状态，相位/文件进度/滤波状态保留），
    /// 只向输出环写静音保持声卡节奏；清零后从暂停处继续。复位则由上层停掉并重新启动引擎，
    /// 并保持复位前的播放 / 暂停状态（暂停态复位后从起点冻结，不推进任何采样）。
    pub paused: Arc<AtomicBool>,
    pub tx: Sender<EngineCmd>,
    pub join: Option<JoinHandle<()>>,
    pub telemetry: Arc<Mutex<Telemetry>>,
}

impl EngineHandle {
    /// 暂停 / 继续（true = 暂停；false = 从暂停处继续）。
    pub fn set_paused(&self, paused: bool) {
        self.paused.store(paused, Ordering::SeqCst);
    }

    pub fn is_paused(&self) -> bool {
        self.paused.load(Ordering::SeqCst)
    }

    pub fn rebuild(&self, project: Project, trusted: Vec<String>, project_dir: Option<PathBuf>) {
        let _ = self.tx.send(EngineCmd::Rebuild {
            project,
            trusted,
            project_dir,
        });
    }

    pub fn shutdown(mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(j) = self.join.take() {
            let _ = j.join();
        }
    }
}

impl Drop for EngineHandle {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(j) = self.join.take() {
            let _ = j.join();
        }
    }
}

/// 输出跟随器：把引擎采样率的立体声块重采样到声卡采样率/声道，写进无锁输出环。
struct OutFeed {
    producer: rtrb::Producer<f32>,
    dev_rate: f64,
    dev_ch: usize,
    engine_rate: f64,
    ratio: f64, // 设备帧 / 引擎帧
    frac: f64,
    pending: VecDeque<[f32; 2]>,
}

impl OutFeed {
    fn new(face: OutputFace, engine_rate: f64) -> Self {
        let dev_rate = face.info.sample_rate as f64;
        Self {
            producer: face.producer,
            dev_rate,
            dev_ch: face.info.channels.max(1) as usize,
            engine_rate: engine_rate.max(1.0),
            ratio: dev_rate / engine_rate.max(1.0),
            frac: 0.0,
            pending: VecDeque::new(),
        }
    }

    fn set_engine_rate(&mut self, rate: f64) {
        self.engine_rate = rate.max(1.0);
        self.ratio = self.dev_rate / self.engine_rate;
        self.frac = 0.0;
        self.pending.clear();
    }

    fn needed_slots(&self, nominal_engine_frames: usize) -> usize {
        // 一片最多产生的设备帧上限（包含 pending 里最好情况的一帧与取整余量）
        let est = (nominal_engine_frames as f64 * self.ratio).ceil() as usize + 2;
        est * self.dev_ch + 8
    }

    fn push_block(&mut self, block: &[f32], frames: usize) {
        for f in 0..frames {
            let l = *block.get(f * 2).unwrap_or(&0.0);
            let r = *block.get(f * 2 + 1).unwrap_or(&l);
            self.pending.push_back([l, r]);
        }
        // 先算出这一步能产出的设备帧（不超过 pending 可插值范围），再一次性写入环形缓冲
        let mut frames_out: Vec<(f32, f32)> = Vec::new();
        let mut pos = self.frac;
        loop {
            let len = self.pending.len();
            if len < 2 || pos >= (len as f64 - 1.0) {
                break;
            }
            let i0 = pos.floor() as usize;
            let t = (pos - i0 as f64) as f32;
            let a = self.pending[i0];
            let b = self.pending[i0 + 1];
            frames_out.push((a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t));
            pos += self.ratio;
            if frames_out.len() > 1_000_000 {
                break;
            }
        }
        let emitted = frames_out.len();
        let total = self.frac + emitted as f64 * self.ratio;
        let consumed = (total.floor() as usize).min(self.pending.len());
        self.pending.drain(..consumed);
        self.frac = total - consumed as f64;

        if self.producer.slots() >= frames_out.len() * self.dev_ch {
            for (l, r) in frames_out {
                for c in 0..self.dev_ch {
                    let x = if self.dev_ch == 1 {
                        (l + r) * 0.5
                    } else if c % 2 == 0 {
                        l
                    } else {
                        r
                    };
                    let _ = self.producer.push(x);
                }
            }
        }
        // 环形缓冲不够（理论上不会发生，因为调用前已按槽位等待）则丢弃本块输出
    }
}

fn spawn_engine_thread(
    initial: Project,
    trusted: Vec<String>,
    project_dir: Option<PathBuf>,
    face: Option<OutputFace>,
    underruns: Arc<AtomicU64>,
    latency_ms: f32,
    device_label: String,
    start_paused: bool,
) -> EngineHandle {
    let stop = Arc::new(AtomicBool::new(false));
    let paused = Arc::new(AtomicBool::new(start_paused));
    let paused_t = paused.clone();
    let telemetry = Arc::new(Mutex::new(Telemetry {
        running: true,
        status: "正在启动…".into(),
        sample_rate: initial.sample_rate(),
        slice_ms: initial.slice_ms(),
        device: device_label,
        latency_ms,
        ..Default::default()
    }));
    let (tx, rx) = std::sync::mpsc::channel::<EngineCmd>();
    let stop_t = stop.clone();
    let tel_t = telemetry.clone();
    let join = thread::Builder::new()
        .name("sg-rt-engine".into())
        .spawn(move || {
            engine_thread(
                initial,
                trusted,
                project_dir,
                face,
                underruns,
                latency_ms,
                stop_t,
                paused_t,
                rx,
                tel_t,
            );
        })
        .expect("无法启动实时引擎线程");
    EngineHandle {
        stop,
        paused,
        tx,
        join: Some(join),
        telemetry,
    }
}

fn publish_snapshot(
    tel: &Arc<Mutex<Telemetry>>,
    graph: Option<&mut GraphRt>,
    sample_rate: f64,
    slice_ms: f64,
    frames: u64,
    slices: u64,
    load: f32,
    engine_ms: f32,
    underruns: &Arc<AtomicU64>,
    latency_ms: f32,
    has_device: bool,
    pending_diags: Option<&[Diagnostic]>,
    paused: bool,
) {
    let Ok(mut t) = tel.lock() else { return };
    let has_graph = graph.is_some();
    if let Some(g) = graph {
        g.collect(&mut t);
    }
    if let Some(d) = pending_diags {
        t.diagnostics = d.to_vec();
    }
    let stale_error = pending_diags
        .map(|d| d.iter().any(|x| x.severity == "error"))
        .unwrap_or(false);
    t.running = true;
    t.sample_rate = sample_rate;
    t.slice_ms = slice_ms;
    t.frames = frames;
    t.slices = slices;
    t.cpu_load = if paused { 0.0 } else { load };
    t.engine_ms = if paused { 0.0 } else { engine_ms };
    t.underruns = underruns.load(Ordering::Relaxed);
    t.latency_ms = latency_ms;
    t.status = if paused {
        // 暂停：图状态冻结，电表 / 分析器 / 读数保持暂停前的最后一帧
        "已暂停".to_string()
    } else if !has_graph {
        "图存在错误：输出静音".to_string()
    } else if stale_error {
        // 新图校验失败：保留上一张有效图继续输出，实时流不中断、不静音
        "图存在错误：保持上一张有效图的输出".to_string()
    } else if has_device {
        "实时运行中".to_string()
    } else {
        "空设备时钟运行中（无声卡，输出静音）".to_string()
    };
    t.seq += 1;
}

/// 精确等待到截止时刻：先粗睡，最后 ~1 ms 自旋，避免 Windows 定时器粒度造成每片累积滞后。
fn wait_until(deadline: Instant, stop: &AtomicBool) {
    loop {
        let now = Instant::now();
        if now >= deadline || stop.load(Ordering::Relaxed) {
            break;
        }
        let remain = deadline - now;
        if remain > Duration::from_millis(2) {
            thread::sleep(remain - Duration::from_millis(1));
        } else {
            std::hint::spin_loop();
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn engine_thread(
    initial: Project,
    trusted: Vec<String>,
    project_dir: Option<PathBuf>,
    face: Option<OutputFace>,
    underruns: Arc<AtomicU64>,
    latency_ms: f32,
    stop: Arc<AtomicBool>,
    paused: Arc<AtomicBool>,
    rx: Receiver<EngineCmd>,
    tel: Arc<Mutex<Telemetry>>,
) {
    let mut sample_rate = initial.sample_rate();
    let mut slice_ms = initial.slice_ms();
    let has_device = face.is_some();
    let mut feed = face.map(|f| OutFeed::new(f, sample_rate));
    let mut graph = match GraphRt::build(&initial, &trusted, project_dir.clone()) {
        Ok(g) => Some(g),
        Err(diags) => {
            if let Ok(mut t) = tel.lock() {
                t.diagnostics = diags;
                t.diagnostics.retain(|d| d.severity == "error" || d.severity == "warning");
            }
            None
        }
    };
    // 新图校验失败时保存其诊断；旧图继续运行时用它覆盖遥测里的诊断与状态
    let mut stale_diags: Option<Vec<Diagnostic>> = None;
    let mut clock_start = Instant::now();
    let mut clock_frames: u64 = 0;
    let mut frames_total: u64 = 0;
    let mut slices_total: u64 = 0;
    let mut load_ema = 0f32;
    let mut engine_ms_ema = 0f32;
    let mut last_snap = Instant::now() - Duration::from_secs(1);
    let mut force_snap = true;

    while !stop.load(Ordering::Relaxed) {
        // ---- 处理重建指令 ----
        let mut rebuild: Option<EngineCmd> = None;
        loop {
            match rx.try_recv() {
                Ok(cmd) => rebuild = Some(cmd),
                Err(std::sync::mpsc::TryRecvError::Empty) => break,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    stop.store(true, Ordering::Relaxed);
                    break;
                }
            }
        }
        if let Some(EngineCmd::Rebuild {
            project,
            trusted,
            project_dir,
        }) = rebuild
        {
            let new_rate = project.sample_rate();
            let new_slice = project.slice_ms();
            let mut applied = false;
            // 热重建：沿用未变节点的处理器实例；新图不合法时保留旧图继续输出（不断流）
            let (next_graph, next_stale) = match graph.take() {
                Some(mut old) => match GraphRt::build_from(&project, &trusted, project_dir, &mut old) {
                    Ok(g) => {
                        // 未被沿用的旧处理器（被删除/改配置的节点）收尾，并保留其录制路径
                        if let Ok(mut t) = tel.lock() {
                            t.output_paths.clear();
                            old.finish_leftovers(&mut t);
                        }
                        applied = true;
                        (Some(g), None)
                    }
                    Err(diags) => (Some(old), Some(diags)),
                },
                None => match GraphRt::build(&project, &trusted, project_dir) {
                    Ok(g) => {
                        applied = true;
                        (Some(g), None)
                    }
                    Err(diags) => (None, Some(diags)),
                },
            };
            graph = next_graph;
            stale_diags = next_stale;
            if applied {
                let rate_changed = (new_rate - sample_rate).abs() > 1e-6;
                sample_rate = new_rate;
                slice_ms = new_slice;
                if rate_changed {
                    if let Some(f) = feed.as_mut() {
                        f.set_engine_rate(sample_rate);
                    }
                    // 采样率变化时重新对齐空设备时钟；否则时钟继续推进，编辑不造成跳变
                    clock_start = Instant::now();
                    clock_frames = 0;
                }
            }
            force_snap = true;
            last_snap = Instant::now() - Duration::from_secs(1);
        }
        if stop.load(Ordering::Relaxed) {
            break;
        }

        // ---- 暂停：冻结图状态，只按片长向输出环写静音（保持声卡节奏且不累计欠载）----
        if paused.load(Ordering::Relaxed) {
            let slice_secs = slice_ms / 1000.0;
            let nominal_frames = ((sample_rate * slice_secs).round() as usize).max(1);
            if let Some(f) = feed.as_mut() {
                let need = f.needed_slots(nominal_frames);
                if f.producer.slots() < need {
                    thread::sleep(Duration::from_micros(300));
                } else {
                    let zeros = vec![0.0f32; nominal_frames * 2];
                    f.push_block(&zeros, nominal_frames);
                }
            } else {
                // 空设备（墙钟节拍）：暂停期间睡眠片长，不推进图也不推进时钟；恢复后重新对齐
                thread::sleep(Duration::from_secs_f64(slice_secs.max(0.001)));
                clock_start = Instant::now();
                clock_frames = 0;
            }
            if force_snap || last_snap.elapsed() >= Duration::from_millis(80) {
                force_snap = false;
                last_snap = Instant::now();
                // 暂停时传 graph=None：不 collect（否则会清空电表），保留最后一帧遥测数据
                publish_snapshot(
                    &tel,
                    None,
                    sample_rate,
                    slice_ms,
                    frames_total,
                    slices_total,
                    0.0,
                    0.0,
                    &underruns,
                    latency_ms,
                    has_device,
                    stale_diags.as_deref(),
                    true,
                );
            }
            continue;
        }

        let slice_secs = slice_ms / 1000.0;
        let nominal_frames = ((sample_rate * slice_secs).round() as usize).max(1);

        // ---- 跟随声卡时钟：输出环快满时等待；没有声卡则按墙钟节拍 ----
        if let Some(f) = feed.as_mut() {
            let need = f.needed_slots(nominal_frames);
            if f.producer.slots() < need {
                thread::sleep(Duration::from_micros(300));
                if force_snap || last_snap.elapsed() >= Duration::from_millis(50) {
                    force_snap = false;
                    last_snap = Instant::now();
                    publish_snapshot(
                        &tel,
                        graph.as_mut(),
                        sample_rate,
                        slice_ms,
                        frames_total,
                        slices_total,
                        load_ema,
                        engine_ms_ema,
                        &underruns,
                        latency_ms,
                        has_device,
                        stale_diags.as_deref(),
                        false,
                    );
                }
                continue;
            }
        } else {
            // 空设备：按墙钟推进，等上一片应结束的时刻再进入下一片，保证长期速率贴合实时。
            let target = clock_start + Duration::from_secs_f64(clock_frames as f64 / sample_rate);
            let now = Instant::now();
            let period = Duration::from_secs_f64(slice_secs.max(0.0005));
            if now > target + period {
                // 落后超过一个调度片（如系统休眠）：重新对齐，不追补欠账
                clock_start = now;
                clock_frames = 0;
            } else if target > now {
                wait_until(target, &stop);
            }
            if force_snap || last_snap.elapsed() >= Duration::from_millis(50) {
                force_snap = false;
                last_snap = Instant::now();
                publish_snapshot(
                    &tel,
                    graph.as_mut(),
                    sample_rate,
                    slice_ms,
                    frames_total,
                    slices_total,
                    load_ema,
                    engine_ms_ema,
                    &underruns,
                    latency_ms,
                    has_device,
                    stale_diags.as_deref(),
                    false,
                );
            }
        }

        // ---- 推进一个调度片 ----
        let t0 = Instant::now();
        let (block, frames) = match graph.as_mut() {
            Some(g) => g.step(),
            None => (vec![0.0f32; nominal_frames.max(1) * 2], nominal_frames.max(1)),
        };
        let dt = t0.elapsed();
        if let Some(f) = feed.as_mut() {
            f.push_block(&block, frames);
        }
        clock_frames += frames as u64;
        frames_total += frames as u64;
        slices_total += 1;
        if slice_secs > 0.0 {
            let load = (dt.as_secs_f64() / slice_secs * 100.0) as f32;
            load_ema = load_ema * 0.94 + load * 0.06;
        }
        engine_ms_ema = engine_ms_ema * 0.9 + dt.as_secs_f32() * 1000.0 * 0.1;

        if force_snap || last_snap.elapsed() >= Duration::from_millis(50) {
            force_snap = false;
            last_snap = Instant::now();
            publish_snapshot(
                &tel,
                graph.as_mut(),
                sample_rate,
                slice_ms,
                frames_total,
                slices_total,
                load_ema,
                engine_ms_ema,
                &underruns,
                latency_ms,
                has_device,
                stale_diags.as_deref(),
                false,
            );
        }
    }

    // ---- 停止收尾 ----
    if let Some(mut g) = graph.take() {
        if let Ok(mut t) = tel.lock() {
            g.finish(&mut t);
            t.running = false;
            t.status = "已停止".into();
            t.cpu_load = 0.0;
            t.seq += 1;
        }
    } else if let Ok(mut t) = tel.lock() {
        t.running = false;
        t.status = "已停止".into();
        t.cpu_load = 0.0;
        t.seq += 1;
    }
    drop(feed.take());
}

/// 启动实时引擎线程。start_paused 为 true 时从起点即处于暂停（复位保持暂停用，避免启动竞态推进采样）。
pub fn spawn_engine(
    project: Project,
    trusted: Vec<String>,
    project_dir: Option<PathBuf>,
    face: Option<OutputFace>,
    underruns: Arc<AtomicU64>,
    latency_ms: f32,
    device_label: String,
    start_paused: bool,
) -> EngineHandle {
    spawn_engine_thread(
        project,
        trusted,
        project_dir,
        face,
        underruns,
        latency_ms,
        device_label,
        start_paused,
    )
}
