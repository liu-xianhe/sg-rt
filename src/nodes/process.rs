//! 处理类节点：增益、混音、路由、滤波、速率转换、延迟、非线性、动态、调制效果与 LFO / 包络。

use super::dsp::*;
use super::*;
use std::f64::consts::PI;

pub fn create(
    node: &Node,
    p: &Params,
    inputs: &[Option<Descriptor>],
    outputs: &[Option<Descriptor>],
) -> Result<Box<dyn Processor>, String> {
    match node.ty.as_str() {
        "gain_bias" => Ok(Box::new(GainBias::new(p, inputs, outputs)?)),
        "peak_norm" => Ok(Box::new(PeakNorm::new(p, inputs, outputs)?)),
        "mixer" => Ok(Box::new(Mixer::new(p, inputs, outputs)?)),
        "routing" => Ok(Box::new(Routing::new(p, inputs, outputs)?)),
        "iir" => Ok(Box::new(Iir::new(p, inputs, outputs)?)),
        "fir" => Ok(Box::new(Fir::new(p, inputs, outputs)?)),
        "delay" => Ok(Box::new(Delay::new(p, inputs, outputs)?)),
        "nonlinear" => Ok(Box::new(Nonlinear::new(p, inputs, outputs)?)),
        "lfo" => Ok(Box::new(Lfo::new(p, outputs)?)),
        "envelope" => Ok(Box::new(Envelope::new(p, inputs, outputs)?)),
        "compressor" => Ok(Box::new(Compressor::new(p, inputs, outputs)?)),
        "limiter" => Ok(Box::new(Limiter::new(p, inputs, outputs)?)),
        "gate" => Ok(Box::new(Gate::new(p, inputs, outputs)?)),
        "reverb" => Ok(Box::new(Reverb::new(p, inputs, outputs)?)),
        "saturation" => Ok(Box::new(Saturation::new(p, inputs, outputs)?)),
        "modulation" => Ok(Box::new(Chorus::new(p, inputs, outputs)?)),
        "graphic_eq" => Ok(Box::new(GraphicEq::new(p, inputs, outputs)?)),
        "octave_shift" => Ok(Box::new(super::octave::OctaveShift::new(p, outputs)?)),
        "rate_convert" => Ok(Box::new(RateConvert::new(p, inputs, outputs)?)),
        other => Err(format!("未知处理节点：{other}")),
    }
}

// ---------------------------------------------------------------------------
// 增益与偏置
// ---------------------------------------------------------------------------

struct GainBias {
    desc: Descriptor,
    gain: f64,
    bias: f64,
    invert: bool,
    clamp: bool,
}

impl GainBias {
    fn new(p: &Params, inputs: &[Option<Descriptor>], outputs: &[Option<Descriptor>]) -> Result<Self, String> {
        let _in = desc_at(inputs, 0)?;
        let desc = out_desc_at(outputs, 0)?;
        Ok(Self {
            desc,
            gain: db_to_lin(p.f("gain_db", -6.0)),
            bias: p.f("bias", 0.0),
            invert: p.b("invert", false),
            clamp: p.b("clamp", false),
        })
    }
}

impl Processor for GainBias {
    fn process(&mut self, inputs: Vec<Option<Signal>>, ctx: &ProcessCtx) -> Result<Vec<Signal>, String> {
        let frames = ctx.frames_for(self.desc.sample_rate);
        let mut out = Signal::silence(&self.desc, frames);
        let sign = if self.invert { -1.0 } else { 1.0 };
        let g = self.gain * sign;
        let bias = self.bias;
        let clamp = self.clamp;
        let apply_real = |x: f32| -> f32 {
            let mut y = x as f64 * g + bias;
            if clamp {
                y = y.clamp(-1.0, 1.0);
            }
            y as f32
        };
        let src = inputs.first().and_then(|s| s.as_ref());
        let count = frames * self.desc.channels;
        match &mut out.data {
            Data::Real(v) => match src.map(|s| &s.data) {
                Some(Data::Real(x)) => {
                    for i in 0..count.min(x.len()) {
                        v[i] = apply_real(x[i]);
                    }
                }
                Some(Data::Complex(x)) => {
                    for i in 0..count.min(x.len()) {
                        v[i] = apply_real(x[i].re);
                    }
                }
                _ => {}
            },
            Data::Complex(v) => {
                let c = |x: Complex32| -> Complex32 {
                    let mut re = x.re as f64 * g + bias;
                    let mut im = x.im as f64 * g;
                    if clamp {
                        re = re.clamp(-1.0, 1.0);
                        im = im.clamp(-1.0, 1.0);
                    }
                    Complex32::new(re as f32, im as f32)
                };
                match src.map(|s| &s.data) {
                    Some(Data::Complex(x)) => {
                        for i in 0..count.min(x.len()) {
                            v[i] = c(x[i]);
                        }
                    }
                    Some(Data::Real(x)) => {
                        for i in 0..count.min(x.len()) {
                            v[i] = c(Complex32::new(x[i], 0.0));
                        }
                    }
                    _ => {}
                }
            }
            _ => {}
        }
        Ok(vec![out])
    }

    fn set_param(&mut self, key: &str, value: f64) {
        match key {
            "gain_db" => self.gain = db_to_lin(value),
            "bias" => self.bias = value,
            _ => {}
        }
    }
}

// ---------------------------------------------------------------------------
// 峰值归一化
// ---------------------------------------------------------------------------

struct PeakNorm {
    desc: Descriptor,
    target: f64,
    max_gain: f64,
    /// true：逐片精确归一；false：累计历史峰值（无延迟、不超目标，整段末尾即全局归一）
    slice_mode: bool,
    peak_seen: f64,
}

impl PeakNorm {
    fn new(p: &Params, inputs: &[Option<Descriptor>], outputs: &[Option<Descriptor>]) -> Result<Self, String> {
        let _in = desc_at(inputs, 0)?;
        let desc = out_desc_at(outputs, 0)?;
        Ok(Self {
            desc,
            target: db_to_lin(p.f("target_db", -1.0)),
            max_gain: db_to_lin(p.f("max_gain_db", 60.0)),
            slice_mode: p.s("mode", "running") == "slice",
            peak_seen: 0.0,
        })
    }
}

impl Processor for PeakNorm {
    fn process(&mut self, inputs: Vec<Option<Signal>>, ctx: &ProcessCtx) -> Result<Vec<Signal>, String> {
        let frames = ctx.frames_for(self.desc.sample_rate);
        let mut out = Signal::silence(&self.desc, frames);
        let Some(sig) = inputs.first().and_then(|s| s.as_ref()) else {
            return Ok(vec![out]);
        };
        let count = frames * self.desc.channels;
        let mut chunk_peak = 0.0f64;
        match &sig.data {
            Data::Real(v) => {
                for &x in v.iter().take(count) {
                    chunk_peak = chunk_peak.max((x as f64).abs());
                }
            }
            Data::Complex(v) => {
                for &z in v.iter().take(count) {
                    chunk_peak = chunk_peak.max((z.re as f64).hypot(z.im as f64));
                }
            }
            _ => {}
        }
        let basis = if self.slice_mode {
            chunk_peak
        } else {
            self.peak_seen = self.peak_seen.max(chunk_peak);
            self.peak_seen
        };
        let gain = if basis > 1e-9 {
            (self.target / basis).min(self.max_gain)
        } else {
            self.max_gain
        } as f32;
        match (&mut out.data, &sig.data) {
            (Data::Real(o), Data::Real(x)) => {
                for (d, &s) in o.iter_mut().zip(x.iter().take(count)) {
                    *d = s * gain;
                }
            }
            (Data::Real(o), Data::Complex(x)) => {
                for (d, &z) in o.iter_mut().zip(x.iter().take(count)) {
                    *d = z.re * gain;
                }
            }
            (Data::Complex(o), Data::Complex(x)) => {
                for (d, &z) in o.iter_mut().zip(x.iter().take(count)) {
                    *d = Complex32::new(z.re * gain, z.im * gain);
                }
            }
            (Data::Complex(o), Data::Real(x)) => {
                for (d, &s) in o.iter_mut().zip(x.iter().take(count)) {
                    *d = Complex32::new(s * gain, 0.0);
                }
            }
            _ => {}
        }
        Ok(vec![out])
    }

    fn set_param(&mut self, key: &str, value: f64) {
        if key == "target_db" {
            self.target = db_to_lin(value);
        }
    }
}

// ---------------------------------------------------------------------------
// 混音器
// ---------------------------------------------------------------------------

