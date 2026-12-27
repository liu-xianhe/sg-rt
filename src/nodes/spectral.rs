//! 频域节点：FFT、IFFT（WOLA）、谱塑形、分析器。

use super::dsp::*;
use super::*;
use rustfft::FftPlanner;
use std::collections::VecDeque;
use std::sync::Arc;

pub fn create(
    node: &Node,
    p: &Params,
    inputs: &[Option<Descriptor>],
    outputs: &[Option<Descriptor>],
) -> Result<Box<dyn Processor>, String> {
    match node.ty.as_str() {
        "fft" => Ok(Box::new(FftNode::new(inputs, outputs)?)),
        "ifft" => Ok(Box::new(IfftNode::new(inputs, outputs)?)),
        "spectral_shaper" => Ok(Box::new(SpectralShaper::new(p, inputs, outputs)?)),
        "analyzer" => Ok(Box::new(AnalyzerNode::new(p, inputs, outputs)?)),
        other => Err(format!("未知频域节点：{other}")),
    }
}

// ---------------------------------------------------------------------------
// FFT：时域流 → 谱帧（任意片长；内部缓存，按 hop 输出 0..n 帧）
// ---------------------------------------------------------------------------

struct FftNode {
    desc: Descriptor,
    meta: SpectrumMeta,
    channels: usize,
    window: Vec<f32>,
    pending: Vec<Vec<Complex32>>,
    fft: Arc<dyn rustfft::Fft<f32>>,
}

impl FftNode {
    fn new(_inputs: &[Option<Descriptor>], outputs: &[Option<Descriptor>]) -> Result<Self, String> {
        let desc = out_desc_at(outputs, 0)?;
        let meta = desc.spectrum.clone().ok_or("FFT 输出缺少谱帧参数")?;
        let plan = FftPlanner::<f32>::new().plan_fft_forward(meta.fft_size);
        Ok(Self {
            channels: desc.channels,
            window: window_fn(&meta.window, meta.fft_size),
            pending: vec![Vec::new(); desc.channels],
            fft: plan,
            meta,
            desc,
        })
    }
}

impl Processor for FftNode {
    fn process(&mut self, inputs: Vec<Option<Signal>>, ctx: &ProcessCtx) -> Result<Vec<Signal>, String> {
        let frames = ctx.frames_for(self.desc.sample_rate);
        let ch = self.channels;
        let n = self.meta.fft_size;
        let hop = self.meta.hop.max(1);
        let src = inputs.first().and_then(|s| s.as_ref());
        // 追加输入（实数按虚部 0，复数直接取；缺输入补零）
        for c in 0..ch {
            let pend = &mut self.pending[c];
            match src.map(|s| &s.data) {
                Some(Data::Complex(v)) => {
                    for f in 0..frames {
                        pend.push(v.get(f * ch + c).copied().unwrap_or(Complex32::new(0.0, 0.0)));
                    }
                }
                Some(Data::Real(v)) => {
                    for f in 0..frames {
                        pend.push(Complex32::new(v.get(f * ch + c).copied().unwrap_or(0.0), 0.0));
                    }
                }
                _ => pend.extend(std::iter::repeat(Complex32::new(0.0, 0.0)).take(frames)),
            }
        }
        // 产出所有可用的谱帧
        let mut out_frames: Vec<Vec<Complex32>> = Vec::new();
        loop {
            if self.pending[0].len() < n {
                break;
            }
            let mut frame = vec![Complex32::new(0.0, 0.0); ch * n];
            for c in 0..ch {
                let mut buf: Vec<Complex32> = (0..n)
                    .map(|i| self.pending[c][i] * self.window[i])
                    .collect();
                self.fft.process(&mut buf);
                for (b, v) in buf.iter().enumerate() {
                    frame[c * n + b] = *v;
                }
            }
            out_frames.push(frame);
            for c in 0..ch {
                self.pending[c].drain(0..hop);
            }
        }
        Ok(vec![Signal {
            desc: self.desc.clone(),
            data: Data::Spectrum(out_frames),
        }])
    }
}

// ---------------------------------------------------------------------------
// IFFT：谱帧 → 时域流（加权重叠相加，按输入输出帧数由 FIFO 供给）
// ---------------------------------------------------------------------------

