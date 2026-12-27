//! 图校验与静态推导：端口描述符、连线合法性、环路、死支路裁剪与旁路规则。

use super::catalog::{node_def, CatalogNode};
use super::*;
use crate::scripting::Contract;
use serde::Serialize;
use std::collections::{HashMap, HashSet, VecDeque};

#[derive(Clone, Debug, Serialize, Default)]
pub struct NodeInfo {
    pub category: String,
    pub input_order: Vec<String>,
    pub output_order: Vec<String>,
    pub inputs: HashMap<String, Option<Descriptor>>,
    pub outputs: HashMap<String, Option<Descriptor>>,
    pub active: bool,
    pub structural: bool,
    pub bypassable: bool,
    pub bypassed: bool,
    pub ready: bool,
    pub is_script: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct Analysis {
    pub ok: bool,
    pub order: Vec<String>,
    pub nodes: HashMap<String, NodeInfo>,
    pub diagnostics: Vec<Diagnostic>,
    pub sinks: Vec<String>,
    pub analyzers: Vec<String>,
}

#[derive(Clone, Debug)]
struct Incoming {
    conn_id: String,
    desc: Option<Descriptor>,
}

#[derive(Clone, Debug)]
enum InState {
    Ok(Descriptor),
    Missing,
    Pending,
    Invalid,
}

fn port_index(order: &[String], id: &str) -> Option<usize> {
    order.iter().position(|p| p == id)
}

/// 可调制参数对应的控制输入端口 id：`mod:<参数 key>`。
pub fn mod_port_id(key: &str) -> String {
    format!("mod:{key}")
}

pub fn is_mod_port(p: &str) -> bool {
    p.starts_with("mod:")
}

/// 去掉 `mod:` 前缀得到参数 key。
pub fn mod_port_key(p: &str) -> Option<&str> {
    p.strip_prefix("mod:")
}

fn describe_need(kind: &str) -> &'static str {
    match kind {
        "stream" => "采样流",
        "spectrum" => "谱帧",
        "control" => "控制",
        "interval" => "音程数据",
        _ => "采样流或谱帧",
    }
}

fn kind_accepts(port_kind: &str, desc: &Descriptor) -> bool {
    match port_kind {
        "stream" => desc.kind == SampleKind::Stream,
        "spectrum" => desc.kind == SampleKind::Spectrum,
        "control" => desc.kind == SampleKind::Control,
        "interval" => desc.kind == SampleKind::Interval,
        "any" => desc.kind == SampleKind::Stream || desc.kind == SampleKind::Spectrum,
        _ => true,
    }
}

fn input_state(
    raw: &HashMap<String, Vec<Incoming>>,
    port: &str,
    port_kind: &str,
    node: &Node,
    diags: &mut Vec<Diagnostic>,
) -> InState {
    let Some(list) = raw.get(port) else {
        return InState::Missing;
    };
    let Some(inc) = list.first() else {
        return InState::Missing;
    };
    match &inc.desc {
        None => InState::Pending,
        Some(desc) => {
            if kind_accepts(port_kind, desc) {
                InState::Ok(desc.clone())
            } else {
                diags.push(
                    Diagnostic::error(
                        "conn_incompatible",
                        format!(
                            "连线不兼容：上游输出的是「{}」，而该输入端口需要「{}」",
                            desc.kind_name(),
                            describe_need(port_kind)
                        ),
                    )
                    .at_node(&node.id)
                    .at_port(port)
                    .at_conn(&inc.conn_id),
                );
                InState::Invalid
            }
        }
    }
}

fn conn_err(
    diags: &mut Vec<Diagnostic>,
    node: &Node,
    port: &str,
    incoming: Option<&Incoming>,
    code: &str,
    message: impl Into<String>,
) {
    let mut d = Diagnostic::error(code, message).at_node(&node.id).at_port(port);
    if let Some(inc) = incoming {
        d = d.at_conn(&inc.conn_id);
    }
    diags.push(d);
}

fn stream_err(
    diags: &mut Vec<Diagnostic>,
    node: &Node,
    port: &str,
    raw: &HashMap<String, Vec<Incoming>>,
    code: &str,
    message: impl Into<String>,
) {
    let incoming = raw.get(port).and_then(|v| v.first());
    conn_err(diags, node, port, incoming, code, message);
}

struct NodePorts {
    input_order: Vec<String>,
    output_order: Vec<String>,
    input_kinds: HashMap<String, String>,
    def: Option<&'static CatalogNode>,
    contract: Option<Contract>,
}

