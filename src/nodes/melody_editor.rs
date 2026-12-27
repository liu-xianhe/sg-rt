//! 音程编辑器（Melody Editor）处理节点。
//!
//! 输入一路声音（例如 440 Hz 正弦或脉冲发射器输出），按「不同时间的音调」序列实时变调演奏出乐曲：
//! - 乐谱由若干 `MelodyNote { start, dur, midi }` 组成，存在节点参数 `notes` 中；
//! - `base_midi` 指定输入信号对应的 MIDI 音高（69 = A4 = 440 Hz），音符音高相对基准音按 2^((midi-base)/12) 变调；
//! - 变调采用双读头 Hann 交叉淡变的滑动窗重采样（无需未来样本，升降调连续且不爆音）；
//! - 音符切换 / 休止通过 `fade_ms` 平滑包络与变调比，无硬切咔嗒声。

use super::*;
pub use super::interval::{midi_to_freq, note_label};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::f64::consts::PI;

const WIN: usize = 2048;
const DELAY: usize = 128;
const CAP: usize = WIN + DELAY + 64;

/// 乐谱中的一个音符：起始秒数、持续秒数、MIDI 音高。
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct MelodyNote {
    pub start: f64,
    pub dur: f64,
    pub midi: u8,
}

pub fn parse_notes(v: &Value) -> Vec<MelodyNote> {
    let Ok(mut notes) = serde_json::from_value::<Vec<MelodyNote>>(v.clone()) else {
        return Vec::new();
    };
    notes.retain(|n| n.start >= 0.0 && n.dur > 0.0 && (24..=108).contains(&n.midi));
    notes.sort_by(|a, b| a.start.total_cmp(&b.start).then(a.midi.cmp(&b.midi)));
    notes
}

pub fn notes_to_value(notes: &[MelodyNote]) -> Value {
    serde_json::to_value(notes).unwrap_or_else(|_| Value::Array(Vec::new()))
}

/// 默认示例：C 大调上行分解和弦 + 落回主音。
pub fn default_notes() -> Vec<MelodyNote> {
    [60, 64, 67, 72, 67, 64, 62, 60]
        .iter()
        .enumerate()
        .map(|(i, &midi)| MelodyNote { start: i as f64 * 0.5, dur: 0.5, midi })
        .collect()
}

pub struct MelodyEditor {
    desc: Descriptor,
    notes: Vec<MelodyNote>,
    base_midi: u8,
    length_s: f64,
    looped: bool,
    fade_ms: f64,
    gain: f64,
    channels: usize,
    fs: f64,
    buf_re: Vec<f32>,
    buf_im: Vec<f32>,
    write_pos: u64,
    phase: f64,
    ratio: f64,
    env: f64,
    time_pos: f64,
    current_midi: Option<u8>,
}

impl MelodyEditor {
    pub fn new(
        node: &Node,
        p: &Params,
        output_descs: &[Option<Descriptor>],
    ) -> Result<Self, String> {
        let desc = out_desc_at(output_descs, 0)?;
        let channels = desc.channels;
        let fs = desc.sample_rate;
        let len = CAP * channels;
        Ok(Self {
            desc,
            notes: parse_notes(node.params.get("notes").unwrap_or(&Value::Null)),
            base_midi: p.i("base_midi", 69).clamp(24, 96) as u8,
            length_s: p.f("length_s", 4.0).clamp(0.25, 60.0),
            looped: p.b("loop", true),
            fade_ms: p.f("fade_ms", 8.0).clamp(0.0, 100.0),
            gain: p.f("gain", 0.8).clamp(0.0, 2.0),
            channels,
            fs,
            buf_re: vec![0.0; len],
            buf_im: vec![0.0; len],
            write_pos: 0,
            phase: 0.0,
            ratio: 1.0,
            env: 0.0,
            time_pos: 0.0,
            current_midi: None,
        })
    }

    fn active_note(&self, t: f64) -> Option<&MelodyNote> {
        self.notes
            .iter()
            .find(|n| n.start <= t && t < n.start + n.dur)
    }

    /// 从环形缓冲按「落后写指针 dist 帧」读取插值样本（实部 / 虚部）。
    fn read_head(&self, dist: f64, c: usize) -> (f64, f64) {
        let idx = (self.write_pos as f64 - dist).rem_euclid(CAP as f64);
        let i0 = idx.floor() as usize % CAP;
        let i1 = (i0 + 1) % CAP;
        let frac = idx - idx.floor();
        let ch = self.channels;
        let re = self.buf_re[i0 * ch + c] as f64 * (1.0 - frac) + self.buf_re[i1 * ch + c] as f64 * frac;
        let im = self.buf_im[i0 * ch + c] as f64 * (1.0 - frac) + self.buf_im[i1 * ch + c] as f64 * frac;
        (re, im)
    }
}