struct IfftNode {
    desc: Descriptor,
    meta: SpectrumMeta,
    channels: usize,
    complex_out: bool,
    window: Vec<f32>,
    ifft: Arc<dyn rustfft::Fft<f32>>,
    acc_re: Vec<Vec<f32>>,
    acc_im: Vec<Vec<f32>>,
    wsum: Vec<f32>,
    frame_global: usize,
    emitted: usize,
    fifo_re: Vec<VecDeque<f32>>,
    fifo_im: Vec<VecDeque<f32>>,
}

impl IfftNode {
    fn new(inputs: &[Option<Descriptor>], outputs: &[Option<Descriptor>]) -> Result<Self, String> {
        let ind = desc_at(inputs, 0)?;
        let desc = out_desc_at(outputs, 0)?;
        let meta = ind.spectrum.clone().ok_or("IFFT 输入缺少谱帧参数")?;
        let plan = FftPlanner::<f32>::new().plan_fft_inverse(meta.fft_size);
        let ch = desc.channels;
        Ok(Self {
            complex_out: desc.format == Format::Complex,
            window: window_fn(&meta.window, meta.fft_size),
            ifft: plan,
            channels: ch,
            acc_re: vec![Vec::new(); ch],
            acc_im: vec![Vec::new(); ch],
            wsum: Vec::new(),
            frame_global: 0,
            emitted: 0,
            fifo_re: vec![VecDeque::new(); ch],
            fifo_im: vec![VecDeque::new(); ch],
            meta,
            desc,
        })
    }
}

impl Processor for IfftNode {
    fn process(&mut self, inputs: Vec<Option<Signal>>, ctx: &ProcessCtx) -> Result<Vec<Signal>, String> {
        let ch = self.channels;
        let n = self.meta.fft_size;
        let hop = self.meta.hop.max(1);
        let frames_out = ctx.frames_for(self.desc.sample_rate);
        let src = inputs.first().and_then(|s| s.as_ref());

        if let Some(sig) = src {
            if let Data::Spectrum(frames) = &sig.data {
                for frame in frames {
                    let start = self.frame_global * hop;
                    let end = start + n;
                    if self.acc_re[0].len() < end {
                        for c in 0..ch {
                            self.acc_re[c].resize(end, 0.0);
                            self.acc_im[c].resize(end, 0.0);
                        }
                        self.wsum.resize(end, 0.0);
                    }
                    // 窗口平方和（重叠帧累加；各通道共用窗）
                    for i in 0..n {
                        self.wsum[start + i] += self.window[i] * self.window[i];
                    }
                    // 每个通道 IFFT 并加窗叠加
                    for c in 0..ch {
                        let mut buf: Vec<Complex32> = (0..n)
                            .map(|b| frame.get(c * n + b).copied().unwrap_or(Complex32::new(0.0, 0.0)))
                            .collect();
                        self.ifft.process(&mut buf);
                        for i in 0..n {
                            let w = self.window[i];
                            self.acc_re[c][start + i] += buf[i].re * w;
                            self.acc_im[c][start + i] += buf[i].im * w;
                        }
                    }
                    // 此时 [emitted, (frame_global+1)*hop) 的叠加已完整
                    let new_end = ((self.frame_global + 1) * hop).min(self.acc_re[0].len());
                    let inv_n = 1.0 / n as f32;
                    for m in self.emitted..new_end {
                        let ws = self.wsum[m];
                        let norm = if ws > 1e-6 { inv_n / ws } else { 0.0 };
                        for c in 0..ch {
                            self.fifo_re[c].push_back(self.acc_re[c][m] * norm);
                            if self.complex_out {
                                self.fifo_im[c].push_back(self.acc_im[c][m] * norm);
                            }
                        }
                    }
                    self.emitted = self.emitted.max(new_end);
                    self.frame_global += 1;
                }
            }
        }

        let mut out = Signal::silence(&self.desc, frames_out);
        match &mut out.data {
            Data::Real(v) => {
                for f in 0..frames_out {
                    for c in 0..ch {
                        let s = self.fifo_re[c].pop_front().unwrap_or(0.0);
                        v[f * ch + c] = s;
                    }
                }
            }
            Data::Complex(v) => {
                for f in 0..frames_out {
                    for c in 0..ch {
                        let re = self.fifo_re[c].pop_front().unwrap_or(0.0);
                        let im = self.fifo_im[c].pop_front().unwrap_or(0.0);
                        v[f * ch + c] = Complex32::new(re, im);
                    }
                }
            }
            _ => {}
        }
        Ok(vec![out])
    }
}

// ---------------------------------------------------------------------------
// 谱塑形：逐频点乘以复频响 H(f)
// ---------------------------------------------------------------------------

