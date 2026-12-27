//! 输入类节点：波形发生器、扫频与脉冲、噪声、文件输入。

use super::dsp::{db_to_lin, Rng};
use super::*;
use std::f64::consts::PI;
use std::fs::File;
use std::io::{BufReader, Read};

pub fn create(
    node: &Node,
    p: &Params,
    outputs: &[Option<Descriptor>],
) -> Result<Box<dyn Processor>, String> {
    match node.ty.as_str() {
        "wave_gen" => Ok(Box::new(WaveGen::new(p, outputs)?)),
        "hum_gen" => Ok(Box::new(HumGen::new(p, outputs)?)),
        "sweep_pulse" => Ok(Box::new(SweepPulse::new(p, outputs)?)),
        "noise" => Ok(Box::new(NoiseSource::new(p, outputs)?)),
        "file_input" => Ok(Box::new(FileInput::new(p, outputs)?)),
        other => Err(format!("未知输入节点：{other}")),
    }
}

fn wave_value(waveform: &str, phase: f64, duty: f64) -> f64 {
    let p = phase - phase.floor();
    match waveform {
        "sine" => (2.0 * PI * p).sin(),
        "square" => {
            if p < duty { 1.0 } else { -1.0 }
        }
        "triangle" => 4.0 * (p - 0.5).abs() - 1.0,
        "saw" => 2.0 * p - 1.0,
        "pulse" => {
            if p < duty { 1.0 } else { 0.0 }
        }
        "dc" => 1.0,
        _ => (2.0 * PI * p).sin(),
    }
}

// ---------------------------------------------------------------------------

struct WaveGen {
    waveform: String,
    freq: f64,
    amp: f64,
    offset: f64,
    phase0: f64,
    duty: f64,
    fs: f64,
    channels: usize,
    desc: Descriptor,
    index: u64,
}

impl WaveGen {
    fn new(p: &Params, outputs: &[Option<Descriptor>]) -> Result<Self, String> {
        let desc = out_desc_at(outputs, 0)?;
        Ok(Self {
            waveform: p.s("waveform", "sine"),
            freq: p.f("freq", 440.0),
            amp: p.f("amp", 0.5),
            offset: p.f("offset", 0.0),
            phase0: p.f("phase", 0.0) / 360.0,
            duty: p.f("duty", 0.5).clamp(0.001, 0.999),
            fs: desc.sample_rate,
            channels: desc.channels,
            desc,
            index: 0,
        })
    }
}

impl Processor for WaveGen {
    fn process(&mut self, _inputs: Vec<Option<Signal>>, ctx: &ProcessCtx) -> Result<Vec<Signal>, String> {
        let frames = ctx.frames_for(self.desc.sample_rate);
        let n = frames * self.channels;
        let mut out = Signal::silence(&self.desc, frames);
        match &mut out.data {
            Data::Real(v) => {
                for f in 0..frames {
                    let ph = self.phase0 + (self.index + f as u64) as f64 * self.freq / self.fs;
                    let s = (self.amp * wave_value(&self.waveform, ph, self.duty) + self.offset) as f32;
                    for c in 0..self.channels {
                        v[f * self.channels + c] = s;
                    }
                }
            }
            Data::Complex(v) => {
                for f in 0..frames {
                    let ph = self.phase0 + (self.index + f as u64) as f64 * self.freq / self.fs;
                    let re = (self.amp * wave_value(&self.waveform, ph, self.duty) + self.offset) as f32;
                    let im = (self.amp * wave_value(&self.waveform, ph + 0.25, self.duty)) as f32;
                    for c in 0..self.channels {
                        v[f * self.channels + c] = Complex32::new(re, im);
                    }
                }
            }
            _ => {}
        }
        self.index += frames as u64;
        let _ = n;
        Ok(vec![out])
    }

    fn set_param(&mut self, key: &str, value: f64) {
        match key {
            "freq" => self.freq = value,
            "amp" => self.amp = value,
            _ => {}
        }
    }
}

// ---------------------------------------------------------------------------

