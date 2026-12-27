//! 脚本节点处理器：把每个调度片的输入数组编码后交给隔离工作进程，并解码回统一信号。

use super::*;
use crate::scripting::worker::ScriptWorker;
use crate::scripting::{Contract, ContractPort};
use base64::Engine as _;
use serde_json::{json, Map, Value};
use std::sync::atomic::{AtomicU64, Ordering};

static INSTANCE_SEQ: AtomicU64 = AtomicU64::new(1);

pub fn create(
    node: &Node,
    input_descs: &[Option<Descriptor>],
    output_descs: &[Option<Descriptor>],
) -> Result<Box<dyn Processor>, String> {
    let script = node.script.as_ref().ok_or("脚本节点缺少脚本定义")?;
    let contract_val = script.contract.as_ref().ok_or("脚本节点缺少编译契约")?;
    let contract = Contract::from_value(contract_val)?;
    let sandbox = std::env::temp_dir().join(format!(
        "sg_sandbox_{}_{}",
        std::process::id(),
        INSTANCE_SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::create_dir_all(&sandbox);
    let mut params = Map::new();
    for p in &contract.params {
        let v = node.params.get(&p.name).cloned().unwrap_or_else(|| p.default.clone());
        params.insert(p.name.clone(), v);
    }
    let mut var_init = Map::new();
    for v in &contract.variables {
        var_init.insert(v.name.clone(), v.default.clone());
    }
    for (k, v) in &script.var_init {
        if contract.variables.iter().any(|c| &c.name == k) {
            var_init.insert(k.clone(), v.clone());
        }
    }
    let work_dir = std::env::current_dir()
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_else(|_| ".".into());
    let init = json!({
        "cmd": "init",
        "source": script.source,
        "entry": contract.entry,
        "contract": contract_val,
        "params": Value::Object(params),
        "var_init": Value::Object(var_init),
        "sandbox_dir": sandbox.to_string_lossy(),
        "work_dir": work_dir,
    });
    let mut worker = ScriptWorker::spawn(5.0)?;
    if let Err(e) = worker.init(&init) {
        let extra = worker.stderr_text();
        return Err(if extra.is_empty() { e } else { format!("{e}；stderr: {extra}") });
    }
    Ok(Box::new(ScriptProcessor {
        worker,
        contract,
        input_descs: input_descs.to_vec(),
        output_descs: output_descs.to_vec(),
        readings: std::collections::HashMap::new(),
        vars: std::collections::HashMap::new(),
        mod_params: std::collections::HashMap::new(),
        sandbox,
    }))
}

struct ScriptProcessor {
    worker: ScriptWorker,
    contract: Contract,
    input_descs: Vec<Option<Descriptor>>,
    output_descs: Vec<Option<Descriptor>>,
    readings: std::collections::HashMap<String, f64>,
    vars: std::collections::HashMap<String, f64>,
    /// 由 `mod:<name>` 控制端口驱动的脚本数值参数（每片覆盖生效）
    mod_params: std::collections::HashMap<String, f64>,
    sandbox: std::path::PathBuf,
}

fn encode_stream_real(data: &[f32]) -> String {
    let mut bytes = Vec::with_capacity(data.len() * 4);
    for x in data {
        bytes.extend_from_slice(&x.to_le_bytes());
    }
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

fn encode_stream_complex(data: &[Complex32]) -> String {
    let mut bytes = Vec::with_capacity(data.len() * 8);
    for z in data {
        bytes.extend_from_slice(&z.re.to_le_bytes());
        bytes.extend_from_slice(&z.im.to_le_bytes());
    }
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

impl ScriptProcessor {
    fn build_payload(
        &self,
        inputs: &[Option<Signal>],
        ctx: &ProcessCtx,
    ) -> Result<(Map<String, Value>, usize), String> {
        let mut payload = Map::new();
        let mut call_frames: Option<usize> = None;

        for (idx, port) in self.contract.inputs.iter().enumerate() {
            let sig = inputs.get(idx).and_then(|s| s.as_ref());
            match port.kind.as_str() {
                "stream" => {
                    let desc = self.input_descs.get(idx).and_then(|d| d.clone());
                    let rate = desc.as_ref().map(|d| d.sample_rate).unwrap_or(48000.0);
                    let ch = port.channels.unwrap_or(1).max(1);
                    let frames = ctx.frames_for(rate);
                    call_frames.get_or_insert(frames);
                    let want_complex = port.format.as_deref() == Some("complex");
                    let data_json = if want_complex {
                        let mut buf = vec![Complex32::new(0.0, 0.0); frames * ch];
                        match sig.map(|s| &s.data) {
                            Some(Data::Complex(v)) => {
                                let n = buf.len().min(v.len());
                                buf[..n].copy_from_slice(&v[..n]);
                            }
                            Some(Data::Real(v)) => {
                                for i in 0..buf.len().min(v.len()) {
                                    buf[i] = Complex32::new(v[i], 0.0);
                                }
                            }
                            _ => {}
                        }
                        json!({ "kind": "stream", "format": "complex", "channels": ch, "frames": frames, "data": encode_stream_complex(&buf) })
                    } else {
                        let mut buf = vec![0.0f32; frames * ch];
                        match sig.map(|s| &s.data) {
                            Some(Data::Real(v)) => {
                                let n = buf.len().min(v.len());
                                buf[..n].copy_from_slice(&v[..n]);
                            }
                            Some(Data::Complex(v)) => {
                                for i in 0..buf.len().min(v.len()) {
                                    buf[i] = v[i].re;
                                }
                            }
                            _ => {}
                        }
                        json!({ "kind": "stream", "format": "real", "channels": ch, "frames": frames, "data": encode_stream_real(&buf) })
                    };
                    payload.insert(port.name.clone(), data_json);
                }
                "spectrum" => {
                    let ch = port.channels.unwrap_or(1).max(1);
                    let bins;
                    let meta_json;
                    let frame: Vec<Complex32>;
                    match sig.map(|s| &s.data) {
                        Some(Data::Spectrum(frames)) => {
                            let desc_meta = sig
                                .and_then(|s| s.desc.spectrum.clone())
                                .ok_or("谱帧输入缺少元信息")?;
                            bins = desc_meta.fft_size;
                            meta_json = json!({
                                "fft_size": desc_meta.fft_size, "hop": desc_meta.hop,
                                "frame_rate": desc_meta.frame_rate, "window": desc_meta.window,
                                "sample_rate": sig.map(|s| s.desc.sample_rate).unwrap_or(48000.0),
                                "source_format": desc_meta.source_format,
                            });
                            // 契约目前一次调用处理一帧谱：取最新一帧，没有新帧时送零谱
                            frame = frames
                                .last()
                                .map(|f| f.clone())
                                .unwrap_or_else(|| vec![Complex32::new(0.0, 0.0); bins * ch]);
                            call_frames.get_or_insert(ctx.frames_for(sig.map(|s| s.desc.sample_rate).unwrap_or(48000.0)));
                        }
                        _ => {
                            bins = 256;
                            meta_json = json!({
                                "fft_size": 256, "hop": 128, "frame_rate": 375.0, "window": "hann",
                                "sample_rate": 48000.0, "source_format": "real"
                            });
                            frame = vec![Complex32::new(0.0, 0.0); bins * ch];
                            call_frames.get_or_insert(48);
                        }
                    }
                    // numpy 期望形状 (bins, ch)：将通道优先帧转换为频点优先布局
                    let mut bytes = Vec::with_capacity(frame.len() * 8);
                    for b in 0..bins {
                        for c in 0..ch {
                            let z = frame.get(c * bins + b).copied().unwrap_or(Complex32::new(0.0, 0.0));
                            bytes.extend_from_slice(&z.re.to_le_bytes());
                            bytes.extend_from_slice(&z.im.to_le_bytes());
                        }
                    }
                    payload.insert(
                        port.name.clone(),
                        json!({ "kind": "spectrum", "channels": ch, "meta": meta_json, "data": base64::engine::general_purpose::STANDARD.encode(bytes) }),
                    );
                }
                _ => {
                    // control
                    let v = match sig.map(|s| &s.data) {
                        Some(Data::Control(x)) => *x,
                        _ => 0.0,
                    };
                    call_frames.get_or_insert(1);
                    payload.insert(port.name.clone(), json!({ "kind": "control", "value": v }));
                }
            }
        }
        let frames = call_frames.unwrap_or_else(|| {
            // 输入类脚本没有输入端口：本片帧数由输出的采样率决定（SampleRate 形参）
            self.output_descs
                .iter()
                .flatten()
                .find(|d| d.kind == SampleKind::Stream)
                .map(|d| ctx.frames_for(d.sample_rate))
                .unwrap_or(1)
        });
        Ok((payload, frames))
    }
}

fn decode_stream_real(resp: &Value, name: &str, expected_frames: usize, channels: usize) -> Result<Vec<f32>, String> {
    let o = resp.get(name).ok_or_else(|| format!("脚本响应缺少输出端口 {name}"))?;
    let raw = base64::engine::general_purpose::STANDARD
        .decode(o.get("data").and_then(|v| v.as_str()).unwrap_or(""))
        .map_err(|e| format!("输出 {name} 的数组解码失败：{e}"))?;
    if raw.len() != expected_frames * channels * 4 {
        return Err(format!(
            "脚本输出 {name} 的实数数组长度不符：期望 {expected_frames} 帧 × {channels} 通道，实际 {} 字节",
            raw.len()
        ));
    }
    let mut out = Vec::with_capacity(expected_frames * channels);
    for c in raw.chunks_exact(4) {
        out.push(f32::from_le_bytes([c[0], c[1], c[2], c[3]]));
    }
    Ok(out)
}

fn decode_stream_complex(resp: &Value, name: &str, expected_frames: usize, channels: usize) -> Result<Vec<Complex32>, String> {
    let o = resp.get(name).ok_or_else(|| format!("脚本响应缺少输出端口 {name}"))?;
    let raw = base64::engine::general_purpose::STANDARD
        .decode(o.get("data").and_then(|v| v.as_str()).unwrap_or(""))
        .map_err(|e| format!("输出 {name} 的数组解码失败：{e}"))?;
    if raw.len() != expected_frames * channels * 8 {
        return Err(format!(
            "脚本输出 {name} 的复数数组长度不符：期望 {expected_frames} 帧 × {channels} 通道，实际 {} 字节",
            raw.len()
        ));
    }
    let mut out = Vec::with_capacity(expected_frames * channels);
    for c in raw.chunks_exact(8) {
        let re = f32::from_le_bytes([c[0], c[1], c[2], c[3]]);
        let im = f32::from_le_bytes([c[4], c[5], c[6], c[7]]);
        out.push(Complex32::new(re, im));
    }
    Ok(out)
}

impl Processor for ScriptProcessor {
    fn process(&mut self, inputs: Vec<Option<Signal>>, ctx: &ProcessCtx) -> Result<Vec<Signal>, String> {
        let (payload, call_frames) = self.build_payload(&inputs, ctx)?;
        let mut msg = json!({ "cmd": "call", "frames": call_frames, "inputs": Value::Object(payload) });
        if !self.mod_params.is_empty() {
            let mut m = serde_json::Map::new();
            for (k, v) in &self.mod_params {
                m.insert(k.clone(), json!(v));
            }
            msg["params"] = Value::Object(m);
        }
        let resp = self.worker.call(msg).map_err(|e| format!("{e}"))?;
        if !resp.get("ok").and_then(|v| v.as_bool()).unwrap_or(false) {
            if let Some(err) = resp.get("error") {
                let ty = err.get("type").and_then(|v| v.as_str()).unwrap_or("Error");
                let message = err.get("message").and_then(|v| v.as_str()).unwrap_or("");
                let line = err.get("line").and_then(|v| v.as_u64()).unwrap_or(0);
                return Err(if line > 0 {
                    format!("脚本运行错误：{ty}: {message}（第 {line} 行）")
                } else {
                    format!("脚本运行错误：{ty}: {message}")
                });
            }
            return Err("脚本运行失败".into());
        }

        // 读数与变量
        self.readings.clear();
        if let Some(r) = resp.get("readings").and_then(|v| v.as_object()) {
            for (k, v) in r {
                if let Some(x) = v.as_f64() {
                    self.readings.insert(k.clone(), x);
                }
            }
        }
        self.vars.clear();
        if let Some(r) = resp.get("vars").and_then(|v| v.as_object()) {
            for (k, v) in r {
                if let Some(x) = v.as_f64() {
                    self.vars.insert(k.clone(), x);
                }
            }
        }

        let outs_json = resp.get("outputs").cloned().unwrap_or_else(|| json!({}));
        let mut outputs: Vec<Signal> = Vec::new();
        for (idx, port) in self.contract.outputs.iter().enumerate() {
            let desc = self
                .output_descs
                .get(idx)
                .and_then(|d| d.clone())
                .ok_or_else(|| format!("缺少输出端口 {} 的描述符", port.name))?;
            let info = &port;
            let data = match info.kind.as_str() {
                "stream" => {
                    let frames = ctx.frames_for(desc.sample_rate);
                    let ch = info.channels.unwrap_or(1).max(1);
                    if desc.format == Format::Complex {
                        Data::Complex(decode_stream_complex(&outs_json, &port.name, frames, ch)?)
                    } else {
                        Data::Real(decode_stream_real(&outs_json, &port.name, frames, ch)?)
                    }
                }
                "spectrum" => {
                    let meta = desc.spectrum.clone().ok_or("谱帧输出缺少元信息")?;
                    let bins = meta.fft_size;
                    let ch = info.channels.unwrap_or(1).max(1);
                    let o = outs_json
                        .get(&port.name)
                        .ok_or_else(|| format!("脚本响应缺少输出端口 {}", port.name))?;
                    let raw = base64::engine::general_purpose::STANDARD
                        .decode(o.get("data").and_then(|v| v.as_str()).unwrap_or(""))
                        .map_err(|e| format!("谱帧输出 {} 解码失败：{e}", port.name))?;
                    if raw.len() != bins * ch * 8 {
                        return Err(format!(
                            "谱帧输出 {} 长度不符：期望 {bins} 频点 × {ch} 通道",
                            port.name
                        ));
                    }
                    // numpy 形状 (bins, ch) → 引擎帧布局通道优先 [ch * bins + bin]
                    let mut frame = vec![Complex32::new(0.0, 0.0); bins * ch];
                    for b in 0..bins {
                        for c in 0..ch {
                            let off = (b * ch + c) * 8;
                            let re = f32::from_le_bytes([raw[off], raw[off + 1], raw[off + 2], raw[off + 3]]);
                            let im = f32::from_le_bytes([raw[off + 4], raw[off + 5], raw[off + 6], raw[off + 7]]);
                            frame[c * bins + b] = Complex32::new(re, im);
                        }
                    }
                    Data::Spectrum(vec![frame])
                }
                "control" => {
                    let v = outs_json
                        .get(&port.name)
                        .and_then(|o| o.get("value"))
                        .and_then(|v| v.as_f64())
                        .unwrap_or(0.0) as f32;
                    Data::Control(v)
                }
                other => return Err(format!("不支持的脚本输出类别：{other}")),
            };
            outputs.push(Signal { desc, data });
        }
        Ok(outputs)
    }

    fn readings(&self) -> std::collections::HashMap<String, f64> {
        self.readings.clone()
    }

    fn vars(&self) -> std::collections::HashMap<String, f64> {
        self.vars.clone()
    }

    fn set_param(&mut self, key: &str, value: f64) {
        // 仅脚本的 float/int 参数暴露为 mod 端口；未知键忽略
        if self.contract.params.iter().any(|p| p.name == key && p.inject.is_none()) {
            self.mod_params.insert(key.to_string(), value);
        }
    }
}

impl Drop for ScriptProcessor {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.sandbox);
    }
}

#[allow(dead_code)]
fn _contract_port_unused(_: &ContractPort) {}