struct SpectralShaper {
    desc: Descriptor,
    response: Vec<Complex32>,
    n: usize,
    mode: String,
    rate: f64,
    freq: f64,
    q: f64,
    gain_db: f64,
}

impl SpectralShaper {
    fn new(p: &Params, inputs: &[Option<Descriptor>], outputs: &[Option<Descriptor>]) -> Result<Self, String> {
        let ind = desc_at(inputs, 0)?;
        let desc = out_desc_at(outputs, 0)?;
        let n = ind.spectrum.as_ref().map(|m| m.fft_size).ok_or("谱塑形输入缺少谱帧参数")?;
        let mode = p.s("mode", "lowpass");
        let freq = p.f("freq", 2000.0);
        let q = p.f("q", 0.707);
        let gain_db = p.f("gain_db", 6.0);
        let response = Self::design_response(&mode, ind.sample_rate, freq, q, gain_db, n)?;
        Ok(Self { desc, response, n, mode, rate: ind.sample_rate, freq, q, gain_db })
    }

    fn design_response(mode: &str, rate: f64, freq: f64, q: f64, gain_db: f64, n: usize) -> Result<Vec<Complex32>, String> {
        let mut response = vec![Complex32::new(1.0, 0.0); n];
        if mode == "gain" {
            let g = db_to_lin(gain_db) as f32;
            for r in response.iter_mut() {
                *r = Complex32::new(g, 0.0);
            }
        } else if let Some(kind) = BiquadKind::from_str(mode) {
            let bq = Biquad::design(kind, rate, freq, q, gain_db);
            for (k, r) in response.iter_mut().enumerate() {
                let w = 2.0 * std::f64::consts::PI * k as f64 / n as f64;
                let h = bq.response(w);
                *r = Complex32::new(h.re as f32, h.im as f32);
            }
        } else {
            return Err(format!("未知的谱塑形模式：{mode}"));
        }
        Ok(response)
    }
}

impl Processor for SpectralShaper {
    fn process(&mut self, inputs: Vec<Option<Signal>>, _ctx: &ProcessCtx) -> Result<Vec<Signal>, String> {
        let ch = self.desc.channels;
        let n = self.n;
        let src = inputs.first().and_then(|s| s.as_ref());
        let mut out_frames: Vec<Vec<Complex32>> = Vec::new();
        if let Some(sig) = src {
            if let Data::Spectrum(frames) = &sig.data {
                for frame in frames {
                    let mut f2 = vec![Complex32::new(0.0, 0.0); ch * n];
                    for c in 0..ch {
                        for b in 0..n {
                            let x = frame.get(c * n + b).copied().unwrap_or(Complex32::new(0.0, 0.0));
                            f2[c * n + b] = x * self.response[b];
                        }
                    }
                    out_frames.push(f2);
                }
            }
        }
        Ok(vec![Signal {
            desc: self.desc.clone(),
            data: Data::Spectrum(out_frames),
        }])
    }

    fn set_param(&mut self, key: &str, value: f64) {
        let slot = match key {
            "freq" => &mut self.freq,
            "q" => &mut self.q,
            "gain_db" => &mut self.gain_db,
            _ => return,
        };
        if (*slot - value).abs() < 1e-9 {
            return;
        }
        *slot = value;
        if let Ok(resp) = Self::design_response(&self.mode, self.rate, self.freq, self.q, self.gain_db, self.n) {
            self.response = resp;
        }
    }
}

// ---------------------------------------------------------------------------
// 分析器：直通探针 + 示波 / 频谱 / 瀑布 / 星座 / 电平 数据采集
// ---------------------------------------------------------------------------

/// 分析仪各图表的默认采样参数（节点目录中「采样」组可逐项调节）。
const AN_N: usize = 2048;
const AN_BINS: usize = 256;
const MEL_BINS: usize = 48;
const MEL_ROWS: usize = 32;
const WF_COLS: usize = 128;
/// 示波折线默认保留的最近原始样点数
const SCOPE_POINTS: usize = 2048;
/// 时域图折线默认保留的最近原始样点数
const TIME_POINTS: usize = 1024;
const CONST_POINTS: usize = 2048;

/// FFT 点数规整到最接近的 2 的幂（256..=16384）。
fn snap_fft(n: usize) -> usize {
    let n = n.clamp(256, 16384);
    let mut p = 256usize;
    while p * 2 <= n {
        p *= 2;
    }
    p
}

