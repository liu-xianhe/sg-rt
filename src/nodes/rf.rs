//! 射频包：NCO 频移、模拟调制与解调、AGC、Barker-13 相关器、脉冲成形。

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
        "nco" => Ok(Box::new(Nco::new(p, inputs, outputs)?)),
        "analog_modem" => Ok(Box::new(AnalogModem::new(p, inputs, outputs)?)),
        "agc" => Ok(Box::new(Agc::new(p, inputs, outputs)?)),
        "correlator" => Ok(Box::new(Correlator::new(p, inputs, outputs)?)),
        "pulse_shaper" => Ok(Box::new(PulseShaper::new(p, inputs, outputs)?)),
        other => Err(format!("未知射频节点：{other}")),
    }
}

// ---------------------------------------------------------------------------
// NCO 频移混频器
// ---------------------------------------------------------------------------

struct Nco {
    desc: Descriptor,
    freq: f64,
    phase0: f64,
    amp: f64,
    real_mix: bool,
    fs: f64,
    index: u64,
}

impl Nco {
    fn new(p: &Params, inputs: &[Option<Descriptor>], outputs: &[Option<Descriptor>]) -> Result<Self, String> {
        let ind = desc_at(inputs, 0)?;
        let desc = out_desc_at(outputs, 0)?;
        Ok(Self {
            desc,
            freq: p.f("freq_hz", 100000.0),
            phase0: p.f("phase_deg", 0.0) * PI / 180.0,
            amp: p.f("amp", 1.0),
            real_mix: p.s("mode", "complex") == "real",
            fs: ind.sample_rate,
            index: 0,
        })
    }
}

impl Processor for Nco {
    fn process(&mut self, inputs: Vec<Option<Signal>>, ctx: &ProcessCtx) -> Result<Vec<Signal>, String> {
        let frames = ctx.frames_for(self.desc.sample_rate);
        let ch = self.desc.channels;
        let mut out = Signal::silence(&self.desc, frames);
        let src = inputs.first().and_then(|s| s.as_ref());
        for f in 0..frames {
            let w = self.phase0 - 2.0 * PI * self.freq * (self.index + f as u64) as f64 / self.fs;
            let osc = if self.real_mix {
                Complex32::new((self.amp * w.cos()) as f32, 0.0)
            } else {
                Complex32::new((self.amp * w.cos()) as f32, (self.amp * w.sin()) as f32)
            };
            for c in 0..ch {
                let i = f * ch + c;
                let x = match src.map(|s| &s.data) {
                    Some(Data::Complex(v)) => v.get(i).copied().unwrap_or(Complex32::new(0.0, 0.0)),
                    Some(Data::Real(v)) => Complex32::new(v.get(i).copied().unwrap_or(0.0), 0.0),
                    _ => Complex32::new(0.0, 0.0),
                };
                if let Data::Complex(v) = &mut out.data {
                    v[i] = x * osc;
                }
            }
        }
        self.index += frames as u64;
        Ok(vec![out])
    }

    fn set_param(&mut self, key: &str, value: f64) {
        if key == "freq_hz" {
            self.freq = value;
        }
    }
}

// ---------------------------------------------------------------------------
// 模拟调制与解调（AM / DSB-SC / FM / PM）
// ---------------------------------------------------------------------------

struct AnalogModem {
    desc: Descriptor,
    channels: usize,
    demod: bool,
    mode: String,
    carrier: f64,
    mod_index: f64,
    deviation: f64,
    fs: f64,
    lpf: f64,
    index: u64,
    fm_integ: f64,
    lpf_state: Vec<f64>,
    last_z: Vec<Complex32>,
    phi_acc: Vec<f64>,
}

impl AnalogModem {
    fn new(p: &Params, inputs: &[Option<Descriptor>], outputs: &[Option<Descriptor>]) -> Result<Self, String> {
        let ind = desc_at(inputs, 0)?;
        let desc = out_desc_at(outputs, 0)?;
        let bw = p.f("bandwidth_hz", 5000.0).max(1.0);
        Ok(Self {
            desc,
            channels: ind.channels,
            demod: p.s("direction", "mod") == "demod",
            mode: p.s("mode", "am"),
            carrier: p.f("carrier_hz", 10000.0),
            mod_index: p.f("mod_index", 0.5),
            deviation: p.f("deviation_hz", 3000.0).max(0.0),
            fs: ind.sample_rate,
            lpf: smooth_coeff(1000.0 / bw.max(1.0) * 0.1591549, ind.sample_rate),
            index: 0,
            fm_integ: 0.0,
            lpf_state: vec![0.0; ind.channels],
            last_z: vec![Complex32::new(1.0, 0.0); ind.channels],
            phi_acc: vec![0.0; ind.channels],
        })
    }
}