struct Mixer {
    desc: Descriptor,
    gains: [f64; 4],
    mutes: [bool; 4],
    master: f64,
}

impl Mixer {
    fn new(p: &Params, _inputs: &[Option<Descriptor>], outputs: &[Option<Descriptor>]) -> Result<Self, String> {
        let desc = out_desc_at(outputs, 0)?;
        let gains = [
            db_to_lin(p.f("gain1", 0.0)),
            db_to_lin(p.f("gain2", 0.0)),
            db_to_lin(p.f("gain3", 0.0)),
            db_to_lin(p.f("gain4", 0.0)),
        ];
        let mutes = [p.b("mute1", false), p.b("mute2", false), p.b("mute3", false), p.b("mute4", false)];
        Ok(Self { desc, gains, mutes, master: db_to_lin(p.f("master_db", 0.0)) })
    }
}

impl Processor for Mixer {
    fn process(&mut self, inputs: Vec<Option<Signal>>, ctx: &ProcessCtx) -> Result<Vec<Signal>, String> {
        let frames = ctx.frames_for(self.desc.sample_rate);
        let count = frames * self.desc.channels;
        let mut acc_real = vec![0.0f64; count];
        let mut acc_complex = vec![(0.0f64, 0.0f64); count];
        let complex = self.desc.format == Format::Complex;
        for (idx, input) in inputs.iter().enumerate().take(4) {
            let Some(sig) = input else { continue };
            if self.mutes[idx] {
                continue;
            }
            let g = self.gains[idx];
            if g == 0.0 {
                continue;
            }
            match &sig.data {
                Data::Real(x) => {
                    for i in 0..count.min(x.len()) {
                        acc_real[i] += x[i] as f64 * g;
                        acc_complex[i].0 += x[i] as f64 * g;
                    }
                }
                Data::Complex(x) => {
                    for i in 0..count.min(x.len()) {
                        acc_complex[i].0 += x[i].re as f64 * g;
                        acc_complex[i].1 += x[i].im as f64 * g;
                    }
                }
                _ => {}
            }
        }
        let mut out = Signal::silence(&self.desc, frames);
        let m = self.master;
        match &mut out.data {
            Data::Real(v) => {
                for i in 0..count {
                    v[i] = (acc_real[i] * m) as f32;
                }
            }
            Data::Complex(v) => {
                for i in 0..count {
                    v[i] = Complex32::new((acc_complex[i].0 * m) as f32, (acc_complex[i].1 * m) as f32);
                }
            }
            _ => {}
        }
        let _ = complex;
        Ok(vec![out])
    }

    fn set_param(&mut self, key: &str, value: f64) {
        match key {
            "gain1" => self.gains[0] = db_to_lin(value),
            "gain2" => self.gains[1] = db_to_lin(value),
            "gain3" => self.gains[2] = db_to_lin(value),
            "gain4" => self.gains[3] = db_to_lin(value),
            "master_db" => self.master = db_to_lin(value),
            _ => {}
        }
    }
}

// ---------------------------------------------------------------------------
// 路由与分量工具（结构性）
// ---------------------------------------------------------------------------

struct Routing {
    desc: Descriptor,
    out_channels: usize,
    in_channels: usize,
    mode: String,
    index: usize,
    complex_out: bool,
}

impl Routing {
    fn new(p: &Params, inputs: &[Option<Descriptor>], outputs: &[Option<Descriptor>]) -> Result<Self, String> {
        let ind = desc_at(inputs, 0)?;
        let outd = out_desc_at(outputs, 0)?;
        Ok(Self {
            out_channels: outd.channels,
            complex_out: outd.format == Format::Complex,
            in_channels: ind.channels,
            desc: outd,
            mode: p.s("mode", "copy"),
            index: p.i("index", 0).max(0) as usize,
        })
    }
}

impl Processor for Routing {
    fn process(&mut self, inputs: Vec<Option<Signal>>, ctx: &ProcessCtx) -> Result<Vec<Signal>, String> {
        let frames = ctx.frames_for(self.desc.sample_rate);
        let in_ch = self.in_channels;
        let out_ch = self.out_channels;
        let n_in = frames * in_ch;
        let src = inputs.first().and_then(|s| s.as_ref());
        let is_complex_in = matches!(src.map(|s| &s.data), Some(Data::Complex(_)));
        // 统一成复数组读取
        let cin: Vec<Complex32> = match src.map(|s| &s.data) {
            Some(Data::Complex(v)) => {
                let mut z = v.clone();
                z.resize(n_in, Complex32::new(0.0, 0.0));
                z
            }
            Some(Data::Real(v)) => {
                let mut z = vec![Complex32::new(0.0, 0.0); n_in];
                for i in 0..v.len().min(n_in) {
                    z[i] = Complex32::new(v[i], 0.0);
                }
                z
            }
            _ => vec![Complex32::new(0.0, 0.0); n_in],
        };
        let mut out = Signal::silence(&self.desc, frames);
        match self.mode.as_str() {
            "copy" => match &mut out.data {
                Data::Real(v) => {
                    for f in 0..frames {
                        for c in 0..out_ch {
                            v[f * out_ch + c] = cin[f * in_ch + (c % in_ch)].re;
                        }
                    }
                }
                Data::Complex(v) => {
                    for f in 0..frames {
                        for c in 0..out_ch {
                            v[f * out_ch + c] = cin[f * in_ch + (c % in_ch)];
                        }
                    }
                }
                _ => {}
            },
            "swap" => match &mut out.data {
                Data::Real(v) => {
                    for f in 0..frames {
                        for c in 0..out_ch {
                            let sc = if c == 0 { 1 } else if c == 1 { 0 } else { c };
                            v[f * out_ch + c] = cin[f * in_ch + sc.min(in_ch - 1)].re;
                        }
                    }
                }
                Data::Complex(v) => {
                    for f in 0..frames {
                        for c in 0..out_ch {
                            let sc = if c == 0 { 1 } else if c == 1 { 0 } else { c };
                            v[f * out_ch + c] = cin[f * in_ch + sc.min(in_ch - 1)];
                        }
                    }
                }
                _ => {}
            },
            "extract" => {
                let sc = self.index.min(in_ch - 1);
                match &mut out.data {
                    Data::Real(v) => {
                        for f in 0..frames {
                            v[f] = cin[f * in_ch + sc].re;
                        }
                    }
                    Data::Complex(v) => {
                        for f in 0..frames {
                            v[f] = cin[f * in_ch + sc];
                        }
                    }
                    _ => {}
                }
            }
            "split_iq" => {
                if let Data::Real(v) = &mut out.data {
                    for f in 0..frames {
                        for c in 0..in_ch {
                            let z = cin[f * in_ch + c];
                            if 2 * c < out_ch {
                                v[f * out_ch + 2 * c] = z.re;
                            }
                            if 2 * c + 1 < out_ch {
                                v[f * out_ch + 2 * c + 1] = z.im;
                            }
                        }
                    }
                }
            }
            "merge_iq" => {
                if let Data::Complex(v) = &mut out.data {
                    for f in 0..frames {
                        for c in 0..out_ch {
                            let re = cin[f * in_ch + (2 * c).min(in_ch - 1)].re;
                            let im = cin[f * in_ch + (2 * c + 1).min(in_ch - 1)].re;
                            v[f * out_ch + c] = Complex32::new(re, im);
                        }
                    }
                }
            }
            "take_real" => {
                if let Data::Real(v) = &mut out.data {
                    for f in 0..frames {
                        for c in 0..out_ch {
                            v[f * out_ch + c] = cin[f * in_ch + (c % in_ch)].re;
                        }
                    }
                }
            }
            "take_imag" => {
                if let Data::Real(v) = &mut out.data {
                    for f in 0..frames {
                        for c in 0..out_ch {
                            let z = cin[f * in_ch + (c % in_ch)];
                            v[f * out_ch + c] = if is_complex_in { z.im } else { 0.0 };
                        }
                    }
                }
            }
            "magnitude" => {
                if let Data::Real(v) = &mut out.data {
                    for f in 0..frames {
                        for c in 0..out_ch {
                            let z = cin[f * in_ch + (c % in_ch)];
                            v[f * out_ch + c] = if is_complex_in { z.norm() } else { z.re.abs() };
                        }
                    }
                }
            }
            "phase" => {
                if let Data::Real(v) = &mut out.data {
                    for f in 0..frames {
                        for c in 0..out_ch {
                            let z = cin[f * in_ch + (c % in_ch)];
                            v[f * out_ch + c] = if is_complex_in { z.arg() } else if z.re >= 0.0 { 0.0 } else { std::f32::consts::PI };
                        }
                    }
                }
            }
            "conjugate" => match &mut out.data {
                Data::Complex(v) => {
                    for f in 0..frames {
                        for c in 0..out_ch {
                            v[f * out_ch + c] = cin[f * in_ch + (c % in_ch)].conj();
                        }
                    }
                }
                Data::Real(v) => {
                    for f in 0..frames {
                        for c in 0..out_ch {
                            v[f * out_ch + c] = cin[f * in_ch + (c % in_ch)].re;
                        }
                    }
                }
                _ => {}
            },
            other => return Err(format!("未知的路由模式：{other}")),
        }
        let _ = self.complex_out;
        Ok(vec![out])
    }
}