struct AnalyzerNode {
    desc: Descriptor,
    mode: String,
    is_spectrum_in: bool,
    // ---- 每个图表可调的采样参数 ----
    fft_size: usize,
    spec_bins: usize,
    scope_points: usize,
    time_points: usize,
    mel_bands: usize,
    mel_rows: usize,
    wf_cols: usize,
    wf_rows: usize,
    const_points: usize,
    lissajous_points: usize,
    lissajous_delay: usize,
    /// 眼图参数：符号率（Bd）、叠加段数、采样相位、观测分量
    eye_symbol_rate: f64,
    eye_traces: usize,
    eye_phase: f32,
    eye_component: String,
    /// 输入环形缓冲上限（按采样参数计算：要能容纳示波 / 时域样点与全部历史行）
    ring_cap: usize,
    ring: VecDeque<f32>,
    /// 眼图折叠用的原始分量样点（I / Q / 实部），与 ring 同步推进
    eye_ring: VecDeque<f32>,
    complex_pts: Vec<[f32; 2]>,
    /// 最近一段按时间连续排列的 X/Y 轨迹点，供李萨如图形绘制
    xy_pts: VecDeque<[f32; 2]>,
    sum_sq: f64,
    peak: f64,
    frames_seen: u64,
    spec_rows: VecDeque<Vec<f32>>,
    spec_last: Vec<f32>,
    sample_rate: f32,
}

impl AnalyzerNode {
    fn new(p: &Params, inputs: &[Option<Descriptor>], _outputs: &[Option<Descriptor>]) -> Result<Self, String> {
        let input_desc = inputs.first().and_then(|d| d.clone());
        // 分析仪是输出类（汇点）节点，没有输出端口：仅凭输入描述符工作
        let desc = input_desc.clone().unwrap_or_else(|| Descriptor::stream(Format::Real, 1, 48000.0));
        let rate = desc.sample_rate.max(1.0) as f32;
        let fft_size = snap_fft(p.i("fft_size", AN_N as i64).max(0) as usize);
        let spec_bins = (p.i("spec_bins", AN_BINS as i64) as usize).clamp(16, 1024);
        let scope_points = (p.i("scope_points", SCOPE_POINTS as i64) as usize).clamp(64, 16384);
        let time_points = (p.i("time_points", TIME_POINTS as i64) as usize).clamp(64, 16384);
        let mel_bands = (p.i("mel_bands", MEL_BINS as i64) as usize).clamp(4, 128);
        let mel_rows = (p.i("mel_rows", MEL_ROWS as i64) as usize).clamp(2, 128);
        let wf_cols = (p.i("wf_cols", WF_COLS as i64) as usize).clamp(16, 512);
        let wf_rows = (p.i("wf_rows", MEL_ROWS as i64) as usize).clamp(2, 128);
        let const_points = (p.i("const_points", CONST_POINTS as i64) as usize).clamp(64, 8192);
        let lissajous_points = (p.i("lissajous_points", 2048) as usize).clamp(64, 16384);
        let lissajous_delay = (p.i("lissajous_delay", 64) as usize).clamp(0, 4096);
        let eye_symbol_rate = p.f("eye_symbol_rate", 2400.0).clamp(100.0, rate as f64);
        let eye_traces = (p.i("eye_traces", 48) as usize).clamp(4, 160);
        let eye_phase = (p.f("eye_phase", 0.0) as f32).clamp(-0.5, 0.5);
        let eye_component = p.s("eye_component", "i");
        let hop = (fft_size / 4).max(1);
        let hist_rows = mel_rows.max(wf_rows);
        let eye_sps = (rate as f64 / eye_symbol_rate).ceil().max(4.0) as usize;
        let ring_cap = (fft_size * 2)
            .max(hist_rows.saturating_mul(hop).saturating_add(fft_size))
            .max(scope_points)
            .max(time_points)
            .max(lissajous_delay + 1)
            .max(eye_traces.saturating_mul(2).saturating_mul(eye_sps))
            .max(8192)
            .min(262144);
        Ok(Self {
            desc,
            is_spectrum_in: input_desc.map(|d| d.kind == SampleKind::Spectrum).unwrap_or(false),
            mode: p.s("mode", "spectrum"),
            fft_size,
            spec_bins,
            scope_points,
            time_points,
            mel_bands,
            mel_rows,
            wf_cols,
            wf_rows,
            const_points,
            lissajous_points,
            lissajous_delay,
            eye_symbol_rate,
            eye_traces,
            eye_phase,
            eye_component,
            ring_cap,
            ring: VecDeque::with_capacity(ring_cap),
            eye_ring: VecDeque::with_capacity(ring_cap),
            complex_pts: Vec::new(),
            xy_pts: VecDeque::with_capacity(lissajous_points),
            sum_sq: 0.0,
            peak: 0.0,
            frames_seen: 0,
            spec_rows: VecDeque::new(),
            spec_last: Vec::new(),
            sample_rate: rate,
        })
    }
}