struct SweepPulse {
    kind: String,
    f0: f64,
    f1: f64,
    sweep_ms: f64,
    period_ms: f64,
    width_ms: f64,
    amp: f64,
    fs: f64,
    channels: usize,
    desc: Descriptor,
    index: u64,
}

impl SweepPulse {
    fn new(p: &Params, outputs: &[Option<Descriptor>]) -> Result<Self, String> {
        let desc = out_desc_at(outputs, 0)?;
        Ok(Self {
            kind: p.s("kind", "linear"),
            f0: p.f("f0", 100.0),
            f1: p.f("f1", 10000.0),
            sweep_ms: p.f("sweep_ms", 200.0).max(1.0),
            period_ms: p.f("period_ms", 10.0).max(0.05),
            width_ms: p.f("width_ms", 0.5).max(0.01),
            amp: p.f("amp", 0.8),
            fs: desc.sample_rate,
            channels: desc.channels,
            desc,
            index: 0,
        })
    }

    fn sample_at(&self, i: u64) -> f32 {
        let fs = self.fs;
        let t = i as f64 / fs;
        let v = match self.kind.as_str() {
            "linear" => {
                let dur = self.sweep_ms / 1000.0;
                let local = t % dur;
                let phase = 2.0 * PI * (self.f0 * local + 0.5 * (self.f1 - self.f0) * local * local / dur);
                phase.sin()
            }
            "log" => {
                let dur = self.sweep_ms / 1000.0;
                let local = t % dur;
                if self.f0 > 1e-6 && self.f1 > 1e-6 && (self.f0 - self.f1).abs() > 1e-9 {
                    let k = (self.f1 / self.f0).ln();
                    let phase = 2.0 * PI * self.f0 * dur / k * ((local / dur * k).exp() - 1.0);
                    phase.sin()
                } else {
                    (2.0 * PI * self.f0 * local).sin()
                }
            }
            "impulse" => {
                if i == 0 { 1.0 } else { 0.0 }
            }
            "pulse_train" => {
                let period = (self.period_ms / 1000.0 * fs).max(1.0);
                let width = (self.width_ms / 1000.0 * fs).max(1.0);
                let local = (i as f64) % period;
                if local < width { 1.0 } else { 0.0 }
            }
            _ => 0.0,
        };
        (self.amp * v) as f32
    }
}

impl Processor for SweepPulse {
    fn process(&mut self, _inputs: Vec<Option<Signal>>, ctx: &ProcessCtx) -> Result<Vec<Signal>, String> {
        let frames = ctx.frames_for(self.desc.sample_rate);
        let mut out = Signal::silence(&self.desc, frames);
        if let Data::Real(v) = &mut out.data {
            for f in 0..frames {
                let s = self.sample_at(self.index + f as u64);
                for c in 0..self.channels {
                    v[f * self.channels + c] = s;
                }
            }
        }
        self.index += frames as u64;
        Ok(vec![out])
    }

    fn set_param(&mut self, key: &str, value: f64) {
        match key {
            "f0" => self.f0 = value,
            "f1" => self.f1 = value,
            _ => {}
        }
    }
}

// ---------------------------------------------------------------------------

struct PinkBrown {
    b0: f64,
    b1: f64,
    b2: f64,
    brown: f64,
}

impl PinkBrown {
    fn new() -> Self {
        Self { b0: 0.0, b1: 0.0, b2: 0.0, brown: 0.0 }
    }
    fn apply(&mut self, color: &str, w: f64) -> f64 {
        match color {
            "pink" => {
                self.b0 = 0.99765 * self.b0 + w * 0.0990460;
                self.b1 = 0.96300 * self.b1 + w * 0.2965164;
                self.b2 = 0.57000 * self.b2 + w * 1.0526913;
                (self.b0 + self.b1 + self.b2 + w * 0.1848) * 0.25
            }
            "brown" => {
                self.brown = (self.brown + 0.02 * w) / 1.02;
                self.brown * 3.2
            }
            _ => w,
        }
    }
}