// ---------------------------------------------------------------------------
// IIR 滤波器
// ---------------------------------------------------------------------------

struct Iir {
    desc: Descriptor,
    filters: Vec<Vec<[Biquad; 2]>>, // [channel][stage][component: 0=re, 1=im]
    kind: BiquadKind,
    rate: f64,
    freq: f64,
    q: f64,
    gain_db: f64,
}

impl Iir {
    fn new(p: &Params, inputs: &[Option<Descriptor>], outputs: &[Option<Descriptor>]) -> Result<Self, String> {
        let ind = desc_at(inputs, 0)?;
        let desc = out_desc_at(outputs, 0)?;
        let kind = BiquadKind::from_str(&p.s("type", "lowpass")).ok_or("未知的滤波器类型")?;
        let freq = p.f("freq", 1000.0);
        let q = p.f("q", 0.707);
        let gain = p.f("gain_db", 6.0);
        let stages = p.i("stages", 1).clamp(1, 4) as usize;
        let mut filters = Vec::with_capacity(desc.channels);
        for _ in 0..desc.channels {
            let mut ch = Vec::with_capacity(stages);
            for _ in 0..stages {
                ch.push([
                    Biquad::design(kind, ind.sample_rate, freq, q, gain),
                    Biquad::design(kind, ind.sample_rate, freq, q, gain),
                ]);
            }
            filters.push(ch);
        }
        Ok(Self { desc, filters, kind, rate: ind.sample_rate, freq, q, gain_db: gain })
    }

    fn redesign(&mut self) {
        for ch in &mut self.filters {
            for st in ch.iter_mut() {
                st[0] = Biquad::design(self.kind, self.rate, self.freq, self.q, self.gain_db);
                st[1] = Biquad::design(self.kind, self.rate, self.freq, self.q, self.gain_db);
            }
        }
    }
}

impl Processor for Iir {
    fn process(&mut self, inputs: Vec<Option<Signal>>, ctx: &ProcessCtx) -> Result<Vec<Signal>, String> {
        let frames = ctx.frames_for(self.desc.sample_rate);
        let ch = self.desc.channels;
        let mut out = Signal::silence(&self.desc, frames);
        let src = inputs.first().and_then(|s| s.as_ref());
        match (&mut out.data, src.map(|s| &s.data)) {
            (Data::Real(v), Some(Data::Real(x))) => {
                for f in 0..frames {
                    for c in 0..ch {
                        let i = f * ch + c;
                        let mut y = x.get(i).copied().unwrap_or(0.0) as f64;
                        for st in &mut self.filters[c] {
                            y = st[0].process(y);
                        }
                        v[i] = y as f32;
                    }
                }
            }
            (Data::Complex(v), Some(Data::Complex(x))) => {
                for f in 0..frames {
                    for c in 0..ch {
                        let i = f * ch + c;
                        let z = x.get(i).copied().unwrap_or(Complex32::new(0.0, 0.0));
                        let (mut re, mut im) = (z.re as f64, z.im as f64);
                        for st in &mut self.filters[c] {
                            re = st[0].process(re);
                            im = st[1].process(im);
                        }
                        v[i] = Complex32::new(re as f32, im as f32);
                    }
                }
            }
            (Data::Real(v), Some(Data::Complex(x))) => {
                for f in 0..frames {
                    for c in 0..ch {
                        let i = f * ch + c;
                        let mut y = x.get(i).map(|z| z.re).unwrap_or(0.0) as f64;
                        for st in &mut self.filters[c] {
                            y = st[0].process(y);
                        }
                        v[i] = y as f32;
                    }
                }
            }
            _ => {}
        }
        Ok(vec![out])
    }

    fn set_param(&mut self, key: &str, value: f64) {
        let target = match key {
            "freq" => &mut self.freq,
            "q" => &mut self.q,
            "gain_db" => &mut self.gain_db,
            _ => return,
        };
        if (*target - value).abs() < 1e-9 {
            return;
        }
        *target = value;
        self.redesign();
    }
}

// ---------------------------------------------------------------------------
// FIR 滤波器
// ---------------------------------------------------------------------------

struct FirState {
    buf: Vec<f32>,
    pos: usize,
}

impl FirState {
    fn new(n: usize) -> Self {
        Self { buf: vec![0.0; n.max(1)], pos: 0 }
    }
    #[inline]
    fn step(&mut self, x: f32, taps: &[f32]) -> f32 {
        let n = taps.len();
        if self.buf.len() != n {
            self.buf.resize(n, 0.0);
        }
        self.buf[self.pos] = x;
        let mut acc = 0.0f64;
        let len = self.buf.len();
        for (k, t) in taps.iter().enumerate() {
            let idx = (self.pos + len - (k % len)) % len;
            acc += *t as f64 * self.buf[idx] as f64;
        }
        self.pos = (self.pos + 1) % len;
        acc as f32
    }
}

struct Fir {
    desc: Descriptor,
    taps: Vec<f32>,
    states: Vec<[FirState; 2]>, // [channel][component]
    ftype: String,
    rate: f64,
    cutoff: f64,
    bandwidth: f64,
    ntaps: usize,
}

impl Fir {
    fn new(p: &Params, inputs: &[Option<Descriptor>], outputs: &[Option<Descriptor>]) -> Result<Self, String> {
        let ind = desc_at(inputs, 0)?;
        let desc = out_desc_at(outputs, 0)?;
        let ftype = p.s("type", "lowpass");
        let cutoff = p.f("cutoff", 5000.0);
        let bandwidth = p.f("bandwidth", 2000.0);
        let ntaps = p.i("taps", 63).clamp(3, 513) as usize;
        let taps = design_fir(&ftype, ind.sample_rate, cutoff, bandwidth, ntaps);
        let n = taps.len();
        let mut states = Vec::new();
        for _ in 0..desc.channels {
            states.push([FirState::new(n), FirState::new(n)]);
        }
        Ok(Self { desc, taps, states, ftype, rate: ind.sample_rate, cutoff, bandwidth, ntaps })
    }
}

impl Processor for Fir {
    fn process(&mut self, inputs: Vec<Option<Signal>>, ctx: &ProcessCtx) -> Result<Vec<Signal>, String> {
        let frames = ctx.frames_for(self.desc.sample_rate);
        let ch = self.desc.channels;
        let mut out = Signal::silence(&self.desc, frames);
        let src = inputs.first().and_then(|s| s.as_ref());
        match (&mut out.data, src.map(|s| &s.data)) {
            (Data::Real(v), Some(Data::Real(x))) => {
                for f in 0..frames {
                    for c in 0..ch {
                        let i = f * ch + c;
                        let xin = x.get(i).copied().unwrap_or(0.0);
                        v[i] = self.states[c][0].step(xin, &self.taps);
                    }
                }
            }
            (Data::Complex(v), Some(Data::Complex(x))) => {
                for f in 0..frames {
                    for c in 0..ch {
                        let i = f * ch + c;
                        let z = x.get(i).copied().unwrap_or(Complex32::new(0.0, 0.0));
                        let re = self.states[c][0].step(z.re, &self.taps);
                        let im = self.states[c][1].step(z.im, &self.taps);
                        v[i] = Complex32::new(re, im);
                    }
                }
            }
            _ => {}
        }
        Ok(vec![out])
    }

    fn set_param(&mut self, key: &str, value: f64) {
        if key != "cutoff" || (self.cutoff - value).abs() < 1e-9 {
            return;
        }
        self.cutoff = value;
        let taps = design_fir(&self.ftype, self.rate, self.cutoff, self.bandwidth, self.ntaps);
        if taps.len() == self.taps.len() {
            self.taps = taps;
        } else {
            self.taps = taps;
            let n = self.taps.len();
            for st in &mut self.states {
                *st = [FirState::new(n), FirState::new(n)];
            }
        }
    }
}