impl Processor for AnalogModem {
    fn process(&mut self, inputs: Vec<Option<Signal>>, ctx: &ProcessCtx) -> Result<Vec<Signal>, String> {
        let frames = ctx.frames_for(self.desc.sample_rate);
        let ch = self.channels;
        let mut out = Signal::silence(&self.desc, frames);
        let src = inputs.first().and_then(|s| s.as_ref());
        let fs = self.fs;
        let wc_step = 2.0 * PI * self.carrier / fs;
        let dev_step = 2.0 * PI * self.deviation / fs;
        let m = self.mod_index;
        let lpf = self.lpf;

        if !self.demod {
            for f in 0..frames {
                let n = (self.index + f as u64) as f64;
                let theta = wc_step * n;
                // 调制信号：取输入的第 0 通道（多通道时各通道独立处理更复杂，这里按通道循环）
                for c in 0..ch {
                    let i = f * ch + c;
                    let x = match src.map(|s| &s.data) {
                        Some(Data::Real(v)) => v.get(i).copied().unwrap_or(0.0) as f64,
                        Some(Data::Complex(v)) => v.get(i).map(|z| z.re).unwrap_or(0.0) as f64,
                        _ => 0.0,
                    };
                    let y = match self.mode.as_str() {
                        "am" => (1.0 + m * x) * theta.cos(),
                        "dsb" => x * theta.cos(),
                        "fm" => {
                            // 用全局 fm_integ 只对第 0 通道；多通道时近似共用
                            let phase = theta + dev_step * self.fm_integ;
                            phase.cos()
                        }
                        "pm" => (theta + m * x).cos(),
                        _ => 0.0,
                    };
                    if let Data::Real(v) = &mut out.data {
                        v[i] = y as f32;
                    }
                }
                // FM 积分器：仅累加第 0 通道
                if self.mode == "fm" {
                    let x0 = match src.map(|s| &s.data) {
                        Some(Data::Real(v)) => v.get(f * ch).copied().unwrap_or(0.0) as f64,
                        Some(Data::Complex(v)) => v.get(f * ch).map(|z| z.re).unwrap_or(0.0) as f64,
                        _ => 0.0,
                    };
                    self.fm_integ += x0;
                }
            }
            self.index += frames as u64;
            return Ok(vec![out]);
        }

        // 解调
        if (self.mode == "fm" || self.mode == "pm") && matches!(src.map(|s| &s.data), Some(Data::Real(_)) | None) {
            return Err("FM / PM 解调需要复数输入（I/Q）".into());
        }
        for f in 0..frames {
            let n = (self.index + f as u64) as f64;
            let theta = wc_step * n;
            for c in 0..ch {
                let i = f * ch + c;
                let z = match src.map(|s| &s.data) {
                    Some(Data::Complex(v)) => v.get(i).copied().unwrap_or(Complex32::new(0.0, 0.0)),
                    Some(Data::Real(v)) => Complex32::new(v.get(i).copied().unwrap_or(0.0), 0.0),
                    _ => Complex32::new(0.0, 0.0),
                };
                let raw = match self.mode.as_str() {
                    "am" => z.norm() as f64,
                    "dsb" => (z.re as f64) * (2.0 * theta).cos(),
                    "fm" => {
                        let prod = z * self.last_z[c].conj();
                        let dphi = prod.arg() as f64;
                        self.last_z[c] = z;
                        dphi * fs / (2.0 * PI * self.deviation.max(1e-6))
                    }
                    "pm" => {
                        let prod = z * self.last_z[c].conj();
                        self.last_z[c] = z;
                        self.phi_acc[c] += prod.arg() as f64;
                        self.phi_acc[c] / m.max(1e-6)
                    }
                    _ => 0.0,
                };
                self.lpf_state[c] += lpf * (raw - self.lpf_state[c]);
                let mut y = self.lpf_state[c];
                if self.mode == "am" {
                    y = (y - 1.0) / m.max(1e-6);
                }
                if let Data::Real(v) = &mut out.data {
                    v[i] = y as f32;
                }
            }
        }
        self.index += frames as u64;
        Ok(vec![out])
    }