fn node_ports(node: &Node) -> NodePorts {
    if node.ty == "script" {
        if let Some(contract) = node
            .script
            .as_ref()
            .and_then(|s| s.contract.as_ref())
            .and_then(|v| Contract::from_value(v).ok())
        {
            let mut input_order: Vec<String> = contract.inputs.iter().map(|p| p.name.clone()).collect();
            let output_order = contract.outputs.iter().map(|p| p.name.clone()).collect();
            let mut input_kinds: HashMap<String, String> = contract
                .inputs
                .iter()
                .map(|p| (p.name.clone(), p.kind.clone()))
                .collect();
            // 脚本的数值型调节参数也可连接控制信号调制（注入形参 SampleRate / Frames 除外）
            for p in &contract.params {
                if p.inject.is_none() && matches!(p.ty.as_str(), "float" | "int") {
                    let pid = mod_port_id(&p.name);
                    input_order.push(pid.clone());
                    input_kinds.insert(pid, "control".into());
                }
            }
            return NodePorts {
                input_order,
                output_order,
                input_kinds,
                def: None,
                contract: Some(contract),
            };
        }
        return NodePorts {
            input_order: vec![],
            output_order: vec![],
            input_kinds: HashMap::new(),
            def: None,
            contract: None,
        };
    }
    if let Some(def) = node_def(&node.ty) {
        let mut input_order: Vec<String> = def.inputs.iter().map(|p| p.id.clone()).collect();
        let output_order: Vec<String> = def.outputs.iter().map(|p| p.id.clone()).collect();
        let mut input_kinds: HashMap<String, String> =
            def.inputs.iter().map(|p| (p.id.clone(), p.kind.clone())).collect();
        // 目录里带 mod:true 的调节参数暴露为控制输入端口，可接入控制信号进行调制
        for p in &def.params {
            if p.is_mod() {
                let pid = mod_port_id(&p.key);
                input_order.push(pid.clone());
                input_kinds.insert(pid, "control".into());
            }
        }
        NodePorts {
            input_order,
            output_order,
            input_kinds,
            def: Some(def),
            contract: None,
        }
    } else {
        NodePorts {
            input_order: vec![],
            output_order: vec![],
            input_kinds: HashMap::new(),
            def: None,
            contract: None,
        }
    }
}

fn none_outputs(order: &[String]) -> HashMap<String, Option<Descriptor>> {
    order.iter().map(|p| (p.clone(), None)).collect()
}

fn single_out(order: &[String], desc: Option<Descriptor>) -> HashMap<String, Option<Descriptor>> {
    let mut map = none_outputs(order);
    if let Some(first) = order.first() {
        map.insert(first.clone(), desc);
    }
    map
}

fn param_str(node: &Node, key: &str, default: &str) -> String {
    match node.params.get(key) {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        _ => default.to_string(),
    }
}

fn param_f(node: &Node, key: &str, default: f64) -> f64 {
    match node.params.get(key) {
        Some(Value::Number(n)) => n.as_f64().unwrap_or(default),
        Some(Value::String(s)) => s.parse().unwrap_or(default),
        _ => default,
    }
}

fn param_i(node: &Node, key: &str, default: i64) -> i64 {
    match node.params.get(key) {
        Some(Value::Number(n)) => n.as_i64().unwrap_or(default),
        Some(Value::String(s)) => s.parse().unwrap_or(default),
        _ => default,
    }
}