// ---------------------------------------------------------------------------
// 延迟
// ---------------------------------------------------------------------------

struct Delay {
    desc: Descriptor,
    rate: f64,
    delay_ms: f64,
    delay_samples: usize,
    feedback: f64,
    mix: f64,
    buf_real: Vec<Vec<f32>>,
    buf_complex: Vec<Vec<Complex32>>,
    pos: usize,
}

impl Delay {
    fn new(p: &Params, inputs: &[Option<Descriptor>], outputs: &[Option<Descriptor>]) -> Result<Self, String> {
        let ind = desc_at(inputs, 0)?;
        let desc = out_desc_at(outputs, 0)?;
        let delay_ms = p.f("delay_ms", 120.0).clamp(0.0, 2000.0);
        let delay_samples = ((delay_ms / 1000.0 * ind.sample_rate).round() as usize).max(0);
        let len = ((2.2 * ind.sample_rate).ceil() as usize).max(delay_samples + 2).max(4);
        let complex = desc.format == Format::Complex;
        let buf_real = if complex { Vec::new() } else { vec![vec![0.0; len]; desc.channels] };
        let buf_complex = if complex { vec![vec![Complex32::new(0.0, 0.0); len]; desc.channels] } else { Vec::new() };
        Ok(Self {
            desc,
            rate: ind.sample_rate,
            delay_ms,
            delay_samples,
            feedback: p.f("feedback", 0.35).clamp(0.0, 0.95),
            mix: p.f("mix", 0.3).clamp(0.0, 1.0),
            buf_real,
            buf_complex,
            pos: 0,
            // 用 buf 长度作为环长
        })
    }
}

impl Processor for Delay {
    fn process(&mut self, inputs: Vec<Option<Signal>>, ctx: &ProcessCtx) -> Result<Vec<Signal>, String> {
        let frames = ctx.frames_for(self.desc.sample_rate);
        let ch = self.desc.channels;
        let mut out = Signal::silence(&self.desc, frames);
        let src = inputs.first().and_then(|s| s.as_ref());
        let d = self.delay_samples;
        if d == 0 {
            if let Some(sig) = src {
                let mut copy = Signal::silence(&self.desc, frames);
                match (&mut copy.data, &sig.data) {
                    (Data::Real(o), Data::Real(x)) => {
                        let n = o.len().min(x.len());
                        o[..n].copy_from_slice(&x[..n]);
                    }
                    (Data::Complex(o), Data::Complex(x)) => {
                        let n = o.len().min(x.len());
                        o[..n].copy_from_slice(&x[..n]);
                    }
                    _ => {}
                }
                return Ok(vec![copy]);
            }
            return Ok(vec![out]);
        }
        let fb = self.feedback;
        let mix = self.mix;
        match (&mut out.data, src.map(|s| &s.data)) {
            (Data::Real(v), Some(Data::Real(x))) => {
                for c in 0..ch {
                    let buf = &mut self.buf_real[c];
                    let len = buf.len();
                    let mut pos = self.pos % len;
                    let mut idx = pos;
                    for f in 0..frames {
                        let i = f * ch + c;
                        let dry = x.get(i).copied().unwrap_or(0.0) as f64;
                        let read_pos = (pos + len - d.min(len - 1)) % len;
                        let delayed = buf[read_pos] as f64;
                        buf[pos] = (dry + delayed * fb) as f32;
                        v[i] = (dry * (1.0 - mix) + delayed * mix) as f32;
                        pos = (pos + 1) % len;
                        idx = pos;
                    }
                    let _ = idx;
                    if c == ch - 1 {
                        self.pos = pos;
                    }
                }
            }
            (Data::Complex(v), Some(Data::Complex(x))) => {
                for c in 0..ch {
                    let buf = &mut self.buf_complex[c];
                    let len = buf.len();
                    let mut pos = self.pos % len;
                    for f in 0..frames {
                        let i = f * ch + c;
                        let dry = x.get(i).copied().unwrap_or(Complex32::new(0.0, 0.0));
                        let read_pos = (pos + len - d.min(len - 1)) % len;
                        let delayed = buf[read_pos];
                        buf[pos] = Complex32::new(
                            (dry.re as f64 + delayed.re as f64 * fb) as f32,
                            (dry.im as f64 + delayed.im as f64 * fb) as f32,
                        );
                        v[i] = Complex32::new(
                            (dry.re as f64 * (1.0 - mix) + delayed.re as f64 * mix) as f32,
                            (dry.im as f64 * (1.0 - mix) + delayed.im as f64 * mix) as f32,
                        );
                        pos = (pos + 1) % len;
                    }
                    if c == ch - 1 {
                        self.pos = pos;
                    }
                }
            }
            (Data::Real(v), None) => {
                let _ = (v, ch, frames);
            }
            _ => {}
        }
        Ok(vec![out])
    }

    fn set_param(&mut self, key: &str, value: f64) {
        match key {
            "delay_ms" => {
                let v = value.clamp(0.0, 2000.0);
                if (self.delay_ms - v).abs() > 1e-9 {
                    self.delay_ms = v;
                    self.delay_samples = ((v / 1000.0 * self.rate).round() as usize).max(0);
                }
            }
            "feedback" => self.feedback = value.clamp(0.0, 0.95),
            _ => {}
        }
    }

}

// ---------------------------------------------------------------------------
// 非线性
// ---------------------------------------------------------------------------

struct Nonlinear {
    desc: Descriptor,
    mode: String,
    drive: f64,
    bias: f64,
    mix: f64,
}

impl Nonlinear {
    fn new(p: &Params, inputs: &[Option<Descriptor>], outputs: &[Option<Descriptor>]) -> Result<Self, String> {
        let _in = desc_at(inputs, 0)?;
        let desc = out_desc_at(outputs, 0)?;
        Ok(Self {
            desc,
            mode: p.s("mode", "soft"),
            drive: p.f("drive", 2.0).max(0.01),
            bias: p.f("bias", 0.0),
            mix: p.f("mix", 1.0).clamp(0.0, 1.0),
        })
    }

    fn shape(&self, x: f64) -> f64 {
        let xd = x + self.bias;
        let _ = xd;
        match self.mode.as_str() {
            "soft" => {
                let norm = self.drive.tanh().max(1e-6);
                (xd * self.drive).tanh() / norm
            }
            "hard" => (xd * self.drive).clamp(-1.0, 1.0),
            "poly" => {
                let y = xd - xd * xd * xd * (self.drive * 0.1);
                y.clamp(-1.0, 1.0)
            }
            "rect_full" => (xd * self.drive).abs().min(1.0),
            "rect_half" => (xd * self.drive).max(0.0).min(1.0),
            _ => xd,
        }
    }
}

impl Processor for Nonlinear {
    fn process(&mut self, inputs: Vec<Option<Signal>>, ctx: &ProcessCtx) -> Result<Vec<Signal>, String> {
        let frames = ctx.frames_for(self.desc.sample_rate);
        let ch = self.desc.channels;
        let mut out = Signal::silence(&self.desc, frames);
        let src = inputs.first().and_then(|s| s.as_ref());
        let mix = self.mix;
        match (&mut out.data, src.map(|s| &s.data)) {
            (Data::Real(v), Some(Data::Real(x))) => {
                for i in 0..(frames * ch).min(x.len()) {
                    let wet = self.shape(x[i] as f64) as f32;
                    v[i] = x[i] * (1.0 - mix as f32) + wet * mix as f32;
                }
            }
            (Data::Complex(v), Some(Data::Complex(x))) => {
                for i in 0..(frames * ch).min(x.len()) {
                    let z = x[i];
                    let re = self.shape(z.re as f64) as f32;
                    let im = self.shape(z.im as f64) as f32;
                    v[i] = Complex32::new(
                        z.re * (1.0 - mix as f32) + re * mix as f32,
                        z.im * (1.0 - mix as f32) + im * mix as f32,
                    );
                }
            }
            (Data::Real(v), Some(Data::Complex(x))) => {
                for i in 0..(frames * ch).min(x.len()) {
                    let wet = self.shape(x[i].re as f64) as f32;
                    v[i] = x[i].re * (1.0 - mix as f32) + wet * mix as f32;
                }
            }
            _ => {}
        }
        Ok(vec![out])
    }

    fn set_param(&mut self, key: &str, value: f64) {
        if key == "drive" {
            self.drive = value.max(0.01);
        }
    }
}

// ---------------------------------------------------------------------------
// LFO
// ---------------------------------------------------------------------------

