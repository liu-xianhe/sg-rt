//! 音轨编辑器（Track Editor）处理节点。
//!
//! 多轨时间轴 / 片段编排：每条轨道可独立选择声源（输入信号或内置正弦 / 三角 / 锯齿 / 方波 / 噪声）、
//! 基准音高、音量、声像、静音 / 独奏，并在时间格上放置若干音频片段 `TrackClip { start, dur, midi }`。
//! - 所有轨道按片段包络（淡入淡出）混合成一路输出，形成多轨乐曲；
//! - `wave = "input"` 的轨道按片段音高相对 `base_midi` 实时变调（Hann 双读头滑动窗重采样）；
//! - 内置波形轨按片段音高直接以 `midi_to_freq(midi)` 振荡；
//! - 未接输入时，「输入」轨自动回退为正弦，便于直接拖入节点试听示例编曲。

use super::*;
use crate::nodes::melody_editor::{midi_to_freq, note_label};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::f64::consts::PI;

const WIN: usize = 2048;
const DELAY: usize = 128;
const CAP: usize = WIN + DELAY + 64;
const MAX_TRACKS: usize = 12;
const MAX_CLIPS: usize = 480;

pub const WAVE_OPTIONS: [&str; 6] = ["input", "sine", "triangle", "saw", "square", "noise"];

pub fn wave_label(wave: &str) -> &'static str {
    match wave {
        "sine" => "正弦",
        "triangle" => "三角",
        "saw" => "锯齿",
        "square" => "方波",
        "noise" => "噪声",
        _ => "输入",
    }
}

/// 音轨上的一个片段：起始秒数、持续秒数、音高（MIDI）。
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct TrackClip {
    pub start: f64,
    pub dur: f64,
    pub midi: u8,
}

/// 一条音轨的设置与片段表。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TrackLane {
    #[serde(default = "default_lane_name")]
    pub name: String,
    #[serde(default = "default_lane_wave")]
    pub wave: String,
    #[serde(default = "default_base_midi")]
    pub base_midi: u8,
    #[serde(default = "default_gain")]
    pub gain: f64,
    #[serde(default)]
    pub pan: f64,
    #[serde(default)]
    pub mute: bool,
    #[serde(default)]
    pub solo: bool,
    #[serde(default)]
    pub clips: Vec<TrackClip>,
}

fn default_lane_name() -> String { "音轨".into() }
fn default_lane_wave() -> String { "input".into() }
fn default_base_midi() -> u8 { 69 }
fn default_gain() -> f64 { 0.6 }

impl TrackLane {
    pub fn new(index: usize, wave: &str) -> Self {
        Self {
            name: format!("音轨 {}", index + 1),
            wave: wave.to_string(),
            base_midi: 69,
            gain: 0.6,
            pan: 0.0,
            mute: false,
            solo: false,
            clips: Vec::new(),
        }
    }
}

pub fn parse_tracks(v: &Value) -> Vec<TrackLane> {
    let Ok(mut lanes) = serde_json::from_value::<Vec<TrackLane>>(v.clone()) else {
        return Vec::new();
    };
    lanes.truncate(MAX_TRACKS);
    for lane in &mut lanes {
        if !WAVE_OPTIONS.contains(&lane.wave.as_str()) {
            lane.wave = "input".into();
        }
        lane.base_midi = lane.base_midi.clamp(24, 96);
        lane.gain = lane.gain.clamp(0.0, 1.5);
        lane.pan = lane.pan.clamp(-1.0, 1.0);
        lane.clips.retain(|c| {
            c.start >= 0.0 && c.dur > 0.0 && (24..=108).contains(&c.midi) && c.start < 60.0
        });
        lane.clips.truncate(MAX_CLIPS);
        lane.clips.sort_by(|a, b| a.start.total_cmp(&b.start));
    }
    lanes
}

pub fn tracks_to_value(lanes: &[TrackLane]) -> Value {
    serde_json::to_value(lanes).unwrap_or_else(|_| Value::Array(Vec::new()))
}

/// 默认三轨示例：主旋律（输入变调）+ 三角波和声 + 正弦低音。
pub fn default_tracks() -> Vec<TrackLane> {
    let mut lead = TrackLane::new(0, "input");
    lead.name = "主旋律".into();
    lead.gain = 0.55;
    lead.pan = -0.15;
    lead.clips = [69, 72, 76, 72, 74, 72, 71, 69]
        .iter()
        .enumerate()
        .map(|(i, &midi)| TrackClip { start: i as f64 * 0.5, dur: 0.5, midi })
        .collect();

    let mut harmony = TrackLane::new(1, "triangle");
    harmony.name = "和声".into();
    harmony.gain = 0.26;
    harmony.pan = 0.25;
    harmony.clips = [60, 64, 65, 60]
        .iter()
        .enumerate()
        .map(|(i, &midi)| TrackClip { start: i as f64, dur: 1.0, midi })
        .collect();

    let mut bass = TrackLane::new(2, "sine");
    bass.name = "低音".into();
    bass.gain = 0.42;
    bass.pan = 0.0;
    bass.clips = vec![
        TrackClip { start: 0.0, dur: 2.0, midi: 45 },
        TrackClip { start: 2.0, dur: 2.0, midi: 43 },
    ];

    vec![lead, harmony, bass]
}

