//! 多波形合成节点：4 路输入 → 1 路输出。
//! 支持逐样本相加 / 相乘 / 错时叠加 / 最大值 / 最小值，以及基于 STFT / WOLA 的 FFT 频域合成。

use super::dsp::*;
use super::*;
use rustfft::FftPlanner;
use std::collections::VecDeque;
use std::f64::consts::PI;
use std::sync::Arc;

const N_IN: usize = 4;

pub fn create(
    _node: &Node,
    p: &Params,
    inputs: &[Option<Descriptor>],
    outputs: &[Option<Descriptor>],
) -> Result<Box<dyn Processor>, String> {
    Ok(Box::new(WaveCombine::new(p, inputs, outputs)?))
}

struct WaveCombine {
    desc: Descriptor,
    ch: usize,
    mode: String,
    gains: [f64; N_IN],
    fft_mode: String,
    fft: Arc<dyn rustfft::Fft<f32>>,
    ifft: Arc<dyn rustfft::Fft<f32>>,
    win: Vec<f32>,
    master: f64,
    limit_mode: String,
    /// 每路每通道的错时延迟线；长度为 0 时压入即弹出，直接透传当前采样。
    delay_lines: Vec<Vec<VecDeque<Complex32>>>,
    /// FFT 合成状态：各路各通道的滑动窗输入队列、重叠相加累加器与输出 FIFO。
    pending: Vec<Vec<VecDeque<Complex32>>>,
    acc_re: Vec<Vec<f64>>,
    acc_im: Vec<Vec<f64>>,
    wsum: Vec<f64>,
    emitted: usize,
    frame_global: usize,
    fifo: Vec<VecDeque<Complex32>>,
}

impl WaveCombine {
    fn new(
        p: &Params,
        _inputs: &[Option<Descriptor>],
        outputs: &[Option<Descriptor>],
    ) -> Result<Self, String> {
        let desc = out_desc_at(outputs, 0)?;
        let ch = desc.channels.max(1);
        let fs = desc.sample_rate;
        let mode = p.s("mode", "sum");
        let gains = [
            p.f("gain1", 1.0),
            p.f("gain2", 1.0),
            p.f("gain3", 1.0),
            p.f("gain4", 1.0),
        ];
        let step = (p.f("overlay_ms", 0.0).max(0.0) / 1000.0 * fs).round().max(0.0) as usize;
        let mut delay_lines = Vec::with_capacity(N_IN);
        for r in 0..N_IN {
            let d = step * r;
            delay_lines.push(
                (0..ch)
                    .map(|_| VecDeque::from(vec![Complex32::new(0.0, 0.0); d]))
                    .collect(),
            );
        }

        let raw_n = p.i("fft_size", 1024).clamp(256, 8192) as usize;
        let n = 1usize << ((raw_n as f64).log2().round() as u32).clamp(8, 13);
        let mut planner = FftPlanner::<f32>::new();
        let fft = planner.plan_fft_forward(n);
        let ifft = planner.plan_fft_inverse(n);
        let win: Vec<f32> = (0..n)
            .map(|i| (0.5 - 0.5 * (2.0 * PI * i as f64 / n as f64).cos()) as f32)
            .collect();

        Ok(Self {
            desc,
            ch,
            mode,
            gains,
            fft_mode: p.s("fft_mode", "complex"),
            fft,
            ifft,
            win,
            master: db_to_lin(p.f("master_db", 0.0)),
            limit_mode: p.s("limit_mode", "none"),
            delay_lines,
            pending: vec![vec![VecDeque::new(); ch]; N_IN],
            acc_re: vec![Vec::new(); ch],
            acc_im: vec![Vec::new(); ch],
            wsum: Vec::new(),
            emitted: 0,
            frame_global: 0,
            fifo: vec![VecDeque::new(); ch],
        })
    }

    /// 取各路延迟后的交织采样；未连接路为零，返回每路是否实际有输入。
    fn delayed_inputs(&mut self, inputs: &[Option<Signal>], frames: usize) -> (Vec<Vec<Complex32>>, [bool; N_IN]) {
        let ch = self.ch;
        let count = frames * ch;
        let mut active = [false; N_IN];
        let mut out = Vec::with_capacity(N_IN);
        for r in 0..N_IN {
            let sig = inputs.get(r).and_then(|s| s.as_ref());
            active[r] = sig.map(|s| !matches!(s.data, Data::Silent)).unwrap_or(false);
            let mut v = Vec::with_capacity(count);
            match sig.map(|s| &s.data) {
                Some(Data::Real(x)) => {
                    for i in 0..count {
                        let s = Complex32::new(x.get(i).copied().unwrap_or(0.0), 0.0);
                        v.push(self.push_delay(r, i % ch, s));
                    }
                }
                Some(Data::Complex(x)) => {
                    for i in 0..count {
                        let s = x.get(i).copied().unwrap_or(Complex32::new(0.0, 0.0));
                        v.push(self.push_delay(r, i % ch, s));
                    }
                }
                _ => {
                    for i in 0..count {
                        v.push(self.push_delay(r, i % ch, Complex32::new(0.0, 0.0)));
                    }
                }
            }
            out.push(v);
        }
        (out, active)
    }