impl Processor for MelodyEditor {
    fn process(&mut self, inputs: Vec<Option<Signal>>, ctx: &ProcessCtx) -> Result<Vec<Signal>, String> {
        let frames = ctx.frames_for(self.fs);
        let ch = self.channels;
        let sig = inputs.first().and_then(|s| s.as_ref());
        let in_re = sig.and_then(|s| match &s.data {
            Data::Real(v) => Some(v.as_slice()),
            _ => None,
        });
        let in_c = sig.and_then(|s| match &s.data {
            Data::Complex(v) => Some(v.as_slice()),
            _ => None,
        });
        let mut out = Signal::silence(&self.desc, frames);
        let alpha = (self.fs / (self.fade_ms.max(0.0) / 1000.0 * self.fs).round().max(1.0) as f64).min(1.0);

        for f in 0..frames {
            let midi_now = self.active_note(self.time_pos).map(|n| n.midi);
            self.current_midi = midi_now;
            let target_ratio = midi_now
                .map(|m| 2.0f64.powf((m as f64 - self.base_midi as f64) / 12.0))
                .unwrap_or(1.0);
            let target_env = if midi_now.is_some() { 1.0 } else { 0.0 };
            self.ratio += (target_ratio - self.ratio) * alpha;
            self.env += (target_env - self.env) * alpha;

            let wi = (self.write_pos % CAP as u64) as usize * ch;
            for c in 0..ch {
                let (ire, iim) = if let Some(v) = in_re {
                    (v.get(f * ch + c).copied().unwrap_or(0.0) as f64, 0.0)
                } else if let Some(v) = in_c {
                    let z = v.get(f * ch + c).copied().unwrap_or(Complex32::new(0.0, 0.0));
                    (z.re as f64, z.im as f64)
                } else {
                    (0.0, 0.0)
                };
                self.buf_re[wi + c] = ire as f32;
                self.buf_im[wi + c] = iim as f32;
            }

            let shifted = self.env > 1e-4 && (self.ratio - 1.0).abs() > 1e-4;
            let w1 = 0.5 - 0.5 * (2.0 * PI * self.phase / WIN as f64).cos();
            let w2 = 1.0 - w1;
            let d1 = DELAY as f64 + self.phase;
            let d2 = DELAY as f64 + (self.phase + WIN as f64 * 0.5).rem_euclid(WIN as f64);

            match &mut out.data {
                Data::Real(v) => {
                    for c in 0..ch {
                        let ire = in_re.map(|x| x.get(f * ch + c).copied().unwrap_or(0.0) as f64).unwrap_or(0.0);
                        let s = if shifted {
                            let (r1, _) = self.read_head(d1, c);
                            let (r2, _) = self.read_head(d2, c);
                            (w1 * r1 + w2 * r2) * self.env * self.gain
                        } else {
                            ire * self.env * self.gain
                        };
                        v[f * ch + c] = s as f32;
                    }
                }
                Data::Complex(v) => {
                    for c in 0..ch {
                        let (ire, iim) = in_c
                            .map(|x| {
                                let z = x.get(f * ch + c).copied().unwrap_or(Complex32::new(0.0, 0.0));
                                (z.re as f64, z.im as f64)
                            })
                            .unwrap_or((0.0, 0.0));
                        let s = if shifted {
                            let (r1, m1) = self.read_head(d1, c);
                            let (r2, m2) = self.read_head(d2, c);
                            (
                                (w1 * r1 + w2 * r2) * self.env * self.gain,
                                (w1 * m1 + w2 * m2) * self.env * self.gain,
                            )
                        } else {
                            (ire * self.env * self.gain, iim * self.env * self.gain)
                        };
                        v[f * ch + c] = Complex32::new(s.0 as f32, s.1 as f32);
                    }
                }
                _ => {}
            }

            // 读头距写指针 d = DELAY + phase；读出速率 dr/dn = 1 - d' = ratio，故相位步进为 1 - ratio。
            self.phase = (self.phase + (1.0 - self.ratio)).rem_euclid(WIN as f64);
            self.write_pos += 1;
            self.time_pos += 1.0 / self.fs;
            if self.time_pos >= self.length_s {
                if self.looped {
                    self.time_pos %= self.length_s;
                } else {
                    self.time_pos = self.length_s;
                }
            }
        }
        // 同步输出本片最后一个音符的音程数据（相对「基准音」计算半音距离）
        let mut sum_sq = 0.0f64;
        if let Some(v) = in_re {
            for f in 0..frames {
                let x = v.get(f * ch).copied().unwrap_or(0.0) as f64;
                sum_sq += x * x;
            }
        }
        let rms = (sum_sq / frames.max(1) as f64).sqrt();
        let level_db = if rms <= 1e-9 { -120.0 } else { (20.0 * rms.log10()) as f32 };
        let pitch = match self.current_midi {
            Some(midi) => super::interval::from_midi_f(
                midi as f64,
                self.base_midi,
                self.env as f32,
                level_db,
            ),
            None => IntervalData {
                active: false,
                level_db,
                ..Default::default()
            },
        };
        Ok(vec![
            out,
            Signal {
                desc: Descriptor::interval(),
                data: Data::Interval(pitch),
            },
        ])
    }

    fn set_param(&mut self, key: &str, value: f64) {
        if key == "gain" {
            self.gain = value.clamp(0.0, 2.0);
        }
    }

    fn readings(&self) -> std::collections::HashMap<String, f64> {
        let mut m = std::collections::HashMap::new();
        m.insert("变调比".into(), self.ratio);
        m.insert("序列位置".into(), self.time_pos);
        if let Some(midi) = self.current_midi {
            m.insert("当前音符".into(), midi as f64);
            m.insert("当前音高".into(), midi_to_freq(midi as f64));
        }
        m
    }
}