fn hash_unit(seed: u64, idx: u64) -> f64 {
    let mut x = seed.wrapping_add(idx.wrapping_mul(0x9E37_79B9_7F4A_7C15));
    x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    x ^= x >> 31;
    (x as f64) / (u64::MAX as f64)
}

/// 与脉冲发射器 / 振荡器一致的奇对称波形（p ∈ [0, 1)）。
fn osc(wave: &str, p: f64, seed: u64, tick: u64) -> f64 {
    match wave {
        "triangle" => {
            if p < 0.25 { 4.0 * p }
            else if p < 0.75 { 2.0 - 4.0 * p }
            else { 4.0 * p - 4.0 }
        }
        "saw" => if p < 0.5 { 2.0 * p } else { 2.0 * p - 2.0 },
        "square" => if p < 0.5 { 1.0 } else { -1.0 },
        "noise" => hash_unit(seed, tick) * 2.0 - 1.0,
        _ => (2.0 * PI * p).sin(),
    }
}

/// 片段淡入淡出包络。
fn clip_env(t: f64, clip: &TrackClip, fade_s: f64) -> f64 {
    if fade_s <= 0.0 {
        return 1.0;
    }
    let a = ((t - clip.start) / fade_s).clamp(0.0, 1.0);
    let b = ((clip.start + clip.dur - t) / fade_s).clamp(0.0, 1.0);
    a.min(b)
}

#[derive(Clone)]
struct TrackState {
    phase: f64,
    ratio: f64,
    env: f64,
    osc_phase: f64,
}

impl Default for TrackState {
    fn default() -> Self {
        Self { phase: 0.0, ratio: 1.0, env: 0.0, osc_phase: 0.0 }
    }
}

pub struct TrackEditor {
    desc: Descriptor,
    tracks: Vec<TrackLane>,
    length_s: f64,
    looped: bool,
    fade_ms: f64,
    gain: f64,
    channels: usize,
    fs: f64,
    buf_re: Vec<f32>,
    buf_im: Vec<f32>,
    write_pos: u64,
    states: Vec<TrackState>,
    time_pos: f64,
    tick: u64,
}

