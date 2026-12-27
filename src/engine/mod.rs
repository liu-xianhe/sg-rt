//! SG 统一信号模型：采样流、谱帧、控制量、流描述符与工程文件结构。

pub mod catalog;
pub mod compile;
pub mod rt;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::HashMap;

pub type Complex32 = rustfft::num_complex::Complex32;

/// 实时模式默认调度片：5 ms（48 kHz 下 240 帧），兼顾延迟与回调开销。
pub const DEFAULT_SLICE_MS: f64 = 5.0;
/// 引擎默认实时采样率（与节点参数里的 fs 缺省值一致）。
pub const DEFAULT_SAMPLE_RATE: f64 = 48000.0;

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Format {
    Real,
    Complex,
}

impl Format {
    pub fn as_str(&self) -> &'static str {
        match self {
            Format::Real => "real",
            Format::Complex => "complex",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SampleKind {
    Stream,
    Spectrum,
    Control,
    /// 音程数据（音符 / 半音距离 / 音分偏差 / 置信度）
    Interval,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SpectrumMeta {
    pub fft_size: usize,
    pub hop: usize,
    pub frame_rate: f64,
    pub window: String,
    pub source_format: Format,
}

/// 流描述符：类别、分量、通道数、采样率、谱帧参数。域标签只用于显示，不参与校验。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Descriptor {
    pub kind: SampleKind,
    pub format: Format,
    pub channels: usize,
    pub sample_rate: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spectrum: Option<SpectrumMeta>,
}

impl Descriptor {
    pub fn stream(format: Format, channels: usize, sample_rate: f64) -> Self {
        Self {
            kind: SampleKind::Stream,
            format,
            channels: channels.max(1),
            sample_rate,
            spectrum: None,
        }
    }

    pub fn spectrum(meta: SpectrumMeta, channels: usize, sample_rate: f64) -> Self {
        Self {
            kind: SampleKind::Spectrum,
            format: Format::Complex,
            channels: channels.max(1),
            sample_rate,
            spectrum: Some(meta),
        }
    }

    pub fn control() -> Self {
        Self {
            kind: SampleKind::Control,
            format: Format::Real,
            channels: 1,
            sample_rate: 0.0,
            spectrum: None,
        }
    }

    /// 音程数据描述符：每片一帧结构化音高 / 音程信息，不参与采样率域调度。
    pub fn interval() -> Self {
        Self {
            kind: SampleKind::Interval,
            format: Format::Real,
            channels: 1,
            sample_rate: 0.0,
            spectrum: None,
        }
    }

    pub fn is_stream(&self) -> bool {
        self.kind == SampleKind::Stream
    }

    pub fn kind_name(&self) -> &'static str {
        match self.kind {
            SampleKind::Stream => "采样流",
            SampleKind::Spectrum => "谱帧",
            SampleKind::Control => "控制",
            SampleKind::Interval => "音程数据",
        }
    }
}

/// 一帧音程数据：最接近的 MIDI 音高、相对参考音的半音距离、音分偏差与置信度。
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct IntervalData {
    /// 是否有有效音高（静音 / 休止时为 false）
    pub active: bool,
    /// 最接近的 MIDI 音高整数（69 = A4 = 440 Hz）
    pub midi: u8,
    /// 相对参考音的半音距离（如 +7 = 纯五度，-12 = 低一个八度）
    pub semitone: i32,
    /// 与最近半音的音分偏差（-50..+50 cents）
    pub cents: f32,
    /// 检测 / 目标基频（Hz）
    pub freq: f32,
    /// 音高可信度 0..1
    pub confidence: f32,
    /// 输入信号电平（dBFS）
    pub level_db: f32,
}

impl IntervalData {
    /// 十二音级（0 = C … 11 = B），用于五度图扇区索引。
    pub fn pitch_class(&self) -> usize {
        (self.midi as usize) % 12
    }
}

/// 五度图上的一条「音程变化连线」：从前一个音程到下一个音程。
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct FifthLink {
    pub from_pc: usize,
    pub to_pc: usize,
    pub from_midi: u8,
    pub to_midi: u8,
    /// 音程跨度（半音，正值向上、负值向下）
    pub semitone: i32,
    /// 强度（随暂留衰减，最新为 1.0）
    pub strength: f32,
    /// 连线序号（新 > 旧）
    pub seq: u64,
}

/// 五度图输出节点回传的音程历史快照（Arc 共享，避免每 50 ms 遥测复制）。
#[derive(Clone, Debug, Default)]
pub struct FifthData {
    pub version: u64,
    /// 最近一帧音程数据
    pub current: IntervalData,
    /// 参考音 MIDI（音程原点）
    pub root_midi: u8,
    /// 十二音级出现强度（0..11，按 C=0 索引），带指数衰减
    pub weights: [f32; 12],
    /// 最近若干次有效音高变化（旧 → 新，最多 48 项），用于绘制轨迹
    pub trail: Vec<IntervalData>,
    /// 音程变化连线（旧 → 新，最多 link_keep 条）
    pub links: Vec<FifthLink>,
    /// 是否暂留历史余辉 / 连线（false 时每帧清空，只显示当前音程与最后一条变化）
    pub persist: bool,
    /// 变化连线模式：0 = 关闭，1 = 直线，2 = 弧线
    pub link_mode: u8,
    /// 变化连线保留数量上限
    pub link_keep: usize,
    /// 累计音程变化次数
    pub link_count: u64,
    /// 累计处理帧数
    pub frames_seen: u64,
}

/// 音程缓存器记录的一个音符片段（音程编辑器乐谱的「反算」结果）。
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct IntervalNote {
    pub midi: u8,
    pub semitone: i32,
    /// 平均音分偏差
    pub cents: f32,
    /// 平均置信度
    pub confidence: f32,
    pub start_s: f64,
    pub end_s: f64,
    pub frames: u64,
}

impl IntervalNote {
    pub fn dur_s(&self) -> f64 {
        (self.end_s - self.start_s).max(0.0)
    }
}

/// 音程缓存器回传的快照（Arc 共享）。
#[derive(Clone, Debug, Default)]
pub struct IntervalBufferData {
    pub version: u64,
    /// 自播放 / 复位起经过的秒数
    pub duration_s: f64,
    pub frames_seen: u64,
    pub current: IntervalData,
    /// 已记录的音符片段（按开始时间升序，超出上限丢弃最旧）
    pub notes: Vec<IntervalNote>,
    /// 十二音级出现次数统计（C=0..B=11）
    pub counts: [u64; 12],
    /// 累计有效音符数（含已被上限淘汰的）
    pub total_notes: u64,
    /// 累计休止 / 无效帧数
    pub rest_frames: u64,
}

/// 示波器一次采集得到的波形迹线（固定点数等距抽样，便于多层叠加）。
#[derive(Clone, Debug)]
pub struct ScopeTrace {
    /// 等距幅度采样（索引 0..SCOPE_POINTS 对应窗口起点到终点）
    pub y: Vec<f32>,
    /// 采集序号（新 > 旧）
    pub seq: u64,
    /// 采集发生时的播放秒数
    pub at_s: f64,
    /// 触发点在窗口中的位置（0..1，触发方式决定，预触发占比）
    pub trig_frac: f32,
    /// 相对最新一次采集的亮度权重（最新 1.0，每被新一代替代乘淡出系数）
    pub alpha: f32,
}

/// 示波器输出节点回传的快照（Arc 共享，避免每 50 ms 遥测复制）。
#[derive(Clone, Debug, Default)]
pub struct ScopeData {
    pub version: u64,
    /// 波形暂留开关（false 时每次采集只保留最新一条）
    pub persist: bool,
    /// 暂留深度：最多叠加保留多少次采集
    pub depth: usize,
    /// 淡出系数：旧波形每被新一代替代一次的亮度乘数
    pub fade: f32,
    /// 一次采集的时间窗（ms）
    pub time_ms: f32,
    /// 触发方式：0=自动 1=上升沿 2=下降沿 3=自由扫描
    pub trigger: u8,
    pub level: f32,
    /// 两次采集的最小间隔（ms）
    pub hold_ms: f32,
    /// 纵轴显示范围（±v_range）
    pub v_range: f32,
    /// 当前采样率
    pub sample_rate: f64,
    /// 迹线列表（旧 → 新，最新在末尾）
    pub traces: Vec<ScopeTrace>,
    /// 累计采集次数
    pub captures: u64,
}

/// 一个调度片内某节点通过某端口产出的数据。
#[derive(Clone, Debug)]
pub enum Data {
    Real(Vec<f32>),
    Complex(Vec<Complex32>),
    /// 谱帧：data[frame][channel * bins + bin]；一片可含 0..n 帧。
    Spectrum(Vec<Vec<Complex32>>),
    Control(f32),
    /// 音程数据：每片一帧结构化音符 / 音程信息。
    Interval(IntervalData),
    Silent,
}

impl Data {
    pub fn frames(&self, channels: usize) -> usize {
        match self {
            Data::Real(v) => v.len() / channels.max(1),
            Data::Complex(v) => v.len() / channels.max(1),
            Data::Spectrum(frames) => frames.len(),
            Data::Control(_) | Data::Interval(_) => 1,
            Data::Silent => 0,
        }
    }
}

#[derive(Clone, Debug)]
pub struct Signal {
    pub desc: Descriptor,
    pub data: Data,
}

impl Signal {
    pub fn frames(&self) -> usize {
        self.data.frames(self.desc.channels)
    }