struct Lfo {
    desc: Descriptor,
    wave: String,
    freq: f64,
    depth: f64,
    offset: f64,
    phase0: f64,
}

impl Lfo {
    fn new(p: &Params, outputs: &[Option<Descriptor>]) -> Result<Self, String> {
        let desc = out_desc_at(outputs, 0)?;
        Ok(Self {
            desc,
            wave: p.s("wave", "sine"),
            freq: p.f("freq", 1.0),
            depth: p.f("depth", 1.0),
            offset: p.f("offset", 0.0),
            phase0: p.f("phase", 0.0) / 360.0,
        })
    }
}

impl Processor for Lfo {
    fn process(&mut self, _inputs: Vec<Option<Signal>>, ctx: &ProcessCtx) -> Result<Vec<Signal>, String> {
        let t = ctx.slice_index as f64 * ctx.slice_ms / 1000.0;
        let ph = self.phase0 + self.freq * t;
        let p = ph - ph.floor();
        let w = match self.wave.as_str() {
            "square" => if p < 0.5 { 1.0 } else { -1.0 },
            "triangle" => 4.0 * (p - 0.5).abs() - 1.0,
            "saw" => 2.0 * p - 1.0,
            _ => (2.0 * PI * p).sin(),
        };
        let v = (self.offset + self.depth * w) as f32;
        Ok(vec![Signal {
            desc: self.desc.clone(),
            data: Data::Control(v),
        }])
    }

    fn set_param(&mut self, key: &str, value: f64) {
        if key == "freq" {
            self.freq = value;
        }
    }
}

// ---------------------------------------------------------------------------
// 包络跟随
// ---------------------------------------------------------------------------

struct Envelope {
    desc: Descriptor,
    rms: bool,
    attack: f64,
    release: f64,
    gain: f64,
    level: f64,
    env: f64,
    started: bool,
}

impl Envelope {
    fn new(p: &Params, inputs: &[Option<Descriptor>], outputs: &[Option<Descriptor>]) -> Result<Self, String> {
        let ind = desc_at(inputs, 0)?;
        let desc = out_desc_at(outputs, 0)?;
        Ok(Self {
            desc,
            rms: p.s("mode", "peak") == "rms",
            attack: smooth_coeff(p.f("attack_ms", 2.0), ind.sample_rate),
            release: smooth_coeff(p.f("release_ms", 80.0), ind.sample_rate),
            gain: p.f("gain", 1.0),
            level: 0.0,
            env: 0.0,
            started: false,
        })
    }
}

impl Processor for Envelope {
    fn process(&mut self, inputs: Vec<Option<Signal>>, ctx: &ProcessCtx) -> Result<Vec<Signal>, String> {
        let frames = ctx.frames_for(self.desc.sample_rate);
        let src = inputs.first().and_then(|s| s.as_ref());
        if let Some(sig) = src {
            let ch = sig.desc.channels.max(1);
            self.level = 0.0;
            match &sig.data {
                Data::Real(v) => {
                    let mut sq = 0.0f64;
                    let mut peak = 0.0f64;
                    for &x in v.iter().take(frames * ch) {
                        let a = x.abs() as f64;
                        peak = peak.max(a);
                        sq += a * a;
                    }
                    self.level = if self.rms && !v.is_empty() {
                        (sq / (frames * ch).max(1) as f64).sqrt()
                    } else {
                        peak
                    };
                }
                Data::Complex(v) => {
                    let mut sq = 0.0f64;
                    let mut peak = 0.0f64;
                    for z in v.iter().take(frames * ch) {
                        let m = (z.re as f64).hypot(z.im as f64);
                        peak = peak.max(m);
                        sq += m * m;
                    }
                    self.level = if self.rms && !v.is_empty() {
                        (sq / (frames * ch).max(1) as f64).sqrt()
                    } else {
                        peak
                    };
                }
                _ => {}
            }
            let coeff = if self.level > self.env { self.attack } else { self.release };
            if !self.started {
                self.env = self.level;
                self.started = true;
            } else {
                self.env += coeff * (self.level - self.env);
            }
        }
        let v = (self.env * self.gain) as f32;
        Ok(vec![Signal {
            desc: self.desc.clone(),
            data: Data::Control(v),
        }])
    }
}

// ---------------------------------------------------------------------------
// 压缩器
// ---------------------------------------------------------------------------

struct Compressor {
    desc: Descriptor,
    threshold: f64,
    ratio: f64,
    attack: f64,
    release: f64,
    knee: f64,
    makeup: f64,
    gr_db: f64,
}

impl Compressor {
    fn new(p: &Params, inputs: &[Option<Descriptor>], outputs: &[Option<Descriptor>]) -> Result<Self, String> {
        let ind = desc_at(inputs, 0)?;
        let desc = out_desc_at(outputs, 0)?;
        Ok(Self {
            desc,
            threshold: p.f("threshold_db", -18.0),
            ratio: p.f("ratio", 4.0).max(1.0),
            attack: smooth_coeff(p.f("attack_ms", 8.0), ind.sample_rate),
            release: smooth_coeff(p.f("release_ms", 120.0), ind.sample_rate),
            knee: p.f("knee_db", 6.0).max(0.0),
            makeup: p.f("makeup_db", 4.0),
            gr_db: 0.0,
        })
    }

    fn target_gr(&self, level_db: f64) -> f64 {
        let x = level_db - self.threshold;
        let slope = 1.0 / self.ratio - 1.0;
        if self.knee > 0.0 && 2.0 * x.abs() <= self.knee {
            slope * (x + self.knee / 2.0).powi(2) / (2.0 * self.knee)
        } else if x > 0.0 {
            slope * x
        } else {
            0.0
        }
    }
}

fn peak_abs(data: &Data, frame: usize, channels: usize) -> f64 {
    let mut peak = 0.0f64;
    let base = frame * channels;
    for c in 0..channels {
        let i = base + c;
        match data {
            Data::Real(v) => {
                if let Some(x) = v.get(i) {
                    peak = peak.max(x.abs() as f64);
                }
            }
            Data::Complex(v) => {
                if let Some(z) = v.get(i) {
                    peak = peak.max((z.re as f64).hypot(z.im as f64));
                }
            }
            _ => {}
        }
    }
    peak
}

fn apply_gain(out: &mut Data, src: &Data, frames: usize, channels: usize, gain: &[f32]) {
    match (out, src) {
        (Data::Real(o), Data::Real(x)) => {
            for f in 0..frames {
                let g = gain.get(f).copied().unwrap_or(1.0);
                for c in 0..channels {
                    let i = f * channels + c;
                    o[i] = x.get(i).copied().unwrap_or(0.0) * g;
                }
            }
        }
        (Data::Real(o), Data::Complex(x)) => {
            for f in 0..frames {
                let g = gain.get(f).copied().unwrap_or(1.0);
                for c in 0..channels {
                    let i = f * channels + c;
                    o[i] = x.get(i).map(|z| z.re).unwrap_or(0.0) * g;
                }
            }
        }
        (Data::Complex(o), Data::Complex(x)) => {
            for f in 0..frames {
                let g = gain.get(f).copied().unwrap_or(1.0);
                for c in 0..channels {
                    let i = f * channels + c;
                    let z = x.get(i).copied().unwrap_or(Complex32::new(0.0, 0.0));
                    o[i] = Complex32::new(z.re * g, z.im * g);
                }
            }
        }
        (Data::Complex(o), Data::Real(x)) => {
            for f in 0..frames {
                let g = gain.get(f).copied().unwrap_or(1.0);
                for c in 0..channels {
                    let i = f * channels + c;
                    o[i] = Complex32::new(x.get(i).copied().unwrap_or(0.0) * g, 0.0);
                }
            }
        }
        _ => {}
    }
}

impl Processor for Compressor {
    fn process(&mut self, inputs: Vec<Option<Signal>>, ctx: &ProcessCtx) -> Result<Vec<Signal>, String> {
        let frames = ctx.frames_for(self.desc.sample_rate);
        let ch = self.desc.channels;
        let mut out = Signal::silence(&self.desc, frames);
        let Some(sig) = inputs.first().and_then(|s| s.as_ref()) else {
            return Ok(vec![out]);
        };
        let mut gains = vec![0.0f32; frames];
        for f in 0..frames {
            let peak = peak_abs(&sig.data, f, ch);
            let level_db = lin_to_db(peak);
            let desired = self.target_gr(level_db);
            let coeff = if desired < self.gr_db { self.attack } else { self.release };
            self.gr_db += coeff * (desired - self.gr_db);
            gains[f] = db_to_lin(self.gr_db + self.makeup) as f32;
        }
        apply_gain(&mut out.data, &sig.data, frames, ch, &gains);
        Ok(vec![out])
    }