struct NoiseSource {
    dist: String,
    color: String,
    level: f64,
    channels: usize,
    desc: Descriptor,
    gens: Vec<(Rng, PinkBrown)>,
    gens_q: Vec<(Rng, PinkBrown)>,
}

impl NoiseSource {
    fn new(p: &Params, outputs: &[Option<Descriptor>]) -> Result<Self, String> {
        let desc = out_desc_at(outputs, 0)?;
        let seed = p.i("seed", 42).max(0) as u64;
        let ch = desc.channels;
        let mut gens = Vec::with_capacity(ch);
        let mut gens_q = Vec::with_capacity(ch);
        for c in 0..ch {
            gens.push((Rng::new(seed.wrapping_mul(2654435761).wrapping_add(c as u64 * 2 + 1)), PinkBrown::new()));
            gens_q.push((Rng::new(seed.wrapping_mul(40503).wrapping_add(c as u64 * 2 + 2 + 99991)), PinkBrown::new()));
        }
        Ok(Self {
            dist: p.s("dist", "uniform"),
            color: p.s("color", "white"),
            level: p.f("level", 0.25),
            channels: ch,
            desc,
            gens,
            gens_q,
        })
    }

    fn draw(dist: &str, rng: &mut Rng) -> f64 {
        match dist {
            "gaussian" => rng.gauss() * 0.5,
            _ => rng.uniform(),
        }
    }
}

impl Processor for NoiseSource {
    fn process(&mut self, _inputs: Vec<Option<Signal>>, ctx: &ProcessCtx) -> Result<Vec<Signal>, String> {
        let frames = ctx.frames_for(self.desc.sample_rate);
        let mut out = Signal::silence(&self.desc, frames);
        let dist = self.dist.clone();
        let color = self.color.clone();
        let level = self.level;
        match &mut out.data {
            Data::Real(v) => {
                for f in 0..frames {
                    for c in 0..self.channels {
                        let (rng, pb) = &mut self.gens[c];
                        let w = Self::draw(&dist, rng);
                        let y = pb.apply(&color, w);
                        v[f * self.channels + c] = (y * level) as f32;
                    }
                }
            }
            Data::Complex(v) => {
                for f in 0..frames {
                    for c in 0..self.channels {
                        let (rng, pb) = &mut self.gens[c];
                        let wi = Self::draw(&dist, rng);
                        let re = pb.apply(&color, wi);
                        let (rngq, pbq) = &mut self.gens_q[c];
                        let wq = Self::draw(&dist, rngq);
                        let im = pbq.apply(&color, wq);
                        v[f * self.channels + c] = Complex32::new((re * level) as f32, (im * level) as f32);
                    }
                }
            }
            _ => {}
        }
        let _ = db_to_lin(0.0);
        Ok(vec![out])
    }

    fn set_param(&mut self, key: &str, value: f64) {
        if key == "level" {
            self.level = value;
        }
    }
}

// ---------------------------------------------------------------------------

struct FileInput {
    desc: Descriptor,
    looped: bool,
    real: Vec<f32>,
    complex: Vec<Complex32>,
    total_frames: usize,
    pos: usize,
}

