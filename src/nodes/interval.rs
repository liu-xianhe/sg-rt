//! 音程数据的公共换算（音名、频率、音程中文名、五度圈顺序）与「最接近音程」检测节点。
//!
//! 检测采用降采样 + YIN 归一化差分函数（CMND）估计基频：
//! - 把输入单声道降到约 12 kHz，1024 点环形缓冲、每 20 ms 分析一次，开销低；
//! - 在 [min_freq, max_freq] 内找第一个低于门限的局部最小周期，抛物线插值提高音分精度；
//! - 转成最接近的 MIDI 半音，输出相对参考音的半音数、音分偏差与置信度。

use super::*;
use crate::engine::IntervalData;
use std::collections::HashMap;

pub const NAMES: [&str; 12] = ["C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B"];
/// 五度圈顺时针音级顺序：每前进一格为 +7 半音（纯五度）。
pub const FIFTH_ORDER: [usize; 12] = [0, 7, 2, 9, 4, 11, 6, 1, 8, 3, 10, 5];
/// 五度圈上每个音级的显示名（与 FIFTH_ORDER 对应；使用 ASCII # 避免字体缺字方框）。
pub const FIFTH_LABELS: [&str; 12] = ["C", "G", "D", "A", "E", "B", "F#", "C#", "G#", "D#", "A#", "F"];

pub fn note_label(midi: u8) -> String {
    let m = midi.clamp(0, 127) as usize;
    format!("{}{}", NAMES[m % 12], m / 12 as usize - 1)
}

pub fn midi_to_freq(midi: f64) -> f64 {
    440.0 * 2.0f64.powf((midi - 69.0) / 12.0)
}

/// 由连续 MIDI 音高构造最接近的半音音程数据。
pub fn from_midi_f(
    midi_f: f64,
    ref_midi: u8,
    confidence: f32,
    level_db: f32,
) -> IntervalData {
    let midi = midi_f.round().clamp(0.0, 127.0) as u8;
    let cents = ((midi_f - midi as f64) * 100.0).clamp(-50.0, 50.0) as f32;
    IntervalData {
        active: true,
        midi,
        semitone: midi as i32 - ref_midi as i32,
        cents,
        freq: midi_to_freq(midi_f) as f32,
        confidence: confidence.clamp(0.0, 1.0),
        level_db,
    }
}

/// 由频率构造最接近的音程数据（用于基频检测结果）。
pub fn from_freq(freq: f32, ref_midi: u8, confidence: f32, level_db: f32) -> IntervalData {
    if !freq.is_finite() || freq <= 0.0 {
        return IntervalData {
            active: false,
            level_db,
            ..Default::default()
        };
    }
    let midi_f = 69.0 + 12.0 * (freq as f64 / 440.0).log2();
    from_midi_f(midi_f, ref_midi, confidence, level_db)
}

/// 半音距离的中文音程名（正负表示高于 / 低于参考音，可跨八度）。
pub fn interval_name(semitone: i32) -> String {
    const BASE: [&str; 12] = [
        "纯一度", "小二度", "大二度", "小三度", "大三度", "纯四度",
        "三全音", "纯五度", "小六度", "大六度", "小七度", "大七度",
    ];
    let oct = semitone.div_euclid(12);
    let pc = semitone.rem_euclid(12) as usize;
    let name = if pc == 0 && oct != 0 {
        match oct {
            1 => "纯八度".to_string(),
            -1 => "低纯八度".to_string(),
            _ => format!("{}个八度", oct),
        }
    } else {
        BASE[pc].to_string()
    };
    if oct > 1 || oct < -1 {
        format!("{}{oct} 八度", if semitone >= 0 { "+" } else { "-" })
    } else if oct == 1 && pc != 0 {
        format!("{name}（+1 八度）")
    } else if oct == -1 && pc != 0 {
        format!("低{name}")
    } else {
        name
    }
}