/// 计算一个节点的输出描述符；同时把节点级错误写入 diags。返回 (outputs, resolved)。
fn resolve_node(
    node: &Node,
    ports: &NodePorts,
    raw: &HashMap<String, Vec<Incoming>>,
    diags: &mut Vec<Diagnostic>,
) -> (HashMap<String, Option<Descriptor>>, bool) {
    let order = &ports.output_order;
    let inputs: Vec<(String, InState)> = ports
        .input_order
        .iter()
        .map(|p| {
            let kind = ports.input_kinds.get(p).map(|s| s.as_str()).unwrap_or("any");
            (p.clone(), input_state(raw, p, kind, node, diags))
        })
        .collect();
    let get = |name: &str| -> Option<&InState> { inputs.iter().find(|(p, _)| p == name).map(|(_, s)| s) };

    if ports.def.is_none() && ports.contract.is_none() {
        if node.ty == "script" {
            diags.push(
                Diagnostic::error("script_contract", "脚本节点缺少有效的编译契约，请打开脚本重新编译")
                    .at_node(&node.id),
            );
        } else {
            diags.push(Diagnostic::error("unknown_type", format!("未知节点类型：{}", node.ty)).at_node(&node.id));
        }
        return (none_outputs(order), false);
    }

    // 脚本节点单独处理
    if let Some(contract) = &ports.contract {
        return resolve_script(node, contract, &inputs, raw, diags);
    }

        let ty = node.ty.as_str();
    let pending_or_invalid = inputs
        .iter()
        .any(|(p, s)| !is_mod_port(p) && matches!(s, InState::Pending | InState::Invalid));

    macro_rules! bail {
        () => {{
            return (none_outputs(order), false);
        }};
    }

    // 单输入单输出透传节点
    let passthrough = matches!(
        ty,
        "gain_bias" | "peak_norm" | "iir" | "fir" | "delay" | "nonlinear" | "compressor" | "limiter" | "gate"
            | "reverb" | "saturation" | "modulation" | "graphic_eq" | "octave_shift" | "agc" | "pulse_shaper"
    );
    if passthrough {
        match get("in") {
            Some(InState::Ok(d)) => return (single_out(order, Some(d.clone())), true),
            Some(InState::Invalid) | Some(InState::Pending) => bail!(),
            _ => return (none_outputs(order), false),
        }
    }

    match ty {
        "wave_gen" | "noise" => {
            let fs = param_f(node, "fs", 48000.0);
            let ch = param_i(node, "channels", 1).clamp(1, 16) as usize;
            let format = if param_str(node, "format", "real") == "complex" { Format::Complex } else { Format::Real };
            if !(fs.is_finite() && fs > 0.0) {
                diags.push(Diagnostic::error("param", "采样率 fs 必须为正数").at_node(&node.id));
                return (none_outputs(order), false);
            }
            (single_out(order, Some(Descriptor::stream(format, ch, fs))), true)
        }
        "audio_input" | "system_audio_input" => {
            let fs = param_f(node, "fs", 48000.0);
            let ch = param_i(node, "channels", 1).clamp(1, 16) as usize;
            if !(fs.is_finite() && fs > 0.0) {
                diags.push(Diagnostic::error("param", "采样率 fs 必须为正数").at_node(&node.id));
                return (none_outputs(order), false);
            }
            (single_out(order, Some(Descriptor::stream(Format::Real, ch, fs))), true)
        }
        "hum_gen" | "sweep_pulse" | "pulse_emitter" => {
            let fs = param_f(node, "fs", 48000.0);
            let ch = param_i(node, "channels", 1).clamp(1, 8) as usize;
            if !(fs.is_finite() && fs > 0.0) {
                diags.push(Diagnostic::error("param", "采样率 fs 必须为正数").at_node(&node.id));
                return (none_outputs(order), false);
            }
            (single_out(order, Some(Descriptor::stream(Format::Real, ch, fs))), true)
        }
        "qam_gen" => {
            let fs = param_f(node, "fs", 48000.0);
            if !(fs.is_finite() && fs >= 1000.0) {
                diags.push(Diagnostic::error("param", "采样率 fs 必须不小于 1000 Hz").at_node(&node.id));
                return (none_outputs(order), false);
            }
            (single_out(order, Some(Descriptor::stream(Format::Complex, 1, fs))), true)
        }
        "sstv_gen" => {
            let fs = param_f(node, "fs", 48000.0);
            if !(fs.is_finite() && fs >= 8000.0) {
                diags.push(Diagnostic::error("param", "采样率 fs 必须不小于 8000 Hz").at_node(&node.id));
                return (none_outputs(order), false);
            }
            (single_out(order, Some(Descriptor::stream(Format::Real, 1, fs))), true)
        }
        "radio_image_decoder" => {
            let d = match get("in") {
                Some(InState::Ok(d)) => Descriptor::stream(Format::Real, 1, d.sample_rate),
                Some(InState::Invalid) | Some(InState::Pending) => return (none_outputs(order), false),
                _ => Descriptor::stream(Format::Real, 1, 48000.0),
            };
            (single_out(order, Some(d)), true)
        }
        "track_editor" => {
            // 输入可选：接输入时沿用其描述符；未接输入时用内置波形轨，按默认 48 kHz 单声道输出
            let d = match get("in") {
                Some(InState::Ok(d)) => d.clone(),
                Some(InState::Invalid) | Some(InState::Pending) => return (none_outputs(order), false),
                _ => Descriptor::stream(Format::Real, 1, 48000.0),
            };
            (single_out(order, Some(d)), true)
        }
        "file_input" => {
            let fmt = param_str(node, "format", "wav");
            let mut fs = param_f(node, "fs", 48000.0);
            let mut ch = param_i(node, "channels", 1).clamp(1, 16) as usize;
            let mut format = if fmt == "raw_iq" { Format::Complex } else { Format::Real };
            let path = param_str(node, "path", "");
            if fmt == "wav" {
                format = Format::Real;
                if path.is_empty() {
                    diags.push(Diagnostic::error("file_missing", "尚未选择要读取的 WAV 文件").at_node(&node.id));
                } else {
                    match hound::WavReader::open(&path) {
                        Ok(reader) => {
                            let spec = reader.spec();
                            fs = spec.sample_rate as f64;
                            ch = spec.channels as usize;
                        }
                        Err(e) => {
                            diags.push(
                                Diagnostic::error("file_unreadable", format!("无法读取 WAV 文件：{e}"))
                                    .at_node(&node.id)
                                    .at_port("out"),
                            );
                        }
                    }
                }
            } else if fmt == "mp3" {
                format = Format::Real;
                if path.is_empty() {
                    diags.push(Diagnostic::error("file_missing", "尚未选择要读取的 MP3 文件").at_node(&node.id));
                } else {
                    match crate::nodes::mp3::probe_mp3(&path) {
                        Ok(info) => {
                            fs = info.sample_rate as f64;
                            ch = info.channels;
                        }
                        Err(e) => {
                            diags.push(
                                Diagnostic::error("file_unreadable", e)
                                    .at_node(&node.id)
                                    .at_port("out"),
                            );
                        }
                    }
                }
            }
            if !(fs.is_finite() && fs > 0.0) {
                fs = 48000.0;
            }
            if fmt == "raw_iq" {
                format = Format::Complex;
            }
            (single_out(order, Some(Descriptor::stream(format, ch, fs))), true)
        }
        "mixer" | "wave_combine" => {
            let is_combine = node.ty == "wave_combine";
            let mut chosen: Option<Descriptor> = None;
            let mut any = false;
            for p in ports.input_order.iter().filter(|p| !is_mod_port(p)) {
                if let Some(InState::Ok(d)) = get(p) {
                    any = true;
                    match &chosen {
                        None => chosen = Some(d.clone()),
                        Some(first) => {
                            if first != d {
                                stream_err(
                                    diags,
                                    node,
                                    p,
                                    raw,
                                    if is_combine { "combine_mismatch" } else { "mixer_mismatch" },
                                    format!(
                                        "{}各输入描述符必须一致：已有 {} 通道 · {:.0} Hz · {}，当前连线为 {} 通道 · {:.0} Hz · {}",
                                        if is_combine { "多波形合成" } else { "混音器" },
                                        first.channels, first.sample_rate, first.format.as_str(),
                                        d.channels, d.sample_rate, d.format.as_str()
                                    ),
                                );
                                return (none_outputs(order), false);
                            }
                        }
                    }
                }
            }
            if pending_or_invalid && !any {
                bail!();
            }
            if !any {
                if pending_or_invalid {
                    bail!();
                }
                return (none_outputs(order), false);
            }
            (single_out(order, chosen), true)
        }
        "routing" => {
            let d = match get("in") {
                Some(InState::Ok(d)) => d.clone(),
                Some(InState::Pending) | Some(InState::Invalid) => bail!(),
                _ => return (none_outputs(order), false),
            };
            let mode = param_str(node, "mode", "copy");
            let mut out: Option<Descriptor> = None;
            match mode.as_str() {
                "copy" => {
                    let ch = param_i(node, "channels", 2).clamp(1, 16) as usize;
                    out = Some(Descriptor::stream(d.format, ch, d.sample_rate));
                }
                "swap" => {
                    if d.channels < 2 {
                        stream_err(diags, node, "in", raw, "routing_channels", "交换前两路需要至少 2 个输入通道");
                    } else {
                        out = Some(d.clone());
                    }
                }
                "extract" => {
                    let idx = param_i(node, "index", 0);
                    if idx < 0 || idx as usize >= d.channels {
                        stream_err(diags, node, "in", raw, "routing_channels", format!("取单路的通道序号 {idx} 超出输入通道数 {}", d.channels));
                    } else {
                        out = Some(Descriptor::stream(d.format, 1, d.sample_rate));
                    }
                }
                "split_iq" => {
                    if d.format != Format::Complex {
                        stream_err(diags, node, "in", raw, "routing_format", "I/Q 分路需要复数输入（实数流请先接 NCO 或保持实数）");
                    } else {
                        out = Some(Descriptor::stream(Format::Real, (d.channels * 2).min(16), d.sample_rate));
                    }
                }
                "merge_iq" => {
                    if d.format != Format::Real || d.channels % 2 != 0 {
                        stream_err(diags, node, "in", raw, "routing_format", "I/Q 合成需要偶数通道的实数流（例如 2 通道 I、Q）");
                    } else {
                        out = Some(Descriptor::stream(Format::Complex, d.channels / 2, d.sample_rate));
                    }
                }
                "take_real" | "take_imag" | "magnitude" | "phase" => {
                    out = Some(Descriptor::stream(Format::Real, d.channels, d.sample_rate));
                }
                "conjugate" => {
                    out = Some(d.clone());
                }
                other => {
                    diags.push(Diagnostic::error("param", format!("未知的路由模式：{other}")).at_node(&node.id));
                }
            }
            if let Some(o) = out {
                (single_out(order, Some(o)), true)
            } else {
                (none_outputs(order), false)
            }
        }
        "fft" => {
            let d = match get("in") {
                Some(InState::Ok(d)) => d.clone(),
                Some(InState::Pending) | Some(InState::Invalid) => bail!(),
                _ => return (none_outputs(order), false),
            };
            let n = param_i(node, "fft_size", 1024).clamp(16, 65536) as usize;
            let n = n.next_power_of_two();
            let overlap = param_f(node, "overlap", 0.5).clamp(0.0, 0.9);
            let hop = ((n as f64 * (1.0 - overlap)).round() as usize).max(1);
            let window = param_str(node, "window", "hann");
            let meta = SpectrumMeta {
                fft_size: n,
                hop,
                frame_rate: d.sample_rate / hop as f64,
                window,
                source_format: d.format,
            };
            let out_desc = Descriptor::spectrum(meta, d.channels, d.sample_rate);
            (single_out(order, Some(out_desc)), true)
        }
        "ifft" => {
            let d = match get("in") {
                Some(InState::Ok(d)) => d.clone(),
                Some(InState::Pending) | Some(InState::Invalid) => bail!(),
                _ => return (none_outputs(order), false),
            };
            let Some(meta) = d.spectrum.clone() else {
                stream_err(diags, node, "in", raw, "spectrum_meta", "IFFT 的输入缺少谱帧参数（FFT 大小 / 帧率）");
                return (none_outputs(order), false);
            };
            let out_desc = Descriptor::stream(meta.source_format, d.channels, d.sample_rate);
            (single_out(order, Some(out_desc)), true)
        }
        "spectral_shaper" => {
            let d = match get("in") {
                Some(InState::Ok(d)) => d.clone(),
                Some(InState::Pending) | Some(InState::Invalid) => bail!(),
                _ => return (none_outputs(order), false),
            };
            if d.kind != SampleKind::Spectrum || d.spectrum.is_none() {
                bail!();
            }
            (single_out(order, Some(d)), true)
        }
        "rate_convert" => {
            let d = match get("in") {
                Some(InState::Ok(d)) => d.clone(),
                Some(InState::Pending) | Some(InState::Invalid) => bail!(),
                _ => return (none_outputs(order), false),
            };
            let target = param_f(node, "target_fs", 48000.0);
            if !(target.is_finite() && target > 0.0) {
                stream_err(diags, node, "in", raw, "param", "目标采样率必须为正数");
                return (none_outputs(order), false);
            }
            (single_out(order, Some(Descriptor::stream(d.format, d.channels, target))), true)
        }
        "lfo" => (single_out(order, Some(Descriptor::control())), true),
        "envelope" => {
            match get("in") {
                Some(InState::Ok(d)) if d.kind == SampleKind::Stream => (single_out(order, Some(Descriptor::control())), true),
                Some(InState::Invalid) | Some(InState::Pending) => bail!(),
                Some(InState::Ok(_)) => bail!(),
                _ => (none_outputs(order), false),
            }
        }
        "melody_editor" => {
            // 一路变调声音 + 一帧当前音程数据（与乐谱音符同步）
            match get("in") {
                Some(InState::Ok(d)) => {
                    let mut out = none_outputs(order);
                    out.insert("out".into(), Some(d.clone()));
                    out.insert("pitch".into(), Some(Descriptor::interval()));
                    (out, true)
                }
                Some(InState::Invalid) | Some(InState::Pending) => bail!(),
                _ => (none_outputs(order), false),
            }
        }
        "nearest_interval" => {
            // 输入采样流 → 输出最接近的音程数据
            match get("in") {
                Some(InState::Ok(d)) if d.kind == SampleKind::Stream => {
                    (single_out(order, Some(Descriptor::interval())), true)
                }
                Some(InState::Invalid) | Some(InState::Pending) => bail!(),
                Some(InState::Ok(_)) => {
                    stream_err(diags, node, "in", raw, "interval_input", "音程检测节点需要采样流输入");
                    (none_outputs(order), false)
                }
                _ => (none_outputs(order), false),
            }
        }
        "analyzer" | "recorder" | "spectrogram3d" | "fifth_circle" | "interval_buffer" | "oscilloscope" => {
            // 输出类汇点：无输出端口；每片持续采集并回传观测 / 记录数据
            match get("in") {
                Some(InState::Ok(_)) => (HashMap::new(), true),
                Some(InState::Pending) | Some(InState::Invalid) => bail!(),
                _ => (HashMap::new(), false),
            }
        }
        "nco" => {
            let d = match get("in") {
                Some(InState::Ok(d)) => d.clone(),
                Some(InState::Pending) | Some(InState::Invalid) => bail!(),
                _ => return (none_outputs(order), false),
            };
            (single_out(order, Some(Descriptor::stream(Format::Complex, d.channels, d.sample_rate))), true)
        }
        "analog_modem" => {
            let d = match get("in") {
                Some(InState::Ok(d)) => d.clone(),
                Some(InState::Pending) | Some(InState::Invalid) => bail!(),
                _ => return (none_outputs(order), false),
            };
            let dir = param_str(node, "direction", "mod");
            let mode = param_str(node, "mode", "am");
            if dir == "demod" && (mode == "fm" || mode == "pm") && d.format == Format::Real {
                stream_err(
                    diags,
                    node,
                    "in",
                    raw,
                    "modem_format",
                    "FM / PM 解调需要复数流（I/Q 输入）；实数输入请先用 NCO 正交下变频，或改用 AM 解调",
                );
                return (none_outputs(order), false);
            }
            (single_out(order, Some(Descriptor::stream(Format::Real, d.channels, d.sample_rate))), true)
        }
        "correlator" => {
            let d = match get("in") {
                Some(InState::Ok(d)) => d.clone(),
                Some(InState::Pending) | Some(InState::Invalid) => bail!(),
                _ => return (none_outputs(order), false),
            };
            (single_out(order, Some(Descriptor::stream(Format::Real, 1, d.sample_rate))), true)
        }
        "device_output" | "file_output" => {
            let d = match get("in") {
                Some(InState::Ok(d)) => d.clone(),
                Some(InState::Pending) | Some(InState::Invalid) => bail!(),
                _ => return (HashMap::new(), false),
            };
            if d.kind != SampleKind::Stream {
                stream_err(diags, node, "in", raw, "output_kind", "输出节点只接受采样流");
                return (HashMap::new(), false);
            }
            if d.format == Format::Complex {
                stream_err(
                    diags,
                    node,
                    "in",
                    raw,
                    "output_format",
                    "输出节点需要实数流：复数流请先接「路由与分量工具」（取实部 / 取模）再输出",
                );
                return (HashMap::new(), false);
            }
            (HashMap::new(), true)
        }
        other => {
            diags.push(Diagnostic::error("unknown_type", format!("未实现的节点类型：{other}")).at_node(&node.id));
            (none_outputs(order), false)
        }
    }
}