impl FileInput {
    fn new(p: &Params, outputs: &[Option<Descriptor>]) -> Result<Self, String> {
        let desc = out_desc_at(outputs, 0)?;
        let path = p.s("path", "");
        let fmt = p.s("format", "wav");
        let ch = desc.channels;
        let looped = p.b("loop", false);
        let mut real: Vec<f32> = Vec::new();
        let mut complex: Vec<Complex32> = Vec::new();
        let total_frames: usize;

        match fmt.as_str() {
            "wav" => {
                let mut reader = hound::WavReader::open(&path).map_err(|e| format!("无法打开 WAV 文件 {path}：{e}"))?;
                let spec = reader.spec();
                let fch = spec.channels as usize;
                let bits = spec.bits_per_sample;
                match spec.sample_format {
                    hound::SampleFormat::Float => {
                        for s in reader.samples::<f32>() {
                            real.push(s.map_err(|e| format!("读取 WAV 失败：{e}"))?);
                        }
                    }
                    hound::SampleFormat::Int => {
                        let max = (1u64 << (bits.saturating_sub(1)).min(62)) as f32;
                        for s in reader.samples::<i32>() {
                            real.push(s.map_err(|e| format!("读取 WAV 失败：{e}"))? as f32 / max);
                        }
                    }
                }
                let frames = if fch > 0 { real.len() / fch } else { 0 };
                total_frames = frames;
                // WAV 通道数与描述符（来自文件头）一致
                if ch != fch && fch > 0 {
                    // 按文件实际通道重排为描述符通道
                    let mut adapted = vec![0.0f32; frames * ch];
                    for f in 0..frames {
                        for c in 0..ch {
                            adapted[f * ch + c] = real[f * fch + (c % fch)];
                        }
                    }
                    real = adapted;
                }
            }
            "mp3" => {
                let audio = super::mp3::decode_mp3(&path)?;
                let fch = audio.info.channels.max(1);
                let frames = audio.samples.len() / fch;
                if ch != fch {
                    // 声道数与描述符不一致时按循环映射重排
                    let mut adapted = vec![0.0f32; frames * ch];
                    for f in 0..frames {
                        for c in 0..ch {
                            adapted[f * ch + c] = audio.samples[f * fch + (c % fch)];
                        }
                    }
                    real = adapted;
                } else {
                    real = audio.samples;
                }
                total_frames = frames;
            }
            "csv" => {
                let file = File::open(&path).map_err(|e| format!("无法打开 CSV 文件 {path}：{e}"))?;
                let text = std::io::read_to_string(file).map_err(|e| format!("读取 CSV 失败：{e}"))?;
                for line in text.lines() {
                    let line = line.trim();
                    if line.is_empty() {
                        continue;
                    }
                    let vals: Option<Vec<f32>> = line
                        .split(',')
                        .map(|t| t.trim().parse::<f32>().ok())
                        .collect();
                    let Some(vals) = vals else {
                        continue; // 跳过表头 / 非数值行
                    };
                    if vals.is_empty() {
                        continue;
                    }
                    for c in 0..ch {
                        real.push(*vals.get(c).unwrap_or(&vals[0]));
                    }
                }
                total_frames = real.len() / ch.max(1);
            }
            "raw_f32" => {
                let mut buf = Vec::new();
                File::open(&path)
                    .and_then(|f| BufReader::new(f).read_to_end(&mut buf))
                    .map_err(|e| format!("无法读取 RAW 文件 {path}：{e}"))?;
                real = buf
                    .chunks_exact(4)
                    .map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]]))
                    .collect();
                total_frames = real.len() / ch.max(1);
            }
            "raw_iq" => {
                let mut buf = Vec::new();
                File::open(&path)
                    .and_then(|f| BufReader::new(f).read_to_end(&mut buf))
                    .map_err(|e| format!("无法读取 IQ 文件 {path}：{e}"))?;
                for c in buf.chunks_exact(8) {
                    let re = f32::from_le_bytes([c[0], c[1], c[2], c[3]]);
                    let im = f32::from_le_bytes([c[4], c[5], c[6], c[7]]);
                    complex.push(Complex32::new(re, im));
                }
                let good = complex.len() / ch.max(1) * ch.max(1);
                complex.truncate(good);
                total_frames = complex.len() / ch.max(1);
            }
            other => return Err(format!("不支持的文件格式：{other}")),
        }

        Ok(Self {
            desc,
            looped,
            real,
            complex,
            total_frames,
            pos: 0,
        })
    }
}