    fn set_param(&mut self, key: &str, value: f64) {
        if key == "threshold_db" {
            self.threshold = value;
        }
    }
}

// ---------------------------------------------------------------------------
// 限制器
// ---------------------------------------------------------------------------

struct Limiter {
    desc: Descriptor,
    ceiling: f64,
    release: f64,
    gain: f64,
}

impl Limiter {
    fn new(p: &Params, inputs: &[Option<Descriptor>], outputs: &[Option<Descriptor>]) -> Result<Self, String> {
        let ind = desc_at(inputs, 0)?;
        let desc = out_desc_at(outputs, 0)?;
        Ok(Self {
            desc,
            ceiling: db_to_lin(p.f("ceiling_db", -1.0)),
            release: smooth_coeff(p.f("release_ms", 60.0), ind.sample_rate),
            gain: 1.0,
        })
    }
}

impl Processor for Limiter {
    fn process(&mut self, inputs: Vec<Option<Signal>>, ctx: &ProcessCtx) -> Result<Vec<Signal>, String> {
        let frames = ctx.frames_for(self.desc.sample_rate);
        let ch = self.desc.channels;
        let mut out = Signal::silence(&self.desc, frames);
        let Some(sig) = inputs.first().and_then(|s| s.as_ref()) else {
            return Ok(vec![out]);
        };
        let mut gains = vec![1.0f32; frames];
        for f in 0..frames {
            let peak = peak_abs(&sig.data, f, ch);
            let desired = if peak > self.ceiling { self.ceiling / peak } else { 1.0 };
            if desired < self.gain {
                self.gain = desired;
            } else {
                self.gain += self.release * (desired - self.gain);
            }
            gains[f] = self.gain.clamp(0.0, 1.0) as f32;
        }
        apply_gain(&mut out.data, &sig.data, frames, ch, &gains);
        Ok(vec![out])
    }
}

// ---------------------------------------------------------------------------
// 噪声门
// ---------------------------------------------------------------------------

struct Gate {
    desc: Descriptor,
    threshold: f64,
    range_db: f64,
    attack: f64,
    release: f64,
    gain_db: f64,
}

impl Gate {
    fn new(p: &Params, inputs: &[Option<Descriptor>], outputs: &[Option<Descriptor>]) -> Result<Self, String> {
        let ind = desc_at(inputs, 0)?;
        let desc = out_desc_at(outputs, 0)?;
        Ok(Self {
            desc,
            threshold: db_to_lin(p.f("threshold_db", -45.0)),
            range_db: p.f("range_db", -60.0),
            attack: smooth_coeff(p.f("attack_ms", 2.0), ind.sample_rate),
            release: smooth_coeff(p.f("release_ms", 120.0), ind.sample_rate),
            gain_db: 0.0,
        })
    }
}

impl Processor for Gate {
    fn process(&mut self, inputs: Vec<Option<Signal>>, ctx: &ProcessCtx) -> Result<Vec<Signal>, String> {
        let frames = ctx.frames_for(self.desc.sample_rate);
        let ch = self.desc.channels;
        let mut out = Signal::silence(&self.desc, frames);
        let Some(sig) = inputs.first().and_then(|s| s.as_ref()) else {
            return Ok(vec![out]);
        };
        let mut gains = vec![0.0f32; frames];
        for f in 0..frames {
            let peak = peak_abs(&sig.data, f, ch);
            let desired_db = if peak > self.threshold { 0.0 } else { self.range_db };
            let coeff = if desired_db > self.gain_db { self.attack } else { self.release };
            self.gain_db += coeff * (desired_db - self.gain_db);
            gains[f] = db_to_lin(self.gain_db) as f32;
        }
        apply_gain(&mut out.data, &sig.data, frames, ch, &gains);
        Ok(vec![out])
    }
}

// ---------------------------------------------------------------------------
// 混响（Schroeder：4 梳状 + 2 全通）
// ---------------------------------------------------------------------------

struct Comb {
    buf: Vec<f32>,
    pos: usize,
    store: f32,
    feedback: f32,
    damp: f32,
}

impl Comb {
    fn new(len: usize, feedback: f32, damp: f32) -> Self {
        Self { buf: vec![0.0; len.max(1)], pos: 0, store: 0.0, feedback, damp }
    }
    #[inline]
    fn process(&mut self, x: f32) -> f32 {
        let out = self.buf[self.pos];
        self.store = out * (1.0 - self.damp) + self.store * self.damp;
        self.buf[self.pos] = x + self.store * self.feedback;
        self.pos = (self.pos + 1) % self.buf.len();
        out
    }
}

struct Allpass {
    buf: Vec<f32>,
    pos: usize,
}

impl Allpass {
    fn new(len: usize) -> Self {
        Self { buf: vec![0.0; len.max(1)], pos: 0 }
    }
    #[inline]
    fn process(&mut self, x: f32) -> f32 {
        let bufout = self.buf[self.pos];
        let out = -x + bufout;
        self.buf[self.pos] = x + bufout * 0.5;
        self.pos = (self.pos + 1) % self.buf.len();
        out
    }
}

struct ReverbCore {
    combs: [Comb; 4],
    allpasses: [Allpass; 2],
}

impl ReverbCore {
    fn new(fs: f64, size: f64, damping: f64) -> Self {
        let scale = fs / 44100.0;
        let base = [1116.0, 1188.0, 1277.0, 1356.0];
        let fb = 0.72 + 0.26 * size.clamp(0.0, 1.0);
        let damp = (0.15 + 0.75 * damping.clamp(0.0, 1.0)) as f32;
        let mk = |len: f64| ((len * scale * (0.85 + 0.3 * size)).round() as usize).max(8);
        Self {
            combs: [
                Comb::new(mk(base[0]), fb as f32, damp),
                Comb::new(mk(base[1]), fb as f32, damp),
                Comb::new(mk(base[2]), fb as f32, damp),
                Comb::new(mk(base[3]), fb as f32, damp),
            ],
            allpasses: [
                Allpass::new(((556.0 * scale).round() as usize).max(4)),
                Allpass::new(((441.0 * scale).round() as usize).max(4)),
            ],
        }
    }
    #[inline]
    fn process(&mut self, x: f32) -> f32 {
        let mut acc = 0.0f32;
        for c in &mut self.combs {
            acc += c.process(x);
        }
        acc *= 0.25;
        for a in &mut self.allpasses {
            acc = a.process(acc);
        }
        acc
    }
}

struct Reverb {
    desc: Descriptor,
    mix: f64,
    cores: Vec<Vec<ReverbCore>>, // [channel][component]
}

impl Reverb {
    fn new(p: &Params, inputs: &[Option<Descriptor>], outputs: &[Option<Descriptor>]) -> Result<Self, String> {
        let ind = desc_at(inputs, 0)?;
        let desc = out_desc_at(outputs, 0)?;
        let size = p.f("size", 0.6);
        let damping = p.f("damping", 0.4);
        let comps = if desc.format == Format::Complex { 2 } else { 1 };
        let mut cores = Vec::new();
        for _ in 0..desc.channels {
            let mut v = Vec::new();
            for _ in 0..comps {
                v.push(ReverbCore::new(ind.sample_rate, size, damping));
            }
            cores.push(v);
        }
        Ok(Self {
            desc,
            mix: p.f("mix", 0.25).clamp(0.0, 1.0),
            cores,
        })
    }
}

impl Processor for Reverb {
    fn process(&mut self, inputs: Vec<Option<Signal>>, ctx: &ProcessCtx) -> Result<Vec<Signal>, String> {
        let frames = ctx.frames_for(self.desc.sample_rate);
        let ch = self.desc.channels;
        let mut out = Signal::silence(&self.desc, frames);
        let src = inputs.first().and_then(|s| s.as_ref());
        let mix = self.mix;
        match (&mut out.data, src.map(|s| &s.data)) {
            (Data::Real(v), Some(Data::Real(x))) => {
                for f in 0..frames {
                    for c in 0..ch {
                        let i = f * ch + c;
                        let dry = x.get(i).copied().unwrap_or(0.0) as f64;
                        let wet = self.cores[c][0].process(dry as f32) as f64;
                        v[i] = (dry * (1.0 - mix) + wet * mix) as f32;
                    }
                }
            }
            (Data::Real(v), Some(Data::Complex(x))) => {
                for f in 0..frames {
                    for c in 0..ch {
                        let i = f * ch + c;
                        let dry = x.get(i).map(|z| z.re).unwrap_or(0.0) as f64;
                        let wet = self.cores[c][0].process(dry as f32) as f64;
                        v[i] = (dry * (1.0 - mix) + wet * mix) as f32;
                    }
                }
            }
            (Data::Complex(v), Some(Data::Complex(x))) => {
                for f in 0..frames {
                    for c in 0..ch {
                        let i = f * ch + c;
                        let z = x.get(i).copied().unwrap_or(Complex32::new(0.0, 0.0));
                        let wr = self.cores[c][0].process(z.re) as f64;
                        let wi = self.cores[c][1].process(z.im) as f64;
                        v[i] = Complex32::new(
                            (z.re as f64 * (1.0 - mix) + wr * mix) as f32,
                            (z.im as f64 * (1.0 - mix) + wi * mix) as f32,
                        );
                    }
                }
            }
            _ => {}
        }
        Ok(vec![out])
    }
}