fn resolve_script(
    node: &Node,
    contract: &Contract,
    inputs: &[(String, InState)],
    raw: &HashMap<String, Vec<Incoming>>,
    diags: &mut Vec<Diagnostic>,
) -> (HashMap<String, Option<Descriptor>>, bool) {
    let order: Vec<String> = contract.outputs.iter().map(|p| p.name.clone()).collect();
    let category = contract.category.as_str();
    let get = |name: &str| -> Option<&InState> { inputs.iter().find(|(p, _)| p == name).map(|(_, s)| s) };

    // 输入校验
    let mut local_bad = false;
    let mut any_pending = false;
    let mut missing_required = false;
    let mut effective: HashMap<String, Descriptor> = HashMap::new();
    let mut stream_rate: Option<f64> = None;
    let mut spectrum_desc: Option<Descriptor> = None;

    for cp in &contract.inputs {
        match get(&cp.name) {
            Some(InState::Ok(src)) => {
                let ch = cp.channels.unwrap_or(1).max(1);
                match cp.kind.as_str() {
                    "stream" => {
                        let want_complex = cp.format.as_deref() == Some("complex");
                        if src.kind != SampleKind::Stream {
                            conn_err(diags, node, &cp.name, raw.get(&cp.name).and_then(|v| v.first()), "script_port", format!("脚本输入 {0} 需要采样流", cp.name));
                            local_bad = true;
                            continue;
                        }
                        if !want_complex && src.format == Format::Complex {
                            conn_err(diags, node, &cp.name, raw.get(&cp.name).and_then(|v| v.first()), "script_port", format!("脚本输入 {0} 需要实数流，复数流不可隐式转为实数", cp.name));
                            local_bad = true;
                            continue;
                        }
                        if src.channels != ch {
                            conn_err(diags, node, &cp.name, raw.get(&cp.name).and_then(|v| v.first()), "script_port", format!("脚本输入 {} 需要 {ch} 个通道，连线为 {} 个通道", cp.name, src.channels));
                            local_bad = true;
                            continue;
                        }
                        match stream_rate {
                            None => stream_rate = Some(src.sample_rate),
                            Some(r) if (r - src.sample_rate).abs() > 1e-6 * r.max(1.0) => {
                                conn_err(diags, node, &cp.name, raw.get(&cp.name).and_then(|v| v.first()), "script_rate", format!("脚本所有流输入必须同采样率：已有 {r:.1} Hz，当前 {:.1} Hz", src.sample_rate));
                                local_bad = true;
                                continue;
                            }
                            _ => {}
                        }
                        let eff_format = if want_complex { Format::Complex } else { Format::Real };
                        effective.insert(cp.name.clone(), Descriptor::stream(eff_format, ch, src.sample_rate));
                    }
                    "spectrum" => {
                        if src.kind != SampleKind::Spectrum || src.spectrum.is_none() {
                            conn_err(diags, node, &cp.name, raw.get(&cp.name).and_then(|v| v.first()), "script_port", format!("脚本输入 {0} 需要谱帧", cp.name));
                            local_bad = true;
                            continue;
                        }
                        if src.channels != ch {
                            conn_err(diags, node, &cp.name, raw.get(&cp.name).and_then(|v| v.first()), "script_port", format!("脚本谱帧输入 {} 需要 {ch} 个通道，连线为 {} 个通道", cp.name, src.channels));
                            local_bad = true;
                            continue;
                        }
                        if let Some(prev) = &spectrum_desc {
                            if prev.spectrum != src.spectrum {
                                conn_err(diags, node, &cp.name, raw.get(&cp.name).and_then(|v| v.first()), "script_spectrum", "脚本的多个谱帧输入必须具有相同的 FFT 大小与帧率");
                                local_bad = true;
                                continue;
                            }
                        } else {
                            spectrum_desc = Some(src.clone());
                        }
                        if stream_rate.is_none() {
                            stream_rate = Some(src.sample_rate);
                        }
                        effective.insert(cp.name.clone(), src.clone());
                    }
                    "control" => {
                        if src.kind != SampleKind::Control {
                            conn_err(diags, node, &cp.name, raw.get(&cp.name).and_then(|v| v.first()), "script_port", format!("脚本输入 {0} 需要控制量", cp.name));
                            local_bad = true;
                            continue;
                        }
                        effective.insert(cp.name.clone(), Descriptor::control());
                    }
                    _ => {}
                }
            }
            Some(InState::Pending) => {
                any_pending = true;
            }
            Some(InState::Invalid) => {
                local_bad = true;
            }
            _ => {
                if cp.kind != "control" {
                    missing_required = true;
                } else {
                    missing_required = true;
                }
            }
        }
    }

    if local_bad || any_pending || missing_required {
        return (none_outputs(&order), false);
    }

    // 速率：输入类由 SampleRate 形参决定
    let rate = if category == "input" {
        let Some(p) = contract.sample_rate_param() else {
            diags.push(Diagnostic::error("script_contract", "输入类脚本缺少 SampleRate 形参").at_node(&node.id));
            return (none_outputs(&order), false);
        };
        let v = match node.params.get(&p.name) {
            Some(Value::Number(n)) => n.as_f64().unwrap_or(0.0),
            Some(Value::String(s)) => s.parse().unwrap_or(0.0),
            _ => p.default.as_f64().unwrap_or(0.0),
        };
        if !(v.is_finite() && v > 0.0) {
            diags.push(Diagnostic::error("param", format!("{} 必须为正数", p.name)).at_node(&node.id));
            return (none_outputs(&order), false);
        }
        v
    } else {
        match stream_rate {
            Some(r) => r,
            None => {
                diags.push(Diagnostic::error("script_rate", "无法确定脚本节点的采样率").at_node(&node.id));
                return (none_outputs(&order), false);
            }
        }
    };

    let mut outputs: HashMap<String, Option<Descriptor>> = HashMap::new();
    for cp in &contract.outputs {
        let ch = cp.channels.unwrap_or(1).max(1);
        let desc = match cp.kind.as_str() {
            "stream" => {
                let format = if cp.format.as_deref() == Some("complex") { Format::Complex } else { Format::Real };
                Some(Descriptor::stream(format, ch, rate))
            }
            "spectrum" => match &spectrum_desc {
                Some(sd) => {
                    let meta = sd.spectrum.clone().unwrap();
                    Some(Descriptor::spectrum(meta, ch, sd.sample_rate))
                }
                None => {
                    diags.push(Diagnostic::error("script_contract", "脚本输出谱帧但没有谱帧输入").at_node(&node.id));
                    None
                }
            },
            "control" => Some(Descriptor::control()),
            _ => None,
        };
        outputs.insert(cp.name.clone(), desc);
    }
    (outputs, true)
}