fn hann_window(n: usize) -> Vec<f32> {
    (0..n)
        .map(|i| {
            let w = 0.5 - 0.5 * (2.0 * std::f64::consts::PI * i as f64 / (n.max(2) - 1) as f64).cos();
            w as f32
        })
        .collect()
}

/// 用预编译的 FFT 与窗函数计算幅度谱（避免每个历史行重复构造 planner）。
fn spectrum_linear_with(fft: &dyn rustfft::Fft<f32>, win: &[f32], samples: &[f32], n: usize) -> Vec<f32> {
    let mut buf: Vec<Complex32> = vec![Complex32::new(0.0, 0.0); n];
    let start = samples.len().saturating_sub(n);
    let slice = &samples[start..];
    let offset = n - slice.len();
    for (i, &s) in slice.iter().enumerate() {
        buf[offset + i] = Complex32::new(s * win.get(i).copied().unwrap_or(1.0), 0.0);
    }
    fft.process(&mut buf);
    let scale = 2.0 / n as f32;
    (0..n / 2)
        .map(|k| buf[k].norm() * if k == 0 { scale * 0.5 } else { scale })
        .collect()
}

fn to_db(x: f32) -> f32 {
    if x <= 1e-9 { -180.0 } else { 20.0 * x.log10() }
}

fn hz_to_mel(hz: f32) -> f32 {
    2595.0 * (1.0 + hz / 700.0).log10()
}

fn mel_to_hz(m: f32) -> f32 {
    700.0 * (10f32.powf(m / 2595.0) - 1.0)
}

/// 构造梅尔三角滤波器组：返回每个梅尔频带在幅度谱（长度 n/2，频率 k*rate/n）上的权重列表。
fn mel_filterbank(n_fft: usize, rate: f32, bands: usize) -> Vec<Vec<(usize, f32)>> {
    let bins = n_fft / 2;
    let nyquist = rate * 0.5;
    let lo = hz_to_mel(0.0);
    let hi = hz_to_mel(nyquist.max(1.0));
    let centers: Vec<f32> = (0..bands + 2)
        .map(|i| mel_to_hz(lo + (hi - lo) * i as f32 / (bands + 1) as f32))
        .collect();
    let mut fb: Vec<Vec<(usize, f32)>> = vec![Vec::new(); bands];
    for k in 0..bins {
        let f = k as f32 * rate / n_fft as f32;
        for b in 0..bands {
            let (l, c, h) = (centers[b], centers[b + 1], centers[b + 2]);
            let w = if f > l && f < h {
                if f <= c { (f - l) / (c - l).max(1e-6) } else { (h - f) / (h - c).max(1e-6) }
            } else {
                0.0
            };
            if w > 0.0 {
                fb[b].push((k, w));
            }
        }
    }
    fb
}

fn mel_energy_db(mag: &[f32], fb: &[Vec<(usize, f32)>]) -> Vec<f32> {
    fb.iter()
        .map(|weights| {
            let mut e = 0.0f32;
            for &(k, w) in weights {
                let m = mag.get(k).copied().unwrap_or(0.0);
                e += w * m * m;
            }
            10.0 * e.max(1e-18).log10()
        })
        .collect()
}