// ---------------------------------------------------------------------------
// 音色饱和
// ---------------------------------------------------------------------------

struct Saturation {
    desc: Descriptor,
    tube: bool,
    drive: f64,
    mix: f64,
}

impl Saturation {
    fn new(p: &Params, inputs: &[Option<Descriptor>], outputs: &[Option<Descriptor>]) -> Result<Self, String> {
        let _in = desc_at(inputs, 0)?;
        let desc = out_desc_at(outputs, 0)?;
        Ok(Self {
            desc,
            tube: p.s("mode", "tape") == "tube",
            drive: db_to_lin(p.f("drive", 6.0)),
            mix: p.f("mix", 0.6).clamp(0.0, 1.0),
        })
    }
    #[inline]
    fn shape(&self, x: f64) -> f64 {
        let k = self.drive;
        if self.tube {
            if x >= 0.0 { (k * x).tanh() } else { 0.8 * (k * x * 0.75).tanh() }
        } else {
            (k * x).tanh()
        }
    }
}

impl Processor for Saturation {
    fn process(&mut self, inputs: Vec<Option<Signal>>, ctx: &ProcessCtx) -> Result<Vec<Signal>, String> {
        let frames = ctx.frames_for(self.desc.sample_rate);
        let ch = self.desc.channels;
        let mut out = Signal::silence(&self.desc, frames);
        let src = inputs.first().and_then(|s| s.as_ref());
        let mix = self.mix;
        match (&mut out.data, src.map(|s| &s.data)) {
            (Data::Real(v), Some(Data::Real(x))) => {
                for i in 0..(frames * ch).min(x.len()) {
                    let wet = self.shape(x[i] as f64) as f32;
                    v[i] = (x[i] as f64 * (1.0 - mix) + wet as f64 * mix) as f32;
                }
            }
            (Data::Complex(v), Some(Data::Complex(x))) => {
                for i in 0..(frames * ch).min(x.len()) {
                    let z = x[i];
                    let wr = self.shape(z.re as f64) as f32;
                    let wi = self.shape(z.im as f64) as f32;
                    v[i] = Complex32::new(
                        (z.re as f64 * (1.0 - mix) + wr as f64 * mix) as f32,
                        (z.im as f64 * (1.0 - mix) + wi as f64 * mix) as f32,
                    );
                }
            }
            _ => {}
        }
        Ok(vec![out])
    }

    fn set_param(&mut self, key: &str, value: f64) {
        if key == "drive" {
            self.drive = db_to_lin(value);
        }
    }
}

// ---------------------------------------------------------------------------
// 调制效果（合唱）
// ---------------------------------------------------------------------------

struct Chorus {
    desc: Descriptor,
    rate: f64,
    depth_ms: f64,
    delay_ms: f64,
    mix: f64,
    fs: f64,
    pos: usize,
    real_buf: Vec<Vec<f32>>,
    complex_buf: Vec<Vec<Complex32>>,
    t: f64,
}

impl Chorus {
    fn new(p: &Params, inputs: &[Option<Descriptor>], outputs: &[Option<Descriptor>]) -> Result<Self, String> {
        let ind = desc_at(inputs, 0)?;
        let desc = out_desc_at(outputs, 0)?;
        let rate = p.f("rate_hz", 0.6);
        let depth_ms = p.f("depth_ms", 2.5);
        let delay_ms = p.f("delay_ms", 8.0);
        let fs = ind.sample_rate;
        let len = (((delay_ms + depth_ms + 5.0) / 1000.0 * fs).ceil() as usize).max(8);
        let complex = desc.format == Format::Complex;
        Ok(Self {
            desc,
            rate,
            depth_ms,
            delay_ms,
            mix: p.f("mix", 0.4).clamp(0.0, 1.0),
            fs,
            pos: 0,
            real_buf: if complex { Vec::new() } else { vec![vec![0.0; len]; ind.channels] },
            complex_buf: if complex { vec![vec![Complex32::new(0.0, 0.0); len]; ind.channels] } else { Vec::new() },
            t: 0.0,
        })
    }
}

impl Processor for Chorus {
    fn process(&mut self, inputs: Vec<Option<Signal>>, ctx: &ProcessCtx) -> Result<Vec<Signal>, String> {
        let frames = ctx.frames_for(self.desc.sample_rate);
        let ch = self.desc.channels;
        let mut out = Signal::silence(&self.desc, frames);
        let src = inputs.first().and_then(|s| s.as_ref());
        let mix = self.mix;
        let fs = self.fs;
        let depth = self.depth_ms / 1000.0 * fs;
        let base = self.delay_ms / 1000.0 * fs;
        let rate = self.rate;
        match (&mut out.data, src.map(|s| &s.data)) {
            (Data::Real(v), Some(Data::Real(x))) => {
                for f in 0..frames {
                    let t = self.t + f as f64 / fs;
                    let lfo = 0.5 + 0.5 * (2.0 * PI * rate * t).sin();
                    let d = base + depth * lfo;
                    let di = d.floor() as usize;
                    let frac = d - di as f64;
                    for c in 0..ch {
                        let i = f * ch + c;
                        let dry = x.get(i).copied().unwrap_or(0.0);
                        let buf = &mut self.real_buf[c];
                        let len = buf.len();
                        buf[self.pos % len] = dry;
                        let p0 = (self.pos + len * 4 - di) % len;
                        let p1 = (p0 + len - 1) % len;
                        let wet = buf[p0] as f64 * (1.0 - frac) + buf[p1] as f64 * frac;
                        v[i] = (dry as f64 * (1.0 - mix) + wet * mix) as f32;
                    }
                    self.pos += 1;
                }
            }
            (Data::Complex(v), Some(Data::Complex(x))) => {
                for f in 0..frames {
                    let t = self.t + f as f64 / fs;
                    let lfo = 0.5 + 0.5 * (2.0 * PI * rate * t).sin();
                    let d = base + depth * lfo;
                    let di = d.floor() as usize;
                    let frac = d - di as f64;
                    for c in 0..ch {
                        let i = f * ch + c;
                        let dry = x.get(i).copied().unwrap_or(Complex32::new(0.0, 0.0));
                        let buf = &mut self.complex_buf[c];
                        let len = buf.len();
                        buf[self.pos % len] = dry;
                        let p0 = (self.pos + len * 4 - di) % len;
                        let p1 = (p0 + len - 1) % len;
                        let a = buf[p0];
                        let b = buf[p1];
                        let wr = a.re as f64 * (1.0 - frac) + b.re as f64 * frac;
                        let wi = a.im as f64 * (1.0 - frac) + b.im as f64 * frac;
                        v[i] = Complex32::new(
                            (dry.re as f64 * (1.0 - mix) + wr * mix) as f32,
                            (dry.im as f64 * (1.0 - mix) + wi * mix) as f32,
                        );
                    }
                    self.pos += 1;
                }
            }
            _ => {}
        }
        self.t += frames as f64 / fs;
        Ok(vec![out])
    }

    fn set_param(&mut self, key: &str, value: f64) {
        if key == "rate_hz" {
            self.rate = value;
        }
    }
}

// ---------------------------------------------------------------------------
// 图形均衡器
// ---------------------------------------------------------------------------

struct GraphicEq {
    desc: Descriptor,
    /// [channel][component][band]
    filters: Vec<Vec<Vec<Biquad>>>,
}

