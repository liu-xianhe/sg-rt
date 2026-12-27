//! 脉冲发射器（Pulse Emitter）输入节点。
//!
//! 与独立版 `pulse_emitter` 共用同一套时序与波形语义：
//! - 一个脉冲 = 一个完整载波周期，`width_ms` 即周期时长，频率 = 1 / 波宽；
//! - 6 种波形统一相位：从 0 出发、前半周期为正、后半周期为负（直流/触发为矩形高电平）；
//! - 噪声使用确定性哈希 + 镜像索引 + 后半取负，每个脉冲逐样本完全一致；
//! - 半波模式（全波 / 正半波 / 负半波）同时作用于脉冲波与间隔波；
//! - 间隔内可输出 `interval_waves` 个与脉冲同形的波，其余时间静音；
//! - 脉冲起止可加线性淡入淡出 `ramp_ms`，避免硬切爆音；
//! - 总时长 = 数量 × 波宽 + (数量 − 1) × 间隔，上限 60 s。

use super::*;
use serde_json::{Map, Value};
use std::f64::consts::PI;

pub const MAX_TOTAL_S: f64 = 60.0;

/// 纯数据配置：预览、实时输出与 WAV 导出共用同一套采样函数（所见即所听）。
#[derive(Clone, Debug)]
pub struct EmitterConfig {
    pub wave: String,
    pub half_wave: String,
    pub width_ms: f64,
    pub interval_ms: f64,
    pub interval_waves: i64,
    pub count: i64,
    pub ramp_ms: f64,
    pub peak: f64,
    pub seed: u64,
    pub looped: bool,
}

impl EmitterConfig {
    pub fn from_params(p: &Params) -> Self {
        Self {
            wave: normalize_wave(&p.s("wave", "sine")),
            half_wave: normalize_half_wave(&p.s("half_wave", "full")),
            width_ms: p.f("width_ms", 10.0).clamp(0.1, 5000.0),
            interval_ms: p.f("interval_ms", 10.0).clamp(0.0, 60000.0),
            interval_waves: p.i("interval_waves", 0).clamp(0, 100),
            count: p.i("count", 5).clamp(1, 10000),
            ramp_ms: p.f("ramp_ms", 0.0).clamp(0.0, 50.0),
            peak: p.f("peak", 0.5).clamp(0.0, 1.0),
            seed: p.i("seed", 12345).max(0) as u64,
            looped: p.b("loop", true),
        }
    }

    /// 以采样点数表示序列布局；间隔自动容纳至少 `max(1, interval_waves)` 个周期，总时长不超过 60 s。
    pub fn layout(&self, fs: f64) -> EmitterLayout {
        let width_frames = (self.width_ms / 1000.0 * fs).round().max(1.0) as usize;
        let min_interval_frames = (self.interval_waves.max(1) as usize).saturating_mul(width_frames);
        let interval_frames = ((self.interval_ms / 1000.0 * fs).round().max(0.0) as usize)
            .max(min_interval_frames);
        let stride = width_frames.saturating_add(interval_frames);
        let max_total_frames = (MAX_TOTAL_S * fs).round().max(1.0) as usize;
        let pulses = ((max_total_frames / stride.max(1)) as i64)
            .min(self.count.max(1))
            .max(1) as usize;
        let total_frames = pulses.saturating_sub(1).saturating_mul(stride).saturating_add(width_frames);
        EmitterLayout { width_frames, interval_frames, stride, pulses, total_frames }
    }