impl Processor for AnalyzerNode {
    fn process(&mut self, inputs: Vec<Option<Signal>>, ctx: &ProcessCtx) -> Result<Vec<Signal>, String> {
        let ch = self.desc.channels;
        let frames = ctx.frames_for(self.desc.sample_rate);
        let src = inputs.first().and_then(|s| s.as_ref());
        if let Some(sig) = src {
            match &sig.data {
                Data::Real(v) => {
                    for f in 0..frames {
                        let x = v.get(f * ch).copied().unwrap_or(0.0);
                        // 李萨如 X/Y：立体声取左/右声道；单声道取当前样点与延迟样点构成相位轨迹
                        let y = if ch >= 2 {
                            v.get(f * ch + 1).copied().unwrap_or(0.0)
                        } else {
                            let idx = self.ring.len().saturating_sub(self.lissajous_delay.max(1));
                            self.ring.get(idx).copied().unwrap_or(0.0)
                        };
                        self.push_xy(x, y);
                        self.push_eye(x);
                        self.ring.push_back(x);
                        while self.ring.len() > self.ring_cap {
                            self.ring.pop_front();
                        }
                        self.sum_sq += (x as f64) * (x as f64);
                        self.peak = self.peak.max(x.abs() as f64);
                        self.push_constellation(Complex32::new(x, 0.0));
                    }
                    self.frames_seen += frames as u64;
                }
                Data::Complex(v) => {
                    for f in 0..frames {
                        let z = v.get(f * ch).copied().unwrap_or(Complex32::new(0.0, 0.0));
                        self.push_xy(z.re, z.im);
                        let eye_val = if self.eye_component == "q" { z.im } else { z.re };
                        self.push_eye(eye_val);
                        self.ring.push_back(z.re);
                        while self.ring.len() > self.ring_cap {
                            self.ring.pop_front();
                        }
                        let m = (z.re as f64).hypot(z.im as f64);
                        self.sum_sq += m * m;
                        self.peak = self.peak.max(m);
                        self.push_constellation(z);
                    }
                    self.frames_seen += frames as u64;
                }
                Data::Spectrum(frames_spec) => {
                    let n = sig.desc.spectrum.as_ref().map(|m| m.fft_size).unwrap_or(1).max(1);
                    let cols = self.wf_cols;
                    let hist_cap = self.mel_rows.max(self.wf_rows);
                    for frame in frames_spec {
                        let mut row = vec![0.0f32; cols];
                        // 仅取第 0 通道，按频点线性分桶（0..Nyquist）
                        let half = n / 2;
                        for (j, slot) in row.iter_mut().enumerate() {
                            let lo = j * half / cols;
                            let hi = ((j + 1) * half / cols).max(lo + 1);
                            let mut acc = 0.0f32;
                            for b in lo..hi.min(half) {
                                acc = acc.max(frame.get(b).map(|z| z.norm() / n as f32).unwrap_or(0.0));
                            }
                            *slot = to_db(acc);
                        }
                        self.spec_rows.push_back(row.clone());
                        while self.spec_rows.len() > hist_cap {
                            self.spec_rows.pop_front();
                        }
                        self.spec_last = row;
                    }
                    self.frames_seen += frames_spec.len() as u64;
                }
                _ => {}
            }
        }
        // 输出类节点无输出端口
        Ok(Vec::new())
    }