impl GraphicEq {
    fn new(p: &Params, inputs: &[Option<Descriptor>], outputs: &[Option<Descriptor>]) -> Result<Self, String> {
        let ind = desc_at(inputs, 0)?;
        let desc = out_desc_at(outputs, 0)?;
        let freqs = [60.0, 250.0, 1000.0, 4000.0, 12000.0];
        let gains = [p.f("eq1", 0.0), p.f("eq2", 0.0), p.f("eq3", 0.0), p.f("eq4", 0.0), p.f("eq5", 0.0)];
        let mut filters = Vec::new();
        for _ in 0..desc.channels {
            let mut comps = Vec::new();
            for _ in 0..2 {
                let mut bands = Vec::new();
                for (f, g) in freqs.iter().zip(gains.iter()) {
                    bands.push(Biquad::design(BiquadKind::Peak, ind.sample_rate, *f, 1.0, *g));
                }
                comps.push(bands);
            }
            filters.push(comps);
        }
        Ok(Self { desc, filters })
    }
}

impl Processor for GraphicEq {
    fn process(&mut self, inputs: Vec<Option<Signal>>, ctx: &ProcessCtx) -> Result<Vec<Signal>, String> {
        let frames = ctx.frames_for(self.desc.sample_rate);
        let ch = self.desc.channels;
        let mut out = Signal::silence(&self.desc, frames);
        let src = inputs.first().and_then(|s| s.as_ref());
        let complex = self.desc.format == Format::Complex;
        for f in 0..frames {
            for c in 0..ch {
                let i = f * ch + c;
                if complex {
                    let z = match src.map(|s| &s.data) {
                        Some(Data::Complex(x)) => x.get(i).copied().unwrap_or(Complex32::new(0.0, 0.0)),
                        _ => Complex32::new(0.0, 0.0),
                    };
                    let (mut re, mut im) = (z.re as f64, z.im as f64);
                    for band in 0..self.filters[c][0].len() {
                        re = self.filters[c][0][band].process(re);
                        im = self.filters[c][1][band].process(im);
                    }
                    if let Data::Complex(v) = &mut out.data {
                        v[i] = Complex32::new(re as f32, im as f32);
                    }
                } else {
                    let x = match src.map(|s| &s.data) {
                        Some(Data::Real(x)) => x.get(i).copied().unwrap_or(0.0),
                        Some(Data::Complex(x)) => x.get(i).map(|z| z.re).unwrap_or(0.0),
                        _ => 0.0,
                    } as f64;
                    let mut y = x;
                    for band in 0..self.filters[c][0].len() {
                        y = self.filters[c][0][band].process(y);
                    }
                    if let Data::Real(v) = &mut out.data {
                        v[i] = y as f32;
                    }
                }
            }
        }
        Ok(vec![out])
    }
}

// ---------------------------------------------------------------------------
// 速率转换（结构性）：任意比例重采样，线性或加窗 sinc-16
// ---------------------------------------------------------------------------

struct RateConvert {
    desc: Descriptor,
    in_rate: f64,
    step: f64,
    pos: f64,
    sinc: bool,
    channels: usize,
    complex: bool,
    real_hist: Vec<Vec<f32>>,
    complex_hist: Vec<Vec<Complex32>>,
}

impl RateConvert {
    fn new(p: &Params, inputs: &[Option<Descriptor>], outputs: &[Option<Descriptor>]) -> Result<Self, String> {
        let ind = desc_at(inputs, 0)?;
        let desc = out_desc_at(outputs, 0)?;
        let ch = desc.channels;
        let complex = desc.format == Format::Complex;
        Ok(Self {
            in_rate: ind.sample_rate,
            step: ind.sample_rate / desc.sample_rate.max(1.0),
            pos: 0.0,
            sinc: p.s("quality", "sinc") == "sinc",
            channels: ch,
            complex,
            real_hist: if complex { Vec::new() } else { vec![Vec::new(); ch] },
            complex_hist: if complex { vec![Vec::new(); ch] } else { Vec::new() },
            desc,
        })
    }
}

const SINC_HALF: isize = 8;

#[inline]
fn sinc_kernel(t: f64) -> f64 {
    if t.abs() < 1e-12 {
        return 1.0;
    }
    if t.abs() >= SINC_HALF as f64 {
        return 0.0;
    }
    let x = PI * t;
    let sinc = x.sin() / x;
    // Blackman 窗，支撑 [-8, 8]
    let u = t / SINC_HALF as f64;
    let w = 0.42 + 0.5 * (PI * u).cos() + 0.08 * (2.0 * PI * u).cos();
    sinc * w
}

impl Processor for RateConvert {
    fn process(&mut self, inputs: Vec<Option<Signal>>, ctx: &ProcessCtx) -> Result<Vec<Signal>, String> {
        let frames_in = ctx.frames_for(self.in_rate);
        let frames_out = ctx.frames_for(self.desc.sample_rate);
        let ch = self.channels;
        let src = inputs.first().and_then(|s| s.as_ref());

        // 先追加本片输入
        if self.complex {
            for c in 0..ch {
                let h = &mut self.complex_hist[c];
                match src.map(|s| &s.data) {
                    Some(Data::Complex(x)) => {
                        for f in 0..frames_in {
                            h.push(x.get(f * ch + c).copied().unwrap_or(Complex32::new(0.0, 0.0)));
                        }
                    }
                    _ => h.extend(std::iter::repeat(Complex32::new(0.0, 0.0)).take(frames_in)),
                }
            }
        } else {
            for c in 0..ch {
                let h = &mut self.real_hist[c];
                match src.map(|s| &s.data) {
                    Some(Data::Real(x)) => {
                        for f in 0..frames_in {
                            h.push(x.get(f * ch + c).copied().unwrap_or(0.0));
                        }
                    }
                    _ => h.extend(std::iter::repeat(0.0f32).take(frames_in)),
                }
            }
        }

        let guard: f64 = if self.sinc { SINC_HALF as f64 + 1.0 } else { 1.0 };
        let mut out = Signal::silence(&self.desc, frames_out);
        let mut pos = self.pos;
        let hist_len = if self.complex { self.complex_hist[0].len() } else { self.real_hist[0].len() };

        for f in 0..frames_out {
            if pos + guard <= hist_len as f64 {
                let idx = pos.floor() as isize;
                let frac = pos - idx as f64;
                for c in 0..ch {
                    if self.complex {
                        let h = &self.complex_hist[c];
                        let (mut re, mut im) = (0.0f64, 0.0f64);
                        if self.sinc {
                            let mut wsum = 0.0f64;
                            for k in -(SINC_HALF - 1)..=SINC_HALF {
                                let j = idx + k;
                                let (w, jj) = if j < 0 {
                                    let w = sinc_kernel(pos - j as f64);
                                    (w, 0usize)
                                } else {
                                    let w = sinc_kernel(pos - j as f64);
                                    (w, j as usize)
                                };
                                if let Some(z) = h.get(jj) {
                                    re += z.re as f64 * w;
                                    im += z.im as f64 * w;
                                    wsum += w;
                                }
                            }
                            if wsum.abs() > 1e-9 {
                                re /= wsum;
                                im /= wsum;
                            }
                        } else {
                            let s0 = h.get(idx.max(0) as usize).copied().unwrap_or(Complex32::new(0.0, 0.0));
                            let s1 = h.get((idx + 1).max(0) as usize).copied().unwrap_or(Complex32::new(0.0, 0.0));
                            re = s0.re as f64 * (1.0 - frac) + s1.re as f64 * frac;
                            im = s0.im as f64 * (1.0 - frac) + s1.im as f64 * frac;
                        }
                        if let Data::Complex(v) = &mut out.data {
                            v[f * ch + c] = Complex32::new(re as f32, im as f32);
                        }
                    } else {
                        let h = &self.real_hist[c];
                        let y = if self.sinc {
                            let mut acc = 0.0f64;
                            let mut wsum = 0.0f64;
                            for k in -(SINC_HALF - 1)..=SINC_HALF {
                                let j = idx + k;
                                let w = sinc_kernel(pos - j as f64);
                                if let Some(&s) = h.get(j.max(0) as usize) {
                                    acc += s as f64 * w;
                                    wsum += w;
                                }
                            }
                            if wsum.abs() > 1e-9 { acc / wsum } else { 0.0 }
                        } else {
                            let s0 = h.get(idx.max(0) as usize).copied().unwrap_or(0.0) as f64;
                            let s1 = h.get((idx + 1).max(0) as usize).copied().unwrap_or(0.0) as f64;
                            s0 * (1.0 - frac) + s1 * frac
                        };
                        if let Data::Real(v) = &mut out.data {
                            v[f * ch + c] = y as f32;
                        }
                    }
                }
            }
            pos += self.step;
        }
        self.pos = pos;
        Ok(vec![out])
    }
}