impl Processor for FileInput {
    fn process(&mut self, _inputs: Vec<Option<Signal>>, ctx: &ProcessCtx) -> Result<Vec<Signal>, String> {
        let frames = ctx.frames_for(self.desc.sample_rate);
        let ch = self.desc.channels;
        let mut out = Signal::silence(&self.desc, frames);
        if self.total_frames == 0 {
            return Ok(vec![out]);
        }
        let is_complex = self.desc.format == Format::Complex;
        let mut pos = self.pos;
        for f in 0..frames {
            if pos >= self.total_frames {
                if self.looped {
                    pos %= self.total_frames;
                } else {
                    break; // 剩余保持静音
                }
            }
            match &mut out.data {
                Data::Real(v) => {
                    for c in 0..ch {
                        v[f * ch + c] = *self.real.get(pos * ch + c).unwrap_or(&0.0);
                    }
                }
                Data::Complex(v) => {
                    for c in 0..ch {
                        v[f * ch + c] = *self.complex.get(pos * ch + c).unwrap_or(&Complex32::new(0.0, 0.0));
                    }
                }
                _ => {}
            }
            pos += 1;
        }
        self.pos = if self.looped && self.total_frames > 0 { pos % self.total_frames } else { pos };
        let _ = is_complex;
        Ok(vec![out])
    }
}

// ---------------------------------------------------------------------------
// 工频哼声（基频 + 2/3/4 次谐波，左右声道相位差）
// ---------------------------------------------------------------------------

struct HumGen {
    desc: Descriptor,
    freq: f64,
    level: f64,
    /// 基频与 2 / 3 / 4 次谐波的相对幅度（h[0] 固定为 1）
    h: [f64; 4],
    /// 左声道初相（周期数 0..1）
    phase_l: f64,
    /// 相邻声道相位差（周期数），右声道相对左声道略有偏移
    phase_delta: f64,
    channels: usize,
    fs: f64,
    index: u64,
}

impl HumGen {
    fn new(p: &Params, outputs: &[Option<Descriptor>]) -> Result<Self, String> {
        let desc = out_desc_at(outputs, 0)?;
        let channels = desc.channels;
        let fs = desc.sample_rate;
        Ok(Self {
            desc,
            freq: p.f("freq", 58.0),
            level: p.f("level", 0.05),
            h: [1.0, p.f("h2", 0.5), p.f("h3", 0.3), p.f("h4", 0.2)],
            phase_l: p.f("phase_deg", 0.0) / 360.0,
            phase_delta: p.f("lr_phase_deg", 12.0) / 360.0,
            channels,
            fs,
            index: 0,
        })
    }
}

impl Processor for HumGen {
    fn process(&mut self, _inputs: Vec<Option<Signal>>, ctx: &ProcessCtx) -> Result<Vec<Signal>, String> {
        let frames = ctx.frames_for(self.desc.sample_rate);
        let mut out = Signal::silence(&self.desc, frames);
        let ch = self.channels;
        let fs = self.fs;
        let freq = self.freq;
        let level = self.level;
        let h = self.h;
        let phase_l = self.phase_l;
        let phase_delta = self.phase_delta;
        let index = self.index;
        match &mut out.data {
            Data::Real(v) => {
                for f in 0..frames {
                    let base = phase_l + (index + f as u64) as f64 * freq / fs;
                    for c in 0..ch {
                        let ph = base + phase_delta * c as f64;
                        let mut y = 0.0f64;
                        for (k, a) in h.iter().enumerate() {
                            y += a * (2.0 * PI * (k as f64 + 1.0) * ph).sin();
                        }
                        v[f * ch + c] = (level * y) as f32;
                    }
                }
            }
            Data::Complex(v) => {
                for f in 0..frames {
                    let base = phase_l + (index + f as u64) as f64 * freq / fs;
                    for c in 0..ch {
                        let ph = base + phase_delta * c as f64;
                        let (mut re, mut im) = (0.0f64, 0.0f64);
                        for (k, a) in h.iter().enumerate() {
                            let w = 2.0 * PI * (k as f64 + 1.0) * ph;
                            re += a * w.sin();
                            im += a * (w + PI / 2.0).sin();
                        }
                        v[f * ch + c] = Complex32::new((level * re) as f32, (level * im) as f32);
                    }
                }
            }
            _ => {}
        }
        self.index += frames as u64;
        Ok(vec![out])
    }

    fn set_param(&mut self, key: &str, value: f64) {
        match key {
            "freq" => self.freq = value,
            "level" => self.level = value,
            _ => {}
        }
    }
}