    /// 取序列中第 `pos` 个采样点（单调值，单声道）。
    pub fn sample(&self, layout: &EmitterLayout, pos: usize, fs: f64) -> f32 {
        if layout.stride == 0 || layout.total_frames == 0 || pos >= layout.total_frames {
            return 0.0;
        }
        let k = pos / layout.stride;
        let local = pos % layout.stride;
        if k >= layout.pulses {
            return 0.0;
        }
        let w = layout.width_frames;
        if local < w {
            let ramp_frames = ((self.ramp_ms / 1000.0 * fs).round() as usize).min(w / 2);
            let gain = if ramp_frames == 0 {
                1.0
            } else {
                (local as f64 / ramp_frames as f64)
                    .min((w - local) as f64 / ramp_frames as f64)
                    .min(1.0)
            };
            (self.wave_value(local, w) * gain) as f32
        } else {
            let j = local - w;
            let wave_idx = j / w;
            if wave_idx >= self.interval_waves.max(0) as usize {
                return 0.0;
            }
            self.wave_value(j % w, w) as f32
        }
    }

    /// 单个载波周期内的采样值（已含半波模式与峰值归一，不含脉冲边沿淡入淡出）。
    fn wave_value(&self, i: usize, n: usize) -> f64 {
        let p = i as f64 / n.max(1) as f64;
        let mut v = match self.wave.as_str() {
            "triangle" => {
                if p < 0.25 {
                    4.0 * p
                } else if p < 0.75 {
                    2.0 - 4.0 * p
                } else {
                    4.0 * p - 4.0
                }
            }
            "saw" => {
                if p < 0.5 {
                    2.0 * p
                } else {
                    2.0 * p - 2.0
                }
            }
            "square" => {
                if p < 0.5 { 1.0 } else { -1.0 }
            }
            "noise" => {
                let mirror = n.saturating_sub(i);
                if i == 0 || mirror == i {
                    0.0
                } else {
                    let half = (n + 1) / 2;
                    if i < half {
                        hash_unit(self.seed, i as u64) * 2.0 - 1.0
                    } else {
                        -(hash_unit(self.seed, mirror as u64) * 2.0 - 1.0)
                    }
                }
            }
            "dc" => 1.0,
            _ => (2.0 * PI * p).sin(),
        };
        v = match self.half_wave.as_str() {
            "positive" if v < 0.0 => 0.0,
            "negative" if v > 0.0 => 0.0,
            _ => v,
        };
        v * self.peak
    }

    /// 一次性渲染完整序列（单声道），用于离线预览与测试。
    pub fn render_mono(&self, fs: f64) -> Vec<f32> {
        let layout = self.layout(fs);
        (0..layout.total_frames)
            .map(|i| self.sample(&layout, i, fs))
            .collect()
    }
}

/// 序列布局（采样点数）。
#[derive(Clone, Copy, Debug)]
pub struct EmitterLayout {
    pub width_frames: usize,
    pub interval_frames: usize,
    pub stride: usize,
    pub pulses: usize,
    pub total_frames: usize,
}

fn normalize_wave(s: &str) -> String {
    match s.to_ascii_lowercase().as_str() {
        "sin" | "sine" => "sine",
        "tri" | "triangle" => "triangle",
        "saw" | "sawtooth" => "saw",
        "sqr" | "square" => "square",
        "white" | "noise" => "noise",
        "const" | "dc" => "dc",
        _ => "sine",
    }
    .to_string()
}

fn normalize_half_wave(s: &str) -> String {
    match s.to_ascii_lowercase().as_str() {
        "positive" | "pos" | "正半波" => "positive",
        "negative" | "neg" | "负半波" => "negative",
        _ => "full",
    }
    .to_string()
}