    fn analyzer(&self) -> Option<AnalyzerData> {
        let hop = (self.fft_size / 4).max(1);
        let hop_ms = hop as f32 / self.sample_rate.max(1.0) * 1000.0;
        let mut data = AnalyzerData {
            mode: self.mode.clone(),
            frames_seen: self.frames_seen,
            sample_rate: self.sample_rate,
            history_hop_ms: hop_ms,
            ..Default::default()
        };
        // 梅尔滤波组（按当前采样参数：FFT 点数 / 梅尔频带数；滤波本身很轻）
        let fb = mel_filterbank(self.fft_size, self.sample_rate, self.mel_bands);
        let half_n = (self.fft_size / 2).max(1);
        if self.is_spectrum_in {
            // 谱帧输入：频点直接来自最近谱帧
            if !self.spec_last.is_empty() {
                let bins = self.spec_bins.min(4096);
                let mut spec = vec![-180.0f32; bins];
                for (j, slot) in spec.iter_mut().enumerate() {
                    let idx = j * self.spec_last.len() / bins;
                    *slot = *self.spec_last.get(idx).unwrap_or(&-180.0);
                }
                data.spectrum = spec;
                // 精细频谱（节点卡片与放大窗用）：重采样成 FFT 点数/2 个精细频点
                let fine_n = half_n;
                let last = self.spec_last.len().saturating_sub(1);
                data.spectrum_fine = (0..fine_n)
                    .map(|j| {
                        let pos = j as f32 / (fine_n - 1).max(1) as f32 * last as f32;
                        let i = pos.floor() as usize;
                        let f = pos - i as f32;
                        let a = self.spec_last.get(i).copied().unwrap_or(-180.0);
                        let b = self.spec_last.get((i + 1).min(last)).copied().unwrap_or(a);
                        a + (b - a) * f
                    })
                    .collect();
                // 梅尔：从谱帧幅度按频率重采样到线性频点后套用滤波组
                let lin: Vec<f32> = (0..half_n)
                    .map(|k| {
                        let src = k * self.spec_last.len() / half_n;
                        10f32.powf(self.spec_last.get(src).copied().unwrap_or(-180.0) / 20.0)
                    })
                    .collect();
                data.mel = mel_energy_db(&lin, &fb);
            }
            let rows_n = self.spec_rows.len();
            for row in self.spec_rows.iter().skip(rows_n.saturating_sub(self.mel_rows)) {
                let lin: Vec<f32> = (0..half_n)
                    .map(|k| {
                        let src = k * row.len() / half_n;
                        10f32.powf(row.get(src).copied().unwrap_or(-180.0) / 20.0)
                    })
                    .collect();
                data.mel_rows.push(mel_energy_db(&lin, &fb));
            }
            data.waterfall = self
                .spec_rows
                .iter()
                .skip(rows_n.saturating_sub(self.wf_rows))
                .cloned()
                .collect();
            let max_db = self.spec_last.iter().cloned().fold(-180.0f32, f32::max);
            data.levels = vec![max_db - 3.0, max_db];
            return Some(data);
        }

        // 示波（细粒度 min/max 包络）与折线样点（时域图 / 示波）
        let samples: Vec<f32> = self.ring.iter().cloned().collect();
        let n = samples.len();
        if n > 0 {
            let take = n.min(8192);
            let slice = &samples[n - take..];
            let buckets = 512usize.min(take.max(1));
            let mut wf = Vec::with_capacity(buckets);
            for b in 0..buckets {
                let lo = b * take / buckets;
                let hi = ((b + 1) * take / buckets).max(lo + 1).min(take);
                let mut mn = f32::INFINITY;
                let mut mx = f32::NEG_INFINITY;
                for &s in &slice[lo..hi] {
                    mn = mn.min(s);
                    mx = mx.max(s);
                }
                if mn.is_finite() {
                    wf.push([mn, mx]);
                }
            }
            data.waveform = wf;
            // 示波折线 / 时域图折线：按各自可调的样点数截取最近一段原始样点
            let scope_n = self.scope_points.min(n);
            data.scope = samples[n - scope_n..].to_vec();
            let time_n = self.time_points.min(n);
            data.time = samples[n - time_n..].to_vec();
        }
        // 频谱与历史行的 FFT 共用一份 planner / 窗函数（长度 = 可调 FFT 点数）
        let mut planner = FftPlanner::<f32>::new();
        let fft = planner.plan_fft_forward(self.fft_size);
        let win = hann_window(self.fft_size);
        // 频谱（按可调分桶数计算线性分桶 dB）
        let linear = spectrum_linear_with(fft.as_ref(), &win, &samples, self.fft_size);
        let spec = &linear[..linear.len().min(self.fft_size / 2)];
        let bins = self.spec_bins.min(spec.len()).max(1);
        let mut spec_db = Vec::with_capacity(bins);
        let group = (spec.len() / bins).max(1);
        for j in 0..bins {
            let lo = j * group;
            let hi = ((j + 1) * group).min(spec.len());
            let mut acc = 0.0f32;
            for &m in &spec[lo..hi] {
                acc = acc.max(m);
            }
            spec_db.push(to_db(acc));
        }
        data.spectrum = spec_db;
        // 精细频谱（节点卡片与频谱放大窗用）：FFT 点数/2 个原始 FFT 频点的 dBFS
        data.spectrum_fine = spec.iter().map(|&m| to_db(m)).collect();
        // 梅尔频谱：最新一段的可调频带能量（dBFS）
        data.mel = mel_energy_db(&linear, &fb);
        // 瀑布 / 梅尔历史：从环形历史按时间推进取 max(梅尔行, 瀑布行) 行，各自截取所需行数
        let rows = self.mel_rows.max(self.wf_rows);
        let mut wf_rows: Vec<Vec<f32>> = Vec::new();
        for r in 0..rows {
            let end = n.saturating_sub((rows - 1 - r) * hop);
            if end < hop {
                continue;
            }
            let start = end.saturating_sub(self.fft_size);
            let seg = &samples[start..end];
            let lin = spectrum_linear_with(fft.as_ref(), &win, seg, self.fft_size);
            if r + self.mel_rows >= rows {
                data.mel_rows.push(mel_energy_db(&lin, &fb));
            }
            if r + self.wf_rows >= rows {
                let cols = self.wf_cols.min(lin.len().max(1));
                let mut row = Vec::with_capacity(cols);
                let g2 = (lin.len() / cols).max(1);
                for j in 0..cols {
                    let lo = j * g2;
                    let hi = ((j + 1) * g2).min(lin.len());
                    let m = if lo < lin.len() {
                        lin[lo..hi].iter().cloned().fold(0.0f32, f32::max)
                    } else {
                        -180.0
                    };
                    row.push(to_db(m));
                }
                wf_rows.push(row);
            }
        }
        data.waterfall = wf_rows;
        // 星座：最多可调点数
        let pts = &self.complex_pts;
        if pts.len() > self.const_points {
            let step = (pts.len() / self.const_points).max(1);
            data.constellation = pts.iter().step_by(step).take(self.const_points).cloned().collect();
        } else {
            data.constellation = pts.clone();
        }
        data.lissajous = self.xy_pts.iter().cloned().collect();
        // 眼图：按符号周期 T = fs / eye_symbol_rate 折叠最近若干符号段
        data.eye_symbol_rate = self.eye_symbol_rate as f32;
        data.eye_phase = self.eye_phase;
        if self.mode == "eye" {
            data.eye = self.fold_eye();
        }
        // 电平
        let mean_sq = if self.frames_seen > 0 { self.sum_sq / self.frames_seen as f64 } else { 0.0 };
        let rms_db = if mean_sq <= 1e-18 { -180.0 } else { 10.0 * mean_sq.log10() };
        let peak_db = if self.peak <= 1e-9 { -180.0 } else { 20.0 * self.peak.log10() };
        data.levels = vec![rms_db as f32, peak_db as f32];
        Some(data)
    }
}