    fn push_delay(&mut self, r: usize, c: usize, sample: Complex32) -> Complex32 {
        let line = &mut self.delay_lines[r][c];
        line.push_back(sample);
        line.pop_front().unwrap_or(sample)
    }

    fn finish_sample(&self, v: &mut Complex32, peak: f32) {
        let m = self.master;
        let mut re = v.re as f64 * m;
        let mut im = v.im as f64 * m;
        if self.limit_mode == "normalize" && peak > 1e-6 {
            let k = 1.0 / peak as f64;
            re *= k;
            im *= k;
        } else if self.limit_mode == "clip" {
            re = re.clamp(-1.0, 1.0);
            im = im.clamp(-1.0, 1.0);
        }
        *v = Complex32::new(re as f32, im as f32);
    }

    fn write_out(&self, samples: &[Complex32], frames: usize) -> Signal {
        let mut out = Signal::silence(&self.desc, frames);
        let peak = if self.limit_mode == "normalize" {
            samples
                .iter()
                .map(|z| z.re.abs().max(z.im.abs()))
                .fold(0.0f32, f32::max)
                * self.master as f32
        } else {
            0.0
        };
        match &mut out.data {
            Data::Real(v) => {
                for (i, dst) in v.iter_mut().enumerate() {
                    let mut z = samples.get(i).copied().unwrap_or_default();
                    self.finish_sample(&mut z, peak);
                    *dst = z.re;
                }
            }
            Data::Complex(v) => {
                for (i, dst) in v.iter_mut().enumerate() {
                    let mut z = samples.get(i).copied().unwrap_or_default();
                    self.finish_sample(&mut z, peak);
                    *dst = z;
                }
            }
            _ => {}
        }
        out
    }

    fn process_time(&self, delayed: &[Vec<Complex32>], active: &[bool; N_IN], frames: usize) -> Signal {
        let count = frames * self.ch;
        let mut acc = vec![Complex32::new(0.0, 0.0); count];
        match self.mode.as_str() {
            "product" => {
                for i in 0..count {
                    acc[i] = Complex32::new(1.0, 0.0);
                }
                for (r, v) in delayed.iter().enumerate().take(N_IN) {
                    if !active[r] {
                        continue;
                    }
                    let g = self.gains[r] as f32;
                    for i in 0..count {
                        acc[i] *= Complex32::new(v[i].re * g, v[i].im * g);
                    }
                }
            }
            "max" | "min" => {
                let mut init = false;
                for (r, v) in delayed.iter().enumerate().take(N_IN) {
                    if !active[r] {
                        continue;
                    }
                    let g = self.gains[r] as f32;
                    if !init {
                        for i in 0..count {
                            acc[i] = Complex32::new(v[i].re * g, v[i].im * g);
                        }
                        init = true;
                    } else if self.mode == "max" {
                        for i in 0..count {
                            acc[i].re = acc[i].re.max(v[i].re * g);
                            acc[i].im = acc[i].im.max(v[i].im * g);
                        }
                    } else {
                        for i in 0..count {
                            acc[i].re = acc[i].re.min(v[i].re * g);
                            acc[i].im = acc[i].im.min(v[i].im * g);
                        }
                    }
                }
            }
            _ => {
                // sum / overlay：叠加模式已在 delayed_inputs 中按路错时
                for (r, v) in delayed.iter().enumerate().take(N_IN) {
                    if !active[r] {
                        continue;
                    }
                    let g = self.gains[r] as f32;
                    for i in 0..count {
                        acc[i].re += v[i].re * g;
                        acc[i].im += v[i].im * g;
                    }
                }
            }
        }
        self.write_out(&acc, frames)
    }