pub fn analyze(project: &Project) -> Analysis {
    let mut diags: Vec<Diagnostic> = Vec::new();
    let mut nodes_info: HashMap<String, NodeInfo> = HashMap::new();
    let mut node_map: HashMap<String, &Node> = HashMap::new();

    for n in &project.nodes {
        if node_map.contains_key(&n.id) {
            diags.push(Diagnostic::error("duplicate_node", format!("节点标识重复：{}", n.id)).at_node(&n.id));
            continue;
        }
        node_map.insert(n.id.clone(), n);
    }

    // 端口表
    let mut port_tables: HashMap<String, NodePorts> = HashMap::new();
    for (id, n) in &node_map {
        let ports = node_ports(n);
        // 脚本契约错误
        if n.ty == "script" && ports.contract.is_none() {
            // 已在 resolve_node 中给出诊断，这里仅记录
        }
        port_tables.insert(id.clone(), ports);
    }

    // 校验连线端点，并整理每个输入端口的第一条合法连线
    let mut incoming: HashMap<(String, String), Vec<Incoming>> = HashMap::new();
    let mut adj: HashMap<String, Vec<String>> = HashMap::new();
    let mut rev_adj: HashMap<String, Vec<String>> = HashMap::new();
    let mut valid_conns: HashSet<String> = HashSet::new();
    let mut taken_ports: HashSet<(String, String)> = HashSet::new();

    for c in &project.connections {
        let Some(src_node) = node_map.get(&c.from.node) else {
            diags.push(Diagnostic::error("conn_endpoint", format!("连线 {} 的源节点 {} 不存在", c.id, c.from.node)).at_conn(&c.id));
            continue;
        };
        let Some(dst_node) = node_map.get(&c.to.node) else {
            diags.push(Diagnostic::error("conn_endpoint", format!("连线 {} 的目标节点 {} 不存在", c.id, c.to.node)).at_conn(&c.id));
            continue;
        };
        let src_ports = &port_tables[&src_node.id];
        let dst_ports = &port_tables[&dst_node.id];
        if port_index(&src_ports.output_order, &c.from.port).is_none() {
            diags.push(
                Diagnostic::error("conn_endpoint", format!("连线 {} 引用了不存在的输出端口 {}:{}", c.id, c.from.node, c.from.port))
                    .at_conn(&c.id)
                    .at_node(&c.from.node),
            );
            continue;
        }
        if port_index(&dst_ports.input_order, &c.to.port).is_none() {
            diags.push(
                Diagnostic::error("conn_endpoint", format!("连线 {} 引用了不存在的输入端口 {}:{}", c.id, c.to.node, c.to.port))
                    .at_conn(&c.id)
                    .at_node(&c.to.node),
            );
            continue;
        }
        let key = (c.to.node.clone(), c.to.port.clone());
        if taken_ports.contains(&key) {
            diags.push(
                Diagnostic::error("conn_duplicate", format!("输入端口 {}:{} 已有连线，不能再接入第二条", c.to.node, c.to.port))
                    .at_conn(&c.id)
                    .at_node(&c.to.node)
                    .at_port(&c.to.port),
            );
            continue;
        }
        taken_ports.insert(key.clone());
        valid_conns.insert(c.id.clone());
        incoming.entry(key).or_default().push(Incoming {
            conn_id: c.id.clone(),
            desc: None, // 拓扑解析时填入
        });
        adj.entry(c.from.node.clone()).or_default().push(c.to.node.clone());
        rev_adj.entry(c.to.node.clone()).or_default().push(c.from.node.clone());
    }

    // 节点级拓扑排序（Kahn）
    let mut indeg: HashMap<String, usize> = node_map.keys().map(|id| (id.clone(), 0usize)).collect();
    let mut seen_edges: HashSet<(String, String)> = HashSet::new();
    for c in &project.connections {
        if !valid_conns.contains(&c.id) {
            continue;
        }
        if seen_edges.insert((c.from.node.clone(), c.to.node.clone())) {
            if let Some(d) = indeg.get_mut(&c.to.node) {
                *d += 1;
            }
        }
    }
    let mut queue: VecDeque<String> = VecDeque::new();
    let mut sorted_ids: Vec<String> = node_map.keys().cloned().collect();
    sorted_ids.sort();
    for id in &sorted_ids {
        if indeg.get(id).copied().unwrap_or(0) == 0 {
            queue.push_back(id.clone());
        }
    }
    let mut order: Vec<String> = Vec::new();
    let mut processed: HashSet<String> = HashSet::new();
    while let Some(id) = queue.pop_front() {
        order.push(id.clone());
        processed.insert(id.clone());
        if let Some(nexts) = adj.get(&id) {
            for nxt in nexts {
                if let Some(d) = indeg.get_mut(nxt) {
                    *d = d.saturating_sub(1);
                    if *d == 0 {
                        queue.push_back(nxt.clone());
                    }
                }
            }
        }
    }
    let cyclic: Vec<String> = sorted_ids.iter().filter(|id| !processed.contains(*id)).cloned().collect();
    if !cyclic.is_empty() {
        let names: Vec<String> = cyclic
            .iter()
            .map(|id| node_map.get(id).and_then(|n| n.name.clone()).unwrap_or_else(|| id.clone()))
            .collect();
        diags.push(Diagnostic::error(
            "cycle",
            format!("节点图存在环路（当前版本不允许反馈环）：{}", names.join(" → ")),
        ));
    }

    // 拓扑解析描述符
    let mut resolved_outputs: HashMap<String, HashMap<String, Option<Descriptor>>> = HashMap::new();
    for id in order.iter().chain(cyclic.iter()) {
        let node = node_map[id];
        let ports = &port_tables[id];
        let is_cycle = cyclic.contains(id);
        let info_category = ports
            .def
            .map(|d| d.category.clone())
            .or_else(|| ports.contract.as_ref().map(|c| c.category.clone()))
            .unwrap_or_else(|| "process".into());

        // 把上游已解析的描述符填入本节点 incoming
        let mut raw: HashMap<String, Vec<Incoming>> = HashMap::new();
        for p in &ports.input_order {
            if let Some(list) = incoming.get_mut(&(id.clone(), p.clone())) {
                for inc in list.iter_mut() {
                    if let Some(conn) = project.connections.iter().find(|c| c.id == inc.conn_id) {
                        inc.desc = resolved_outputs
                            .get(&conn.from.node)
                            .and_then(|m| m.get(&conn.from.port))
                            .and_then(|d| d.clone());
                    }
                }
                raw.insert(p.clone(), list.clone());
            }
        }

        let (outputs, ready) = if is_cycle {
            (none_outputs(&ports.output_order), false)
        } else if node.ty == "script" && ports.contract.is_none() {
            // 生成契约诊断
            let mut d2 = Vec::new();
            resolve_node(node, ports, &raw, &mut d2);
            diags.extend(d2);
            (none_outputs(&ports.output_order), false)
        } else {
            resolve_node(node, ports, &raw, &mut diags)
        };

        let mut inputs_map: HashMap<String, Option<Descriptor>> = HashMap::new();
        for p in &ports.input_order {
            let state = raw
                .get(p)
                .and_then(|v| v.first())
                .and_then(|i| i.desc.as_ref())
                .filter(|d| {
                    let kind = ports.input_kinds.get(p).map(|s| s.as_str()).unwrap_or("any");
                    kind_accepts(kind, d)
                })
                .cloned();
            inputs_map.insert(p.clone(), state);
        }

        let structural = ports.def.map(|d| d.structural).unwrap_or(false);
        let bypassable = if structural {
            false
        } else if node.ty == "script" {
            let declared_inputs = ports.contract.as_ref().map(|c| c.inputs.len()).unwrap_or(0);
            ports.contract.as_ref().map(|c| c.category == "process").unwrap_or(false)
                && declared_inputs == 1
                && ports.output_order.len() == 1
                && inputs_map.get(&ports.input_order[0]).and_then(|d| d.clone())
                    == outputs.get(&ports.output_order[0]).and_then(|d| d.clone())
                && inputs_map.get(&ports.input_order[0]).and_then(|d| d.clone()).is_some()
        } else {
            // 仅比较声明的主输入端口；mod:* 控制端口不参与旁路判定
            let declared: Vec<&String> =
                ports.input_order.iter().filter(|p| !is_mod_port(p)).collect();
            ports.output_order.len() == 1
                && declared
                    .iter()
                    .filter_map(|p| inputs_map.get(*p).and_then(|d| d.clone()))
                    .next()
                    .map(|first| outputs.get(&ports.output_order[0]).and_then(|d| d.clone()).as_ref() == Some(&first))
                    .unwrap_or(false)
                && declared.iter().any(|p| inputs_map.get(*p).and_then(|d| d.clone()).is_some())
        };

        let mut info = NodeInfo {
            category: info_category,
            input_order: ports.input_order.clone(),
            output_order: ports.output_order.clone(),
            inputs: inputs_map,
            outputs: outputs.clone(),
            active: false,
            structural,
            bypassable,
            bypassed: false,
            ready,
            is_script: node.ty == "script",
            error: None,
        };

        // 旁路规则
        if node.bypassed {
            if bypassable {
                info.bypassed = true;
                // 直通：第一输出 = 第一可用输入
                if let Some(out_port) = ports.output_order.first() {
                    let first_input = ports.input_order.iter().find_map(|p| info.inputs.get(p).and_then(|d| d.clone()));
                    info.outputs.insert(out_port.clone(), first_input);
                }
            } else {
                diags.push(
                    Diagnostic::error(
                        "bypass_forbidden",
                        if structural {
                            "结构性节点不可旁路：它会改变速率、分量或通道数，旁路将破坏下游契约"
                        } else {
                            "该节点不可旁路（仅单输入单输出且描述符一致的纯处理节点可旁路）"
                        },
                    )
                    .at_node(&node.id),
                );
            }
        }

        resolved_outputs.insert(id.clone(), info.outputs.clone());
        nodes_info.insert(id.clone(), info);
    }

    // 调整被旁路节点对下游的描述符：已在 info.outputs 中体现（直通）

    // 找出汇点：输出类节点 + 分析器
    let mut sinks: Vec<String> = Vec::new();
    let mut analyzers: Vec<String> = Vec::new();
    for n in &project.nodes {
        let Some(info) = nodes_info.get(&n.id) else { continue };
        let is_output = info.category == "output";
        let is_analyzer = n.ty == "analyzer";
        if is_output || is_analyzer {
            sinks.push(n.id.clone());
        }
        if is_analyzer {
            analyzers.push(n.id.clone());
        }
    }
    if sinks.is_empty() && !project.nodes.is_empty() {
        diags.push(Diagnostic::warning("no_output", "没有输出节点（含频域输出）：图可以编辑，但引擎不会渲染任何内容"));
    }

    // 可达性：从汇点沿反向边遍历（使用全部连线）
    let mut active: HashSet<String> = HashSet::new();
    let mut queue: VecDeque<String> = VecDeque::new();
    for s in &sinks {
        if active.insert(s.clone()) {
            queue.push_back(s.clone());
        }
    }
    while let Some(id) = queue.pop_front() {
        if let Some(prev) = rev_adj.get(&id) {
            for p in prev {
                if active.insert(p.clone()) {
                    queue.push_back(p.clone());
                }
            }
        }
    }
    for (id, info) in nodes_info.iter_mut() {
        info.active = active.contains(id);
    }

    let ok = !diags.iter().any(|d| d.severity == "error");
    Analysis {
        ok,
        order,
        nodes: nodes_info,
        diagnostics: diags,
        sinks,
        analyzers,
    }
}
