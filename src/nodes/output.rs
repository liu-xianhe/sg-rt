//! 输出类节点：实时设备输出（送入声卡）与实时文件录制（逐块写盘）。

use super::dsp::db_to_lin;
use super::*;
use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::PathBuf;

pub fn create(
    node: &Node,
    p: &Params,
    inputs: &[Option<Descriptor>],
) -> Result<Box<dyn Processor>, String> {
    match node.ty.as_str() {
        "device_output" => Ok(Box::new(DeviceOutput::new(p, inputs)?)),
        "file_output" => Ok(Box::new(FileOutput::new(p, inputs)?)),
        other => Err(format!("未知输出节点：{other}")),
    }
}

// ---------------------------------------------------------------------------
// 设备输出：每个调度片把带增益的采样放进缓冲，由实时图在片末取走混入声卡输出。
// ---------------------------------------------------------------------------

struct DeviceOutput {
    desc: Descriptor,
    gain: f64,
    buf: Vec<Vec<f32>>,
}

impl DeviceOutput {
    fn new(p: &Params, inputs: &[Option<Descriptor>]) -> Result<Self, String> {
        let desc = desc_at(inputs, 0)?;
        Ok(Self {
            gain: db_to_lin(p.f("gain_db", -3.0)),
            buf: vec![Vec::new(); desc.channels],
            desc,
        })
    }
}

impl Processor for DeviceOutput {
    fn process(&mut self, inputs: Vec<Option<Signal>>, ctx: &ProcessCtx) -> Result<Vec<Signal>, String> {
        let ch = self.desc.channels;
        let frames = ctx.frames_for(self.desc.sample_rate);
        if let Some(sig) = inputs.first().and_then(|s| s.as_ref()) {
            match &sig.data {
                Data::Real(v) => {
                    for c in 0..ch {
                        let dst = &mut self.buf[c];
                        dst.reserve(frames);
                        for f in 0..frames {
                            dst.push(v.get(f * ch + c).copied().unwrap_or(0.0) * self.gain as f32);
                        }
                    }
                }
                Data::Complex(v) => {
                    for c in 0..ch {
                        let dst = &mut self.buf[c];
                        dst.reserve(frames);
                        for f in 0..frames {
                            dst.push(v.get(f * ch + c).map(|z| z.re).unwrap_or(0.0) * self.gain as f32);
                        }
                    }
                }
                _ => {}
            }
        }
        Ok(Vec::new())
    }

    fn set_param(&mut self, key: &str, value: f64) {
        if key == "gain_db" {
            self.gain = db_to_lin(value);
        }
    }

    fn sink_samples(&mut self) -> Option<Vec<Vec<f32>>> {
        if self.buf.first().map(|v| v.is_empty()).unwrap_or(true) {
            None
        } else {
            // 取走本片采样后立刻重建空缓冲，保证后续片继续按声道写入。
            let out = std::mem::replace(&mut self.buf, vec![Vec::new(); self.desc.channels]);
            Some(out)
        }
    }
}

// ---------------------------------------------------------------------------
// 文件输出：实时录制，逐片追加写入 WAV / CSV / RAW f32，停止时收尾。
// ---------------------------------------------------------------------------

enum StreamWriter {
    Wav {
        writer: hound::WavWriter<BufWriter<File>>,
        bits: String,
    },
    Csv(BufWriter<File>),
    Raw(BufWriter<File>),
}

struct FileOutput {
    desc: Descriptor,
    path: String,
    format: String,
    bit_depth: String,
    writer: Option<StreamWriter>,
    written: Option<String>,
    failed: Option<String>,
}

impl FileOutput {
    fn new(p: &Params, inputs: &[Option<Descriptor>]) -> Result<Self, String> {
        let desc = desc_at(inputs, 0)?;
        Ok(Self {
            path: p.s("path", ""),
            format: p.s("format", "wav"),
            bit_depth: p.s("bit_depth", "16"),
            writer: None,
            written: None,
            failed: None,
            desc,
        })
    }