const ANALYSIS_BUF: usize = 1024;
const YIN_N: usize = 512;

/// 「最接近音程」处理节点：采样流输入 → 音程数据输出。
pub struct NearestInterval {
    ref_midi: u8,
    min_freq: f64,
    max_freq: f64,
    threshold: f64,
    yin_threshold: f64,
    smooth: f64,
    fs: f64,
    channels: usize,
    decim: usize,
    ar: f64,
    ring: Vec<f32>,
    write: usize,
    decim_acc: usize,
    decim_sum: f64,
    since_analysis: usize,
    rms_sum: f64,
    rms_count: usize,
    smoothed_midi: Option<f64>,
    current: IntervalData,
}

impl NearestInterval {
    pub fn new(p: &Params, input_descs: &[Option<Descriptor>]) -> Result<Self, String> {
        let ind = desc_at(input_descs, 0)?;
        let fs = ind.sample_rate;
        if !fs.is_finite() || fs < 1000.0 {
            return Err("音程检测需要采样率不低于 1000 Hz 的采样流".into());
        }
        let decim = (fs / 12000.0).round().max(1.0) as usize;
        let ar = fs / decim as f64;
        Ok(Self {
            ref_midi: p.i("ref_midi", 69).clamp(24, 96) as u8,
            min_freq: p.f("min_freq", 80.0).clamp(40.0, 500.0),
            max_freq: p.f("max_freq", 1600.0).clamp(400.0, 6000.0),
            threshold: p.f("threshold", 0.008).clamp(0.0001, 0.5),
            yin_threshold: p.f("yin_threshold", 0.18).clamp(0.02, 0.8),
            smooth: p.f("smooth", 0.6).clamp(0.0, 0.95),
            fs,
            channels: ind.channels.max(1),
            decim,
            ar,
            ring: vec![0.0; ANALYSIS_BUF],
            write: 0,
            decim_acc: 0,
            decim_sum: 0.0,
            since_analysis: 0,
            rms_sum: 0.0,
            rms_count: 0,
            smoothed_midi: None,
            current: IntervalData::default(),
        })
    }

    fn push_downsampled(&mut self, v: f32) {
        self.ring[self.write] = v;
        self.write = (self.write + 1) % ANALYSIS_BUF;
    }

    /// 对当前环形缓冲做一次 YIN 基频估计，返回 (频率 Hz, 归一化置信度 0..1)。
    fn analyze(&self, rms: f64) -> Option<(f64, f32)> {
        if rms < self.threshold {
            return None;
        }
        let tau_min = (self.ar / self.max_freq).floor().max(1.0) as usize;
        let tau_max = (self.ar / self.min_freq).ceil().max((tau_min + 2) as f64) as usize;
        let tau_max = tau_max.min((YIN_N - 2).min(ANALYSIS_BUF - YIN_N - 2));
        if tau_max <= tau_min + 1 {
            return None;
        }
        let at = |i: usize| self.ring[(self.write + i) % ANALYSIS_BUF];
        // 多算一个 tau 供局部极小判定时的右邻点使用
        let mut cmnd = vec![0.0f64; tau_max + 2];
        let mut running = 0.0f64;
        for tau in 1..=tau_max + 1 {
            let mut d = 0.0f64;
            for j in 0..YIN_N {
                let diff = at(j) as f64 - at(j + tau) as f64;
                d += diff * diff;
            }
            running += d;
            cmnd[tau] = if running > 1e-12 { d * tau as f64 / running } else { 0.0 };
        }
        // 优先取第一个低于门限的局部极小值；否则取全局最小
        let mut best = None;
        for tau in tau_min..=tau_max {
            if cmnd[tau] < self.yin_threshold
                && cmnd[tau] <= cmnd[tau - 1]
                && cmnd[tau] < cmnd[tau + 1]
            {
                best = Some(tau);
                break;
            }
        }
        let tau = best.unwrap_or_else(|| {
            (tau_min..=tau_max)
                .min_by(|a, b| cmnd[*a].total_cmp(&cmnd[*b]))
                .unwrap_or(tau_min)
        });
        let c0 = cmnd[tau];
        if c0 > 0.6 {
            return None;
        }
        // 抛物线插值（分辨率优于 1 个降采样点）
        let left = cmnd[tau - 1];
        let right = cmnd[tau + 1];
        let denom = left - 2.0 * c0 + right;
        let delta = if denom.abs() > 1e-12 {
            (0.5 * (left - right) / denom).clamp(-0.5, 0.5)
        } else {
            0.0
        };
        let tau_frac = (tau as f64 + delta).max(1.0);
        let freq = self.ar / tau_frac;
        if !(self.min_freq..=self.max_freq).contains(&freq) {
            return None;
        }
        let conf = ((1.0 - c0).clamp(0.0, 1.0) * ((rms - self.threshold) / rms.max(1e-9)).sqrt().clamp(0.0, 1.0)) as f32;
        Some((freq, conf))
    }
}