/// SplitMix64 确定性哈希，返回 [0, 1)。
fn hash_unit(seed: u64, idx: u64) -> f64 {
    let mut x = seed.wrapping_add(idx.wrapping_mul(0x9e37_79b9_7f4a_7c15));
    x = (x ^ (x >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    x ^= x >> 31;
    x as f64 / u64::MAX as f64
}

/// 节点卡片中「总时长」与「数量」互相联动：改时序→更新时间，改时间→反推数量。
pub fn sync_ui_params(params: &mut Map<String, Value>, changed: &str) {
    let get_f = |k: &str, d: f64| -> f64 { params.get(k).and_then(|v| v.as_f64()).unwrap_or(d) };
    let get_i = |k: &str, d: i64| -> i64 { params.get(k).and_then(|v| v.as_i64()).unwrap_or(d) };
    let width_s = (get_f("width_ms", 10.0) / 1000.0).clamp(0.0001, 5.0);
    let interval_waves = get_i("interval_waves", 0).clamp(0, 100);
    let interval_s = (get_f("interval_ms", 10.0) / 1000.0)
        .max(0.0)
        .max(interval_waves.max(1) as f64 * width_s);
    let round3 = |v: f64| -> f64 { (v * 1000.0).round() / 1000.0 };
    if changed == "time_s" {
        let time_s = get_f("time_s", 0.09).clamp(0.001, MAX_TOTAL_S);
        let count = ((time_s + interval_s) / (width_s + interval_s)).round() as i64;
        let count = count.clamp(1, 10000);
        params.insert("count".into(), Value::from(count));
        let actual = ((count as f64) * width_s + ((count - 1) as f64) * interval_s).min(MAX_TOTAL_S);
        params.insert("time_s".into(), Value::from(round3(actual)));
    } else if matches!(changed, "width_ms" | "interval_ms" | "interval_waves" | "count") {
        let count = get_i("count", 5).clamp(1, 10000);
        let total = ((count as f64) * width_s + ((count - 1) as f64) * interval_s).min(MAX_TOTAL_S);
        params.insert("time_s".into(), Value::from(round3(total)));
    }
}

// ---------------------------------------------------------------------------
// 实时处理器
// ---------------------------------------------------------------------------

pub struct PulseEmitter {
    desc: Descriptor,
    cfg: EmitterConfig,
    layout: EmitterLayout,
    pos: u64,
}

impl PulseEmitter {
    pub fn new(p: &Params, outputs: &[Option<Descriptor>]) -> Result<Self, String> {
        let desc = out_desc_at(outputs, 0)?;
        let cfg = EmitterConfig::from_params(p);
        let layout = cfg.layout(desc.sample_rate);
        Ok(Self { desc, cfg, layout, pos: 0 })
    }
}

impl Processor for PulseEmitter {
    fn process(&mut self, _inputs: Vec<Option<Signal>>, ctx: &ProcessCtx) -> Result<Vec<Signal>, String> {
        let frames = ctx.frames_for(self.desc.sample_rate);
        let ch = self.desc.channels;
        let fs = self.desc.sample_rate;
        let mut out = Signal::silence(&self.desc, frames);
        let total = self.layout.total_frames as u64;
        let cfg = &self.cfg;
        let layout = &self.layout;
        match &mut out.data {
            Data::Real(v) => {
                for f in 0..frames {
                    let pos = self.pos + f as u64;
                    let s = if cfg.looped {
                        if total > 0 { cfg.sample(layout, (pos % total) as usize, fs) } else { 0.0 }
                    } else if pos < total {
                        cfg.sample(layout, pos as usize, fs)
                    } else {
                        0.0
                    };
                    for c in 0..ch {
                        v[f * ch + c] = s;
                    }
                }
            }
            Data::Complex(v) => {
                for f in 0..frames {
                    let pos = self.pos + f as u64;
                    let s = if cfg.looped {
                        if total > 0 { cfg.sample(layout, (pos % total) as usize, fs) } else { 0.0 }
                    } else if pos < total {
                        cfg.sample(layout, pos as usize, fs)
                    } else {
                        0.0
                    };
                    for c in 0..ch {
                        v[f * ch + c] = Complex32::new(s, 0.0);
                    }
                }
            }
            _ => {}
        }
        self.pos = self.pos.saturating_add(frames as u64);
        Ok(vec![out])
    }

    fn set_param(&mut self, key: &str, value: f64) {
        if key == "peak" {
            self.cfg.peak = value.clamp(0.0, 1.0);
        }
    }

}