    fn resolve_path(&self, ctx: &ProcessCtx) -> Result<PathBuf, String> {
        if self.path.trim().is_empty() {
            return Err("文件输出节点未设置输出路径".into());
        }
        let p = PathBuf::from(&self.path);
        let full = if p.is_absolute() {
            p
        } else if let Some(dir) = ctx.project_dir {
            dir.join(p)
        } else {
            p
        };
        if let Some(parent) = full.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)
                    .map_err(|e| format!("无法创建输出目录 {}：{e}", parent.display()))?;
            }
        }
        Ok(full)
    }

    fn open(&mut self, ctx: &ProcessCtx) -> Result<(), String> {
        let path = self.resolve_path(ctx)?;
        let file = File::create(&path).map_err(|e| format!("无法创建输出文件 {}：{e}", path.display()))?;
        let writer = BufWriter::with_capacity(64 * 1024, file);
        match self.format.as_str() {
            "csv" => {
                self.writer = Some(StreamWriter::Csv(writer));
                self.written = Some(path.to_string_lossy().to_string());
            }
            "raw_f32" => {
                self.writer = Some(StreamWriter::Raw(writer));
                self.written = Some(path.to_string_lossy().to_string());
            }
            _ => {
                let ch = self.desc.channels as u16;
                let rate = self.desc.sample_rate.round().clamp(1.0, 4_000_000.0) as u32;
                let (bits, fmt) = match self.bit_depth.as_str() {
                    "24" => (24u16, hound::SampleFormat::Int),
                    "32f" => (32u16, hound::SampleFormat::Float),
                    _ => (16u16, hound::SampleFormat::Int),
                };
                let spec = hound::WavSpec {
                    channels: ch,
                    sample_rate: rate,
                    bits_per_sample: bits,
                    sample_format: fmt,
                };
                let w = hound::WavWriter::new(writer, spec).map_err(|e| format!("无法创建 WAV：{e}"))?;
                self.writer = Some(StreamWriter::Wav {
                    writer: w,
                    bits: self.bit_depth.clone(),
                });
                self.written = Some(path.to_string_lossy().to_string());
            }
        }
        Ok(())
    }

    fn write_block(&mut self, sig: &Signal, frames: usize) -> Result<(), String> {
        let ch = self.desc.channels;
        let get = |data: &Data, f: usize, c: usize| -> f32 {
            match data {
                Data::Real(v) => v.get(f * ch + c).copied().unwrap_or(0.0),
                Data::Complex(v) => v.get(f * ch + c).map(|z| z.re).unwrap_or(0.0),
                _ => 0.0,
            }
        };
        let Some(w) = self.writer.as_mut() else { return Ok(()) };
        match w {
            StreamWriter::Wav { writer, bits } => {
                for f in 0..frames {
                    for c in 0..ch {
                        let x = get(&sig.data, f, c).clamp(-1.0, 1.0);
                        match bits.as_str() {
                            "32f" => writer.write_sample(x).map_err(|e| e.to_string())?,
                            "24" => {
                                let v = (x as f64 * 8_388_607.0).round() as i32;
                                writer.write_sample(v).map_err(|e| e.to_string())?;
                            }
                            _ => {
                                let v = (x as f64 * 32767.0).round().clamp(-32768.0, 32767.0) as i16;
                                writer.write_sample(v).map_err(|e| e.to_string())?;
                            }
                        }
                    }
                }
            }
            StreamWriter::Csv(w) => {
                for f in 0..frames {
                    for c in 0..ch {
                        if c > 0 {
                            w.write_all(b",").map_err(|e| e.to_string())?;
                        }
                        write!(w, "{:.7}", get(&sig.data, f, c)).map_err(|e| e.to_string())?;
                    }
                    w.write_all(b"\n").map_err(|e| e.to_string())?;
                }
            }
            StreamWriter::Raw(w) => {
                for f in 0..frames {
                    for c in 0..ch {
                        let x = get(&sig.data, f, c);
                        w.write_all(&x.to_le_bytes()).map_err(|e| e.to_string())?;
                    }
                }
            }
        }
        Ok(())
    }
}

impl Processor for FileOutput {
    fn process(&mut self, inputs: Vec<Option<Signal>>, ctx: &ProcessCtx) -> Result<Vec<Signal>, String> {
        if self.failed.is_some() {
            return Ok(Vec::new());
        }
        if self.writer.is_none() {
            if let Err(e) = self.open(ctx) {
                self.failed = Some(e.clone());
                return Err(e);
            }
        }
        let frames = ctx.frames_for(self.desc.sample_rate);
        if let Some(sig) = inputs.first().and_then(|s| s.as_ref()) {
            if let Err(e) = self.write_block(sig, frames) {
                self.failed = Some(e.clone());
                return Err(e);
            }
        }
        Ok(Vec::new())
    }

    fn finish(&mut self, _ctx: &ProcessCtx) -> Result<(), String> {
        match self.writer.take() {
            Some(StreamWriter::Wav { writer, .. }) => writer.finalize().map_err(|e| format!("写入 WAV 失败：{e}")),
            Some(StreamWriter::Csv(mut w)) => w.flush().map_err(|e| e.to_string()),
            Some(StreamWriter::Raw(mut w)) => w.flush().map_err(|e| e.to_string()),
            None => Ok(()),
        }
    }

    fn output_path(&self) -> Option<String> {
        self.written.clone()
    }
}