impl TrackEditor {
    pub fn new(
        node: &Node,
        p: &Params,
        output_descs: &[Option<Descriptor>],
    ) -> Result<Self, String> {
        let desc = out_desc_at(output_descs, 0)?;
        let channels = desc.channels;
        let fs = desc.sample_rate;
        let tracks = parse_tracks(node.params.get("tracks").unwrap_or(&Value::Null));
        let states = vec![TrackState::default(); tracks.len()];
        Ok(Self {
            desc,
            tracks,
            length_s: p.f("length_s", 4.0).clamp(0.25, 60.0),
            looped: p.b("loop", true),
            fade_ms: p.f("fade_ms", 8.0).clamp(0.0, 100.0),
            gain: p.f("gain", 0.7).clamp(0.0, 2.0),
            channels,
            fs,
            buf_re: vec![0.0; CAP * channels],
            buf_im: vec![0.0; CAP * channels],
            write_pos: 0,
            states,
            time_pos: 0.0,
            tick: 0,
        })
    }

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

impl Processor for TrackEditor {
    fn process(&mut self, inputs: Vec<Option<Signal>>, ctx: &ProcessCtx) -> Result<Vec<Signal>, String> {
        let frames = ctx.frames_for(self.fs);
        let ch = self.channels;
        let sig = inputs.first().and_then(|s| s.as_ref());
        let has_input = sig.is_some();
        let in_re = sig.and_then(|s| match &s.data {
            Data::Real(v) => Some(v.as_slice()),
            _ => None,
        });
        let in_c = sig.and_then(|s| match &s.data {
            Data::Complex(v) => Some(v.as_slice()),
            _ => None,
        });
        let fade_s = self.fade_ms / 1000.0;
        let alpha = (self.fs / (fade_s * self.fs).round().max(1.0) as f64).min(1.0);
        let any_solo = self.tracks.iter().any(|t| t.solo);
        let mut out = Signal::silence(&self.desc, frames);

        for f in 0..frames {
            let t = self.time_pos;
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

            let mut acc = vec![0.0f64; ch];
            for (ti, lane) in self.tracks.iter().enumerate() {
                let mut st = self.states[ti].clone();
                let enabled = !lane.mute && (!any_solo || lane.solo);
                let clip = enabled.then(|| lane.clips.iter().find(|c| c.start <= t && t < c.start + c.dur)).flatten();
                let target_ratio = clip
                    .map(|c| 2.0f64.powf((c.midi as f64 - lane.base_midi as f64) / 12.0))
                    .unwrap_or(1.0);
                let target_hz = clip.map(|c| midi_to_freq(c.midi as f64)).unwrap_or(440.0);
                let target_env = clip
                    .map(|c| clip_env(t, c, fade_s) * lane.gain)
                    .unwrap_or(0.0);
                st.ratio += (target_ratio - st.ratio) * alpha;
                st.env += (target_env - st.env) * alpha;
                st.osc_phase = (st.osc_phase + target_hz / self.fs).rem_euclid(1.0);

                let use_input = lane.wave == "input";
                let wave = if use_input && !has_input { "sine" } else { lane.wave.as_str() };
                let shifted = use_input && has_input && st.env > 1e-4 && (st.ratio - 1.0).abs() > 1e-4;
                let w1 = 0.5 - 0.5 * (2.0 * PI * st.phase / WIN as f64).cos();
                let w2 = 1.0 - w1;
                let d1 = DELAY as f64 + st.phase;
                let d2 = DELAY as f64 + (st.phase + WIN as f64 * 0.5).rem_euclid(WIN as f64);
                let pan_angle = (lane.pan + 1.0) * 0.25 * PI;
                let pan_l = pan_angle.cos();
                let pan_r = pan_angle.sin();

                for c in 0..ch {
                    let v = if use_input && has_input {
                        let ire = in_re
                            .map(|x| x.get(f * ch + c).copied().unwrap_or(0.0) as f64)
                            .or_else(|| in_c.map(|x| {
                                x.get(f * ch + c).copied().unwrap_or(Complex32::new(0.0, 0.0)).re as f64
                            }))
                            .unwrap_or(0.0);
                        if shifted {
                            let (r1, _) = self.read_head(d1, c);
                            let (r2, _) = self.read_head(d2, c);
                            (w1 * r1 + w2 * r2) * st.env
                        } else {
                            ire * st.env
                        }
                    } else {
                        let osc_v = osc(wave, st.osc_phase, 12345 + ti as u64 * 977, self.tick * 31 + ti as u64 * 17 + c as u64);
                        let v = osc_v * st.env;
                        if ch >= 2 {
                            let p = if c % 2 == 0 { pan_l } else { pan_r };
                            v * p * 1.41421356
                        } else {
                            v
                        }
                    };
                    acc[c] += v;
                }
                st.phase = (st.phase + (1.0 - st.ratio)).rem_euclid(WIN as f64);
                self.states[ti] = st;
            }

            match &mut out.data {
                Data::Real(v) => {
                    for c in 0..ch {
                        v[f * ch + c] = (acc[c] * self.gain) as f32;
                    }
                }
                Data::Complex(v) => {
                    for c in 0..ch {
                        v[f * ch + c] = Complex32::new((acc[c] * self.gain) as f32, 0.0);
                    }
                }
                _ => {}
            }

            self.write_pos += 1;
            self.tick += 1;
            self.time_pos += 1.0 / self.fs;
            if self.time_pos >= self.length_s {
                if self.looped {
                    self.time_pos %= self.length_s;
                } else {
                    self.time_pos = self.length_s;
                }
            }
        }
        Ok(vec![out])
    }

    fn set_param(&mut self, key: &str, value: f64) {
        if key == "gain" {
            self.gain = value.clamp(0.0, 2.0);
        }
    }

    fn readings(&self) -> std::collections::HashMap<String, f64> {
        let mut m = std::collections::HashMap::new();
        m.insert("序列位置".into(), self.time_pos);
        let active = self
            .tracks
            .iter()
            .enumerate()
            .filter(|(_, t)| !t.mute && (!self.tracks.iter().any(|x| x.solo) || t.solo)
                && t.clips.iter().any(|c| c.start <= self.time_pos && self.time_pos < c.start + c.dur))
            .count();
        m.insert("发声轨数".into(), active as f64);
        for (i, t) in self.tracks.iter().enumerate() {
            if let Some(c) = t.clips.iter().find(|c| c.start <= self.time_pos && self.time_pos < c.start + c.dur) {
                m.insert("当前音高".into(), midi_to_freq(c.midi as f64));
                m.insert("活跃音轨".into(), (i + 1) as f64);
                break;
            }
        }
        m
    }
}

/// 音轨编辑器窗口中的辅助标签。
pub fn clip_label(midi: u8) -> String {
    note_label(midi)
}