impl Processor for NearestInterval {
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
        let hop = ((self.ar * 0.02).round() as usize).max(1);

        for f in 0..frames {
            let mono = if let Some(v) = in_re {
                let mut s = 0.0;
                for c in 0..ch {
                    s += v.get(f * ch + c).copied().unwrap_or(0.0) as f64;
                }
                s / ch as f64
            } else if let Some(v) = in_c {
                let mut s = 0.0;
                for c in 0..ch {
                    let z = v.get(f * ch + c).copied().unwrap_or(Complex32::new(0.0, 0.0));
                    s += (z.re as f64).hypot(z.im as f64);
                }
                s / ch as f64
            } else {
                0.0
            };
            self.decim_sum += mono;
            self.decim_acc += 1;
            self.rms_sum += mono * mono;
            self.rms_count += 1;
            if self.decim_acc >= self.decim {
                self.push_downsampled((self.decim_sum / self.decim_acc as f64) as f32);
                self.decim_acc = 0;
                self.decim_sum = 0.0;
                self.since_analysis += 1;
                if self.since_analysis >= hop {
                    self.since_analysis = 0;
                    let rms = (self.rms_sum / self.rms_count.max(1) as f64).sqrt();
                    self.rms_sum = 0.0;
                    self.rms_count = 0;
                    let level_db = if rms <= 1e-9 { -120.0 } else { (20.0 * rms.log10()) as f32 };
                    let detected = self.analyze(rms);
                    self.current = match detected {
                        Some((freq, conf)) => {
                            let midi_f = 69.0 + 12.0 * (freq / 440.0).log2();
                            let smooth = self.smooth;
                            let mf = match self.smoothed_midi {
                                Some(prev) if (prev - midi_f).abs() < 2.5 => smooth * prev + (1.0 - smooth) * midi_f,
                                _ => midi_f,
                            };
                            self.smoothed_midi = Some(mf);
                            from_midi_f(mf, self.ref_midi, conf, level_db)
                        }
                        None => {
                            self.smoothed_midi = None;
                            IntervalData {
                                active: false,
                                level_db,
                                ..Default::default()
                            }
                        }
                    };
                }
            }
        }
        Ok(vec![Signal {
            desc: Descriptor::interval(),
            data: Data::Interval(self.current),
        }])
    }

    fn readings(&self) -> HashMap<String, f64> {
        let mut m = HashMap::new();
        let c = self.current;
        m.insert("参考音".into(), self.ref_midi as f64);
        m.insert("置信度".into(), c.confidence as f64);
        if c.active {
            m.insert("最接近音高".into(), c.midi as f64);
            m.insert("半音距离".into(), c.semitone as f64);
            m.insert("音分偏差".into(), c.cents as f64);
            m.insert("估计基频".into(), c.freq as f64);
        }
        m
    }
}