    fn set_param(&mut self, key: &str, value: f64) {
        if key == "carrier_hz" {
            self.carrier = value;
        }
    }
}

// ---------------------------------------------------------------------------
// AGC
// ---------------------------------------------------------------------------

struct Agc {
    desc: Descriptor,
    target: f64,
    attack: f64,
    release: f64,
    max_gain: f64,
    gain: f64,
}

impl Agc {
    fn new(p: &Params, inputs: &[Option<Descriptor>], outputs: &[Option<Descriptor>]) -> Result<Self, String> {
        let ind = desc_at(inputs, 0)?;
        let desc = out_desc_at(outputs, 0)?;
        Ok(Self {
            desc,
            target: db_to_lin(p.f("target_db", -12.0)),
            attack: smooth_coeff(p.f("attack_ms", 10.0), ind.sample_rate),
            release: smooth_coeff(p.f("release_ms", 200.0), ind.sample_rate),
            max_gain: db_to_lin(p.f("max_gain_db", 40.0)),
            gain: 1.0,
        })
    }
}

impl Processor for Agc {
    fn process(&mut self, inputs: Vec<Option<Signal>>, ctx: &ProcessCtx) -> Result<Vec<Signal>, String> {
        let frames = ctx.frames_for(self.desc.sample_rate);
        let ch = self.desc.channels;
        let mut out = Signal::silence(&self.desc, frames);
        let Some(sig) = inputs.first().and_then(|s| s.as_ref()) else {
            return Ok(vec![out]);
        };
        let mut gains = vec![1.0f32; frames];
        for f in 0..frames {
            let peak = peak_of(&sig.data, f, ch);
            let desired = if peak > 1e-9 { (self.target / peak).min(self.max_gain) } else { self.max_gain };
            let coeff = if desired < self.gain { self.attack } else { self.release };
            self.gain += coeff * (desired - self.gain);
            gains[f] = self.gain.clamp(0.0, self.max_gain) as f32;
        }
        apply_gains(&mut out.data, &sig.data, frames, ch, &gains);
        Ok(vec![out])
    }

    fn set_param(&mut self, key: &str, value: f64) {
        if key == "target_db" {
            self.target = db_to_lin(value);
        }
    }
}

