//! 音频八度升降处理节点。
//!
//! 双读头 Hann 交叉淡变滑动窗变调：输出时长与输入一致，升八度 = 频率 ×2、
//! 降八度 = 频率 ÷2，不产生播放速度变化。环形缓冲长度与双读头间距自适应
//! 对齐输入基波周期的整数倍，使交叉淡变全程相干，避免纯音深幅度调制。

use super::*;
use std::f64::consts::PI;

const MAX_LEN: usize = 4096;
const UPDATE_EVERY: u64 = 2048;

pub struct OctaveShift {
    desc: Descriptor,
    channels: usize,
    ratio: f64,
    mix: f64,
    gain: f64,
    buf_re: Vec<f32>,
    buf_im: Vec<f32>,
    len: usize,
    sep: f64,
    write_pos: u64,
    phase: f64,
    has_imag: bool,
}

impl OctaveShift {
    pub fn new(p: &Params, outputs: &[Option<Descriptor>]) -> Result<Self, String> {
        let desc = out_desc_at(outputs, 0)?;
        let channels = desc.channels;
        let octaves = p.f("octaves", 1.0).clamp(0.25, 3.0);
        let up = p.s("direction", "up") == "up";
        let ratio = if up { 2.0f64.powf(octaves) } else { 2.0f64.powf(-octaves) };
        let ring = MAX_LEN * channels;
        Ok(Self {
            desc,
            channels,
            ratio,
            mix: p.f("mix", 1.0).clamp(0.0, 1.0),
            gain: p.f("gain", 1.0).clamp(0.0, 2.0),
            buf_re: vec![0.0; ring],
            buf_im: vec![0.0; ring],
            len: 2048,
            sep: 1024.0,
            write_pos: 0,
            phase: 0.0,
            has_imag: false,
        })
    }

    fn read_head(&self, dist: f64, c: usize) -> (f64, f64) {
        let idx = (self.write_pos as f64 - dist).rem_euclid(self.len as f64);
        let i0 = idx.floor() as usize % self.len;
        let i1 = (i0 + 1) % self.len;
        let frac = idx - idx.floor();
        let ch = self.channels;
        let re = self.buf_re[i0 * ch + c] as f64 * (1.0 - frac) + self.buf_re[i1 * ch + c] as f64 * frac;
        let im = self.buf_im[i0 * ch + c] as f64 * (1.0 - frac) + self.buf_im[i1 * ch + c] as f64 * frac;
        (re, im)
    }

    /// 从环形缓冲估计输入基波周期（上升过零间隔），把缓冲长度和读头间距
    /// 对齐到周期的整数倍，使两段取模区间内的读头都保持相位相干。
    fn update_period(&mut self) {
        let ch = self.channels;
        let n = self.len.min(self.write_pos as usize);
        if n < 256 {
            return;
        }
        let start = self.write_pos as usize - n;
        let mut vals = Vec::with_capacity(n);
        for k in 0..n {
            let idx = (start + k) % self.len;
            let (re, im) = (self.buf_re[idx * ch] as f64, self.buf_im[idx * ch] as f64);
            vals.push(if self.has_imag { re.hypot(im) } else { re });
        }
        let mean = vals.iter().sum::<f64>() / n as f64;
        let peak = vals.iter().map(|v| v.abs()).fold(0.0f64, f64::max);
        if peak < 1e-4 {
            return;
        }
        let thresh = mean.max(0.0) + peak * 0.02;
        let mut first = None;
        let mut last = None;
        let mut crossings = 0usize;
        for i in 1..n {
            if vals[i - 1] <= thresh && vals[i] > thresh {
                if first.is_none() {
                    first = Some(i);
                }
                last = Some(i);
                crossings += 1;
            }
        }
        if let (Some(a), Some(b)) = (first, last) {
            if crossings >= 4 && b > a {
                let p = (b - a) as f64 / (crossings - 1) as f64;
                if (16.0..=1024.0).contains(&p) {
                    let k = (2048.0 / p).round().max(4.0);
                    let new_len = (k * p).round() as usize;
                    self.len = new_len.clamp(1024, MAX_LEN);
                    let half = (self.len as f64 * 0.5 / p).round().max(1.0);
                    self.sep = (half * p).clamp(self.len as f64 * 0.2, self.len as f64 * 0.8);
                }
            }
        }
    }
}