    pub fn silence(desc: &Descriptor, frames: usize) -> Self {
        let data = match desc.kind {
            SampleKind::Stream => {
                let n = frames * desc.channels;
                match desc.format {
                    Format::Real => Data::Real(vec![0.0; n]),
                    Format::Complex => Data::Complex(vec![Complex32::new(0.0, 0.0); n]),
                }
            }
            SampleKind::Spectrum => Data::Spectrum(Vec::new()),
            SampleKind::Control => Data::Control(0.0),
            SampleKind::Interval => Data::Interval(IntervalData::default()),
        };
        Signal {
            desc: desc.clone(),
            data,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Node {
    pub id: String,
    #[serde(rename = "type")]
    pub ty: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub x: f64,
    #[serde(default)]
    pub y: f64,
    #[serde(default)]
    pub bypassed: bool,
    #[serde(default)]
    pub params: Map<String, Value>,
    #[serde(default)]
    pub script: Option<ScriptDef>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ScriptDef {
    #[serde(default)]
    pub source: String,
    #[serde(default)]
    pub entry: Option<String>,
    #[serde(default)]
    pub contract: Option<Value>,
    #[serde(default)]
    pub buffer_slices: Option<usize>,
    #[serde(default)]
    pub var_init: Map<String, Value>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PortRef {
    pub node: String,
    pub port: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Connection {
    #[serde(default)]
    pub id: String,
    pub from: PortRef,
    pub to: PortRef,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// 实时调度片长度（ms）
    pub slice_ms: f64,
    /// 兼容旧工程字段（实时模式下不再用于「预览渲染」）
    pub preview_ms: f64,
    pub export_ms: f64,
    /// 引擎实时采样率（输出时间轴基准）
    pub sample_rate: f64,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            slice_ms: DEFAULT_SLICE_MS,
            preview_ms: 2000.0,
            export_ms: 4000.0,
            sample_rate: DEFAULT_SAMPLE_RATE,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Project {
    #[serde(default)]
    pub format: Option<String>,
    #[serde(default)]
    pub version: Option<u32>,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub settings: Settings,
    #[serde(default)]
    pub nodes: Vec<Node>,
    #[serde(default)]
    pub connections: Vec<Connection>,
    #[serde(default)]
    pub view: Value,
}

impl Project {
    pub fn node(&self, id: &str) -> Option<&Node> {
        self.nodes.iter().find(|n| n.id == id)
    }
    pub fn slice_ms(&self) -> f64 {
        self.settings.slice_ms.clamp(1.0, 100.0)
    }
    pub fn sample_rate(&self) -> f64 {
        let r = self.settings.sample_rate;
        if r.is_finite() && (1000.0..=384000.0).contains(&r) { r } else { DEFAULT_SAMPLE_RATE }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Diagnostic {
    pub severity: String,
    pub code: String,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub node_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub port_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub connection_id: Option<String>,
}

impl Diagnostic {
    pub fn error(code: &str, message: impl Into<String>) -> Self {
        Self {
            severity: "error".into(),
            code: code.into(),
            message: message.into(),
            node_id: None,
            port_id: None,
            connection_id: None,
        }
    }
    pub fn warning(code: &str, message: impl Into<String>) -> Self {
        Self {
            severity: "warning".into(),
            code: code.into(),
            message: message.into(),
            node_id: None,
            port_id: None,
            connection_id: None,
        }
    }
    pub fn at_node(mut self, id: &str) -> Self {
        self.node_id = Some(id.to_string());
        self
    }
    pub fn at_port(mut self, id: &str) -> Self {
        self.port_id = Some(id.to_string());
        self
    }
    pub fn at_conn(mut self, id: &str) -> Self {
        self.connection_id = Some(id.to_string());
        self
    }
}

/// 分析器一次渲染后回传的观测数据（已降采样，供界面绘图）。
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct AnalyzerData {
    pub mode: String,
    /// 示波包络：每个桶的 [min, max]，最多 512 对（细粒度，保留给需要包络的场景）。
    pub waveform: Vec<[f32; 2]>,
    /// 示波折线：最近一段原始样点（最多 2048 点），直接按折线 / 面积图绘制。
    #[serde(default)]
    pub scope: Vec<f32>,
    /// 时域图：最近一段原始样点（最多 1024 点），按折线 / 面积图绘制。
    pub time: Vec<f32>,
    /// 频谱：256 个频点幅度（dBFS）。
    pub spectrum: Vec<f32>,
    /// 精细频谱：最多 1024 个频点幅度（dBFS），供节点卡片与频谱放大窗使用。
    #[serde(default)]
    pub spectrum_fine: Vec<f32>,
    /// 梅尔频谱：最新一帧 48 个梅尔频带能量（dBFS）。
    pub mel: Vec<f32>,
    /// 梅尔频谱历史：最多 32 行 × 48 个梅尔频带（dBFS）。
    pub mel_rows: Vec<Vec<f32>>,
    /// 瀑布：最多 32 行 × 128 个频点（dBFS）。
    pub waterfall: Vec<Vec<f32>>,
    /// 星座：最多 2048 个 [I, Q] 采样对（已按幅度上限截断）。
    pub constellation: Vec<[f32; 2]>,
    /// 李萨如图形：按时间顺序排列的最近 X/Y 采样对（立体声 L/R、复信号 I/Q 或单声道延迟轨迹）。
    #[serde(default)]
    pub lissajous: Vec<[f32; 2]>,
    /// 眼图折叠轨迹：每条为一段 [-0.5T, +1.5T] 的 [符号周期归一化时间, 幅度] 折线。
    #[serde(default)]
    pub eye: Vec<Vec<[f32; 2]>>,
    /// 眼图符号率（Bd），用于横轴刻度显示。
    #[serde(default)]
    pub eye_symbol_rate: f32,
    /// 眼图采样相位微调（-0.5..+0.5 符号周期）。
    #[serde(default)]
    pub eye_phase: f32,
    /// 电平：[RMS dBFS, 峰值 dBFS]。
    pub levels: Vec<f32>,
    /// 数据源采样率（Hz），用于图表坐标轴换算频率 / 时间刻度；0 表示未知。
    #[serde(default)]
    pub sample_rate: f32,
    /// 梅尔 / 瀑布历史行的时间步长（毫秒），用于纵轴时间刻度。
    #[serde(default)]
    pub history_hop_ms: f32,
    pub frames_seen: u64,
}

/// 无线图像解码器回传的还原画面（Arc 共享，避免遥测快照每帧拷贝大块像素）。
#[derive(Clone, Debug, Default)]
pub struct DecodedImage {
    pub version: u64,
    pub width: u32,
    pub height: u32,
    /// RGB 字节，长度 width * height * 3
    pub rgb: Vec<u8>,
    pub protocol: String,
    pub picture_mode: String,
    /// 已解码行数
    pub lines: u32,
    /// 当前帧进度 0..1
    pub progress: f32,
    /// 已完成的完整帧数
    pub frames: u32,
    /// 当前副载波瞬时频率（Hz）
    pub freq_hz: f32,
    /// 同步质量 0..1（最近窗口内同步脉冲命中比例）
    pub sync_quality: f32,
}

/// 长时波形记录器 / 3D 时域频谱图回传的数据快照。
/// 长时波形与瀑布行按块 Arc 共享，避免每 50 ms 遥测快照复制整段历史。
#[derive(Clone, Debug, Default)]
pub struct RecorderData {
    pub version: u64,
    /// 输入源采样率（Hz）
    pub sample_rate: f32,
    /// 从播放开始累计的时长（秒），复位后归零
    pub duration_s: f64,
    /// 每个粗采样点的时间间隔（秒），内存超出上限抽稀后翻倍
    pub coarse_dt: f64,
    /// 长时波形分块（每块定长 4096，最后一块可能未满）
    pub coarse_chunks: Vec<std::sync::Arc<Vec<f32>>>,
    /// 粗采样点总数
    pub coarse_len: usize,
    /// 最近一段原始样点（细节查看）
    pub fine: std::sync::Arc<Vec<f32>>,
    /// fine 首样点对应的时间（秒）
    pub fine_start_s: f64,
    /// 瀑布 / 3D 频谱历史行分块（旧 → 新，每块最多 64 行，共享 Arc 避免快照拷贝），值为 dBFS
    pub wf_chunks: Vec<std::sync::Arc<Vec<std::sync::Arc<Vec<f32>>>>>,
    /// 瀑布历史总行数（无限增长，直到复位清空）
    pub wf_rows: usize,
    /// 相邻瀑布行的时间间隔（秒）
    pub wf_hop_s: f64,
    pub db_min: f32,
    pub db_max: f32,
    pub frames_seen: u64,
}

impl RecorderData {
    pub fn waterfall_len(&self) -> usize {
        self.wf_rows
    }

    /// 取第 `i` 行（旧 → 新）的 dBFS 频谱
    pub fn waterfall_row(&self, i: usize) -> Option<&[f32]> {
        if i >= self.wf_rows {
            return None;
        }
        let mut rem = i;
        for chunk in &self.wf_chunks {
            if rem < chunk.len() {
                return Some(chunk[rem].as_slice());
            }
            rem -= chunk.len();
        }
        None
    }

    /// 迭代 `[from, to)` 区间的瀑布行（旧 → 新），返回 `(全局行号, dBFS 行)`
    pub fn waterfall_range(&self, from: usize, to: usize) -> impl Iterator<Item = (usize, &[f32])> {
        let to = to.min(self.wf_rows);
        let from = from.min(to);
        let mut ci = 0usize;
        let mut ri = from;
        while ci < self.wf_chunks.len() && ri >= self.wf_chunks[ci].len() {
            ri -= self.wf_chunks[ci].len();
            ci += 1;
        }
        let mut global = from;
        std::iter::from_fn(move || {
            if global >= to {
                return None;
            }
            while ci < self.wf_chunks.len() && ri >= self.wf_chunks[ci].len() {
                ci += 1;
                ri = 0;
            }
            let chunk = self.wf_chunks.get(ci)?;
            let out = (global, chunk[ri].as_slice());
            global += 1;
            ri += 1;
            Some(out)
        })
    }
}

/// 合并参数：工程节点上的值优先，缺省回落到节点目录默认值。
pub fn merged_params(node: &Node) -> HashMap<String, Value> {
    let mut out = HashMap::new();
    if let Some(def) = catalog::node_def(&node.ty) {
        for p in &def.params {
            if let Some(v) = &p.default {
                if !v.is_null() {
                    out.insert(p.key.clone(), v.clone());
                }
            }
        }
    }
    for (k, v) in &node.params {
        out.insert(k.clone(), v.clone());
    }
    out
}

pub fn val_f64(params: &HashMap<String, Value>, key: &str, default: f64) -> f64 {
    match params.get(key) {
        Some(Value::Number(n)) => n.as_f64().unwrap_or(default),
        Some(Value::Bool(b)) => {
            if *b {
                1.0
            } else {
                0.0
            }
        }
        Some(Value::String(s)) => s.parse::<f64>().unwrap_or(default),
        _ => default,
    }
}

pub fn val_i64(params: &HashMap<String, Value>, key: &str, default: i64) -> i64 {
    match params.get(key) {
        Some(Value::Number(n)) => n.as_i64().or_else(|| n.as_f64().map(|f| f.round() as i64)).unwrap_or(default),
        Some(Value::String(s)) => s.parse::<i64>().unwrap_or(default),
        _ => default,
    }
}

pub fn val_bool(params: &HashMap<String, Value>, key: &str, default: bool) -> bool {
    match params.get(key) {
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64().map(|f| f != 0.0).unwrap_or(default),
        _ => default,
    }
}

pub fn val_str(params: &HashMap<String, Value>, key: &str, default: &str) -> String {
    match params.get(key) {
        Some(Value::String(s)) => s.clone(),
        _ => default.to_string(),
    }
}