fn peak_of(data: &Data, frame: usize, channels: usize) -> f64 {
    let mut peak = 0.0f64;
    for c in 0..channels {
        let i = frame * channels + c;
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

fn apply_gains(out: &mut Data, src: &Data, frames: usize, channels: usize, gains: &[f32]) {
    match (out, src) {
        (Data::Real(o), Data::Real(x)) => {
            for f in 0..frames {
                let g = gains[f];
                for c in 0..channels {
                    let i = f * channels + c;
                    o[i] = x.get(i).copied().unwrap_or(0.0) * g;
                }
            }
        }
        (Data::Real(o), Data::Complex(x)) => {
            for f in 0..frames {
                let g = gains[f];
                for c in 0..channels {
                    let i = f * channels + c;
                    o[i] = x.get(i).map(|z| z.re).unwrap_or(0.0) * g;
                }
            }
        }
        (Data::Complex(o), Data::Complex(x)) => {
            for f in 0..frames {
                let g = gains[f];
                for c in 0..channels {
                    let i = f * channels + c;
                    let z = x.get(i).copied().unwrap_or(Complex32::new(0.0, 0.0));
                    o[i] = Complex32::new(z.re * g, z.im * g);
                }
            }
        }
        (Data::Complex(o), Data::Real(x)) => {
            for f in 0..frames {
                let g = gains[f];
                for c in 0..channels {
                    let i = f * channels + c;
                    o[i] = Complex32::new(x.get(i).copied().unwrap_or(0.0) * g, 0.0);
                }
            }
        }
        _ => {}
    }
}

// ---------------------------------------------------------------------------
// 相关器：Barker-13 滑动相关
// ---------------------------------------------------------------------------

const BARKER13: [f32; 13] = [1.0, 1.0, 1.0, 1.0, 1.0, -1.0, -1.0, 1.0, 1.0, -1.0, 1.0, -1.0, 1.0];

struct Correlator {
    desc: Descriptor,
    chip_len: usize,
    in_channels: usize,
    normalize: bool,
    template: Vec<f32>,
    hist: std::collections::VecDeque<Complex32>,
    last_real_only: bool,
}

impl Correlator {
    fn new(p: &Params, inputs: &[Option<Descriptor>], outputs: &[Option<Descriptor>]) -> Result<Self, String> {
        let ind = desc_at(inputs, 0)?;
        let desc = out_desc_at(outputs, 0)?;
        let chip_len = p.i("chip_len", 8).clamp(1, 4096) as usize;
        let mut template = Vec::with_capacity(13 * chip_len);
        for chip in BARKER13.iter() {
            for _ in 0..chip_len {
                template.push(*chip);
            }
        }
        let n = template.len();
        Ok(Self {
            desc,
            chip_len,
            in_channels: ind.channels,
            normalize: p.b("normalize", true),
            template,
            hist: std::collections::VecDeque::with_capacity(n + 1),
            last_real_only: ind.format == Format::Real,
        })
    }
}

impl Processor for Correlator {
    fn process(&mut self, inputs: Vec<Option<Signal>>, ctx: &ProcessCtx) -> Result<Vec<Signal>, String> {
        let frames = ctx.frames_for(self.desc.sample_rate);
        let mut out = Signal::silence(&self.desc, frames);
        let src = inputs.first().and_then(|s| s.as_ref());
        let l = self.template.len();
        let norm = if self.normalize { l as f64 } else { 1.0 };
        let in_ch = self.in_channels;
        let _ = self.chip_len;
        for f in 0..frames {
            let x = match src.map(|s| &s.data) {
                Some(Data::Complex(v)) => v.get(f * in_ch).copied().unwrap_or(Complex32::new(0.0, 0.0)),
                Some(Data::Real(v)) => Complex32::new(v.get(f * in_ch).copied().unwrap_or(0.0), 0.0),
                _ => Complex32::new(0.0, 0.0),
            };
            self.hist.push_back(x);
            while self.hist.len() > l {
                self.hist.pop_front();
            }
            let y = if self.hist.len() < l {
                0.0f32
            } else {
                let mut acc = Complex32::new(0.0, 0.0);
                for (k, &tpl) in self.template.iter().enumerate() {
                    let z = self.hist[k];
                    acc.re += z.re * tpl;
                    acc.im += z.im * tpl;
                }
                let v = if self.last_real_only { acc.re as f64 } else { (acc.re as f64).hypot(acc.im as f64) };
                (v / norm) as f32
            };
            if let Data::Real(v) = &mut out.data {
                v[f] = y;
            }
        }
        Ok(vec![out])
    }
}

// ---------------------------------------------------------------------------
// 脉冲成形滤波器（FIR，不改变速率）
// ---------------------------------------------------------------------------

struct PsState {
    buf: Vec<f32>,
    pos: usize,
}

impl PsState {
    fn new(n: usize) -> Self {
        Self { buf: vec![0.0; n.max(1)], pos: 0 }
    }
    #[inline]
    fn step(&mut self, x: f32, taps: &[f32]) -> f32 {
        let n = self.buf.len();
        self.buf[self.pos] = x;
        let mut acc = 0.0f64;
        for (k, t) in taps.iter().enumerate() {
            let idx = (self.pos + n - (k % n)) % n;
            acc += *t as f64 * self.buf[idx] as f64;
        }
        self.pos = (self.pos + 1) % n;
        acc as f32
    }
}

struct PulseShaper {
    desc: Descriptor,
    taps: Vec<f32>,
    states: Vec<[PsState; 2]>,
}

impl PulseShaper {
    fn new(p: &Params, inputs: &[Option<Descriptor>], outputs: &[Option<Descriptor>]) -> Result<Self, String> {
        let ind = desc_at(inputs, 0)?;
        let desc = out_desc_at(outputs, 0)?;
        let taps = design_pulse_shaper(
            &p.s("type", "raised_cosine"),
            ind.sample_rate,
            p.f("rolloff", 0.35),
            p.f("symbol_ms", 0.5),
        );
        let n = taps.len();
        let mut states = Vec::new();
        for _ in 0..desc.channels {
            states.push([PsState::new(n), PsState::new(n)]);
        }
        Ok(Self { desc, taps, states })
    }
}

impl Processor for PulseShaper {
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
}