impl Processor for OctaveShift {
    fn process(&mut self, inputs: Vec<Option<Signal>>, _ctx: &ProcessCtx) -> Result<Vec<Signal>, String> {
        let sig = inputs.first().and_then(|s| s.as_ref());
        let ch = self.channels;
        let frames = sig.map(|s| s.frames()).unwrap_or(0);
        let mut out = Signal::silence(&self.desc, frames);
        let in_re = sig.and_then(|s| match &s.data {
            Data::Real(v) => Some(v.as_slice()),
            _ => None,
        });
        let in_c = sig.and_then(|s| match &s.data {
            Data::Complex(v) => Some(v.as_slice()),
            _ => None,
        });
        let ratio = self.ratio;
        let shifted = ratio > 1.001 || ratio < 0.999;

        for f in 0..frames {
            if shifted && self.write_pos >= MAX_LEN as u64 && self.write_pos % UPDATE_EVERY == 0 {
                self.update_period();
            }
            let wi = (self.write_pos % self.len as u64) as usize * ch;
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
                if iim.abs() > 1e-6 {
                    self.has_imag = true;
                }
            }
            let d1 = self.phase;
            let d2 = (self.phase + self.sep).rem_euclid(self.len as f64);
            // 各自延迟的 Hann 权重归一化：读头回绕瞬间权重恰为 0，且两权重之和恒为 1。
            let w1 = 0.5 - 0.5 * (2.0 * PI * d1 / self.len as f64).cos();
            let w2 = 0.5 - 0.5 * (2.0 * PI * d2 / self.len as f64).cos();
            let norm = (w1 + w2).max(1e-6);
            let w1 = w1 / norm;
            let w2 = w2 / norm;
            let dry_w = 1.0 - self.mix;
            let wet_w = self.mix;
            match &mut out.data {
                Data::Real(v) => {
                    for c in 0..ch {
                        let ire = in_re.map(|x| x.get(f * ch + c).copied().unwrap_or(0.0) as f64).unwrap_or(0.0);
                        let wet = if shifted {
                            let (r1, _) = self.read_head(d1, c);
                            let (r2, _) = self.read_head(d2, c);
                            w1 * r1 + w2 * r2
                        } else {
                            ire
                        };
                        v[f * ch + c] = ((dry_w * ire + wet_w * wet) * self.gain) as f32;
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
                        let (wr, wi_) = if shifted {
                            let (r1, m1) = self.read_head(d1, c);
                            let (r2, m2) = self.read_head(d2, c);
                            (w1 * r1 + w2 * r2, w1 * m1 + w2 * m2)
                        } else {
                            (ire, iim)
                        };
                        v[f * ch + c] = Complex32::new(
                            ((dry_w * ire + wet_w * wr) * self.gain) as f32,
                            ((dry_w * iim + wet_w * wi_) * self.gain) as f32,
                        );
                    }
                }
                _ => {}
            }
            self.phase = (self.phase + (1.0 - ratio)).rem_euclid(self.len as f64);
            self.write_pos += 1;
        }
        Ok(vec![out])
    }

    fn set_param(&mut self, key: &str, value: f64) {
        if key == "gain" {
            self.gain = value.clamp(0.0, 2.0);
        } else if key == "octaves" {
            self.ratio = 2.0f64.powf(value.clamp(-3.0, 3.0) * if self.ratio >= 1.0 { 1.0 } else { -1.0 });
        }
    }

    fn readings(&self) -> std::collections::HashMap<String, f64> {
        let mut m = std::collections::HashMap::new();
        m.insert("变调比".into(), self.ratio);
        m.insert("半音数".into(), 12.0 * self.ratio.log2());
        m
    }
}