impl AnalyzerNode {
    fn push_eye(&mut self, v: f32) {
        self.eye_ring.push_back(v);
        while self.eye_ring.len() > self.ring_cap {
            self.eye_ring.pop_front();
        }
    }

    /// 将 eye_ring 按符号周期折叠为多条 [-1UI, +1UI] 轨迹（0 处为符号中央判决点）。
    fn fold_eye(&self) -> Vec<Vec<[f32; 2]>> {
        let n = self.eye_ring.len();
        let sps = (self.sample_rate as f64 / self.eye_symbol_rate.max(1.0)).clamp(4.0, 4096.0);
        let win = 2.0 * sps;
        if (n as f64) < win + 4.0 {
            return Vec::new();
        }
        const COLS: usize = 64;
        // 最近一段的中心落在 k + 0.5T；k 为最近的符号跃变点
        let k_base = ((n as f64 - 1.0 - 1.5 * sps) / sps).floor() * sps
            + self.eye_phase as f64 * sps;
        let sample_at = |pos: f64| -> f32 {
            let i = pos.floor().max(0.0) as usize;
            let frac = (pos - pos.floor()) as f32;
            let a = self.eye_ring[i.min(n - 1)];
            let b = self.eye_ring[(i + 1).min(n - 1)];
            (a + (b - a) * frac).clamp(-4.0, 4.0)
        };
        let mut traces = Vec::with_capacity(self.eye_traces);
        for t in 0..self.eye_traces {
            // 每段跨越 [-0.5T, +1.5T]，以符号中央（判决点）为横轴 0
            let start = k_base - t as f64 * sps - 0.5 * sps;
            if start < 0.0 || start + win > n as f64 - 1.0 {
                break;
            }
            let mut line = Vec::with_capacity(COLS + 1);
            for j in 0..=COLS {
                let f = j as f64 / COLS as f64;
                let v = sample_at(start + f * (win - 1.0));
                line.push([(-1.0 + 2.0 * f) as f32, v]);
            }
            traces.push(line);
        }
        traces
    }

    fn push_xy(&mut self, x: f32, y: f32) {
        if self.xy_pts.len() >= self.lissajous_points {
            self.xy_pts.pop_front();
        }
        self.xy_pts.push_back([x.clamp(-4.0, 4.0), y.clamp(-4.0, 4.0)]);
    }

    fn push_constellation(&mut self, z: Complex32) {
        let cap = (self.const_points * 2).max(128);
        if self.complex_pts.len() >= cap {
            // 抽稀一半，保持全程覆盖
            let mut next = Vec::with_capacity(cap / 2 + 1);
            for (i, p) in self.complex_pts.iter().enumerate() {
                if i % 2 == 0 {
                    next.push(*p);
                }
            }
            self.complex_pts = next;
        }
        self.complex_pts.push([z.re.clamp(-2.0, 2.0), z.im.clamp(-2.0, 2.0)]);
    }
}