    fn process_fft(
        &mut self,
        delayed: &[Vec<Complex32>],
        active: &[bool; N_IN],
        frames: usize,
    ) -> Signal {
        let ch = self.ch;
        let n = self.win.len();
        let hop = (n / 2).max(1);
        for (r, v) in delayed.iter().enumerate().take(N_IN) {
            for (i, &z) in v.iter().enumerate() {
                self.pending[r][i % ch].push_back(z);
            }
        }
        while self.pending[0][0].len() >= n {
            let mut spectra = vec![vec![vec![Complex32::new(0.0, 0.0); n]; ch]; N_IN];
            for c in 0..ch {
                for r in 0..N_IN {
                    let mut buf: Vec<Complex32> = self.pending[r][c]
                        .iter()
                        .take(n)
                        .enumerate()
                        .map(|(i, &s)| s * self.win[i])
                        .collect();
                    self.fft.process(&mut buf);
                    spectra[r][c] = buf;
                }
            }
            for r in 0..N_IN {
                for c in 0..ch {
                    self.pending[r][c].drain(0..hop);
                }
            }
            let start = self.frame_global * hop;
            let end = start + n;
            if self.acc_re[0].len() < end {
                for c in 0..ch {
                    self.acc_re[c].resize(end, 0.0);
                    self.acc_im[c].resize(end, 0.0);
                }
                self.wsum.resize(end, 0.0);
            }
            for c in 0..ch {
                let mut y = vec![Complex32::new(0.0, 0.0); n];
                for k in 0..n {
                    match self.fft_mode.as_str() {
                        "mag_max" => {
                            let mut best = None;
                            for r in 0..N_IN {
                                if !active[r] {
                                    continue;
                                }
                                let z = spectra[r][c][k] * self.gains[r] as f32;
                                let mag = z.norm_sqr();
                                if best.map(|(m, _)| mag > m).unwrap_or(true) {
                                    best = Some((mag, z));
                                }
                            }
                            if let Some((_, z)) = best {
                                y[k] = z;
                            }
                        }
                        "mag_sum" => {
                            let mut mag = 0.0f32;
                            let mut ref_z = Complex32::new(0.0, 0.0);
                            let mut ref_mag = -1.0f32;
                            for r in 0..N_IN {
                                if !active[r] {
                                    continue;
                                }
                                let z = spectra[r][c][k] * self.gains[r] as f32;
                                let m = z.norm();
                                mag += m;
                                if m > ref_mag {
                                    ref_mag = m;
                                    ref_z = z;
                                }
                            }
                            if ref_mag > 1e-9 {
                                let unit = ref_z / ref_mag;
                                y[k] = unit * mag;
                            }
                        }
                        _ => {
                            for r in 0..N_IN {
                                if active[r] {
                                    y[k] += spectra[r][c][k] * self.gains[r] as f32;
                                }
                            }
                        }
                    }
                }
                self.ifft.process(&mut y);
                for i in 0..n {
                    let w = self.win[i];
                    self.acc_re[c][start + i] += y[i].re as f64 * w as f64;
                    self.acc_im[c][start + i] += y[i].im as f64 * w as f64;
                    self.wsum[start + i] += w as f64 * w as f64;
                }
            }
            let new_end = ((self.frame_global + 1) * hop).min(self.acc_re[0].len());
            let inv_n = 1.0 / n as f64;
            for m in self.emitted..new_end {
                let ws = self.wsum[m];
                let norm = if ws > 1e-6 { inv_n / ws } else { 0.0 };
                for c in 0..ch {
                    self.fifo[c].push_back(Complex32::new(
                        (self.acc_re[c][m] * norm) as f32,
                        (self.acc_im[c][m] * norm) as f32,
                    ));
                }
            }
            self.emitted = self.emitted.max(new_end);
            self.frame_global += 1;
        }
        let mut samples = Vec::with_capacity(frames * ch);
        for _ in 0..frames {
            for c in 0..ch {
                samples.push(self.fifo[c].pop_front().unwrap_or_default());
            }
        }
        self.write_out(&samples, frames)
    }
}

impl Processor for WaveCombine {
    fn process(&mut self, inputs: Vec<Option<Signal>>, ctx: &ProcessCtx) -> Result<Vec<Signal>, String> {
        let frames = ctx.frames_for(self.desc.sample_rate);
        let (delayed, active) = self.delayed_inputs(&inputs, frames);
        let out = if self.mode == "fft_synth" {
            self.process_fft(&delayed, &active, frames)
        } else {
            self.process_time(&delayed, &active, frames)
        };
        Ok(vec![out])
    }

    fn set_param(&mut self, key: &str, value: f64) {
        match key {
            "master_db" => self.master = db_to_lin(value),
            "gain1" => self.gains[0] = value,
            "gain2" => self.gains[1] = value,
            "gain3" => self.gains[2] = value,
            "gain4" => self.gains[3] = value,
            _ => {}
        }
    }
}
