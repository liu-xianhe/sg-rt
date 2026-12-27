//! 共享 DSP 积木：双二阶滤波器、FIR 设计、窗函数、PRNG 与单位换算。

use rustfft::num_complex::Complex64;
use std::f64::consts::PI;

pub fn db_to_lin(db: f64) -> f64 {
    10f64.powf(db / 20.0)
}

pub fn lin_to_db(x: f64) -> f64 {
    if x <= 1e-12 { -240.0 } else { 20.0 * x.log10() }
}

pub fn smooth_coeff(ms: f64, fs: f64) -> f64 {
    let tau = (ms.max(0.01) / 1000.0) * fs.max(1.0);
    if tau <= 1.0 { 1.0 } else { 1.0 - (-1.0 / tau).exp() }
}

/// 确定性 PRNG：xorshift64* + splitmix 初始化，离线两次渲染逐样本一致。
#[derive(Clone)]
pub struct Rng {
    state: u64,
    cached_gauss: Option<f64>,
}

impl Rng {
    pub fn new(seed: u64) -> Self {
        let mut z = seed.wrapping_add(0x9E37_79B9_7F4A_7C15);
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^= z >> 31;
        Self {
            state: if z == 0 { 0x9E37_79B9_7F4A_7C15 } else { z },
            cached_gauss: None,
        }
    }

    pub fn next_u64(&mut self) -> u64 {
        let mut x = self.state;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.state = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    /// [0, 1)
    pub fn uniform01(&mut self) -> f64 {
        (self.next_u64() >> 11) as f64 / (1u64 << 53) as f64
    }

    /// [-1, 1)
    pub fn uniform(&mut self) -> f64 {
        self.uniform01() * 2.0 - 1.0
    }

    pub fn gauss(&mut self) -> f64 {
        if let Some(g) = self.cached_gauss.take() {
            return g;
        }
        let mut u1 = self.uniform01();
        if u1 < 1e-12 {
            u1 = 1e-12;
        }
        let u2 = self.uniform01();
        let r = (-2.0 * u1.ln()).sqrt();
        let theta = 2.0 * PI * u2;
        self.cached_gauss = Some(r * theta.sin());
        r * theta.cos()
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum BiquadKind {
    Lowpass,
    Highpass,
    Bandpass,
    Notch,
    Peak,
    LowShelf,
    HighShelf,
}

impl BiquadKind {
    pub fn from_str(s: &str) -> Option<Self> {
        Some(match s {
            "lowpass" => BiquadKind::Lowpass,
            "highpass" => BiquadKind::Highpass,
            "bandpass" => BiquadKind::Bandpass,
            "notch" => BiquadKind::Notch,
            "peak" => BiquadKind::Peak,
            "lowshelf" => BiquadKind::LowShelf,
            "highshelf" => BiquadKind::HighShelf,
            _ => return None,
        })
    }
}

/// RBJ Audio EQ Cookbook 双二阶节（归一化系数，转置直接 II 型，f64 状态）。
#[derive(Clone, Debug)]
pub struct Biquad {
    pub b0: f64,
    pub b1: f64,
    pub b2: f64,
    pub a1: f64,
    pub a2: f64,
    z1: f64,
    z2: f64,
}

impl Biquad {
    pub fn identity() -> Self {
        Self { b0: 1.0, b1: 0.0, b2: 0.0, a1: 0.0, a2: 0.0, z1: 0.0, z2: 0.0 }
    }

    pub fn design(kind: BiquadKind, fs: f64, freq: f64, q: f64, gain_db: f64) -> Self {
        let fs = fs.max(1.0);
        let f = freq.clamp(fs * 1e-5, fs * 0.4999);
        let w0 = 2.0 * PI * f / fs;
        let cosw = w0.cos();
        let sinw = w0.sin();
        let q = q.max(0.05);
        let a = 10f64.powf(gain_db / 40.0);
        let alpha = sinw / (2.0 * q);
        let (b0, b1, b2, a0, a1, a2) = match kind {
            BiquadKind::Lowpass => (
                (1.0 - cosw) / 2.0,
                1.0 - cosw,
                (1.0 - cosw) / 2.0,
                1.0 + alpha,
                -2.0 * cosw,
                1.0 - alpha,
            ),
            BiquadKind::Highpass => (
                (1.0 + cosw) / 2.0,
                -(1.0 + cosw),
                (1.0 + cosw) / 2.0,
                1.0 + alpha,
                -2.0 * cosw,
                1.0 - alpha,
            ),
            BiquadKind::Bandpass => (alpha, 0.0, -alpha, 1.0 + alpha, -2.0 * cosw, 1.0 - alpha),
            BiquadKind::Notch => (1.0, -2.0 * cosw, 1.0, 1.0 + alpha, -2.0 * cosw, 1.0 - alpha),
            BiquadKind::Peak => (
                1.0 + alpha * a,
                -2.0 * cosw,
                1.0 - alpha * a,
                1.0 + alpha / a,
                -2.0 * cosw,
                1.0 - alpha / a,
            ),
            BiquadKind::LowShelf => {
                let beta = 2.0 * a.sqrt() * alpha;
                let ap1 = a + 1.0;
                let am1 = a - 1.0;
                (
                    a * (ap1 - am1 * cosw + beta),
                    2.0 * a * (am1 - ap1 * cosw),
                    a * (ap1 - am1 * cosw - beta),
                    ap1 + am1 * cosw + beta,
                    -2.0 * (am1 + ap1 * cosw),
                    ap1 + am1 * cosw - beta,
                )
            }
            BiquadKind::HighShelf => {
                let beta = 2.0 * a.sqrt() * alpha;
                let ap1 = a + 1.0;
                let am1 = a - 1.0;
                (
                    a * (ap1 + am1 * cosw + beta),
                    -2.0 * a * (am1 + ap1 * cosw),
                    a * (ap1 + am1 * cosw - beta),
                    ap1 - am1 * cosw + beta,
                    2.0 * (am1 - ap1 * cosw),
                    ap1 - am1 * cosw - beta,
                )
            }
        };
        Self {
            b0: b0 / a0,
            b1: b1 / a0,
            b2: b2 / a0,
            a1: a1 / a0,
            a2: a2 / a0,
            z1: 0.0,
            z2: 0.0,
        }
    }

    pub fn reset(&mut self) {
        self.z1 = 0.0;
        self.z2 = 0.0;
    }

    #[inline]
    pub fn process(&mut self, x: f64) -> f64 {
        let y = self.b0 * x + self.z1;
        self.z1 = self.b1 * x - self.a1 * y + self.z2;
        self.z2 = self.b2 * x - self.a2 * y;
        y
    }

    /// 求频率响应 H(e^{jw})，w 为弧度（0..π）。
    pub fn response(&self, w: f64) -> Complex64 {
        let e1 = Complex64::new(0.0, -w).exp();
        let e2 = e1 * e1;
        let num = self.b0 + self.b1 * e1 + self.b2 * e2;
        let den = 1.0 + self.a1 * e1 + self.a2 * e2;
        num / den
    }
}

pub fn window_fn(name: &str, n: usize) -> Vec<f32> {
    (0..n)
        .map(|i| {
            let x = if n > 1 { i as f64 / (n - 1) as f64 } else { 0.0 };
            let v = match name {
                "hann" => 0.5 - 0.5 * (2.0 * PI * x).cos(),
                "hamming" => 0.54 - 0.46 * (2.0 * PI * x).cos(),
                "blackman" => 0.42 - 0.5 * (2.0 * PI * x).cos() + 0.08 * (4.0 * PI * x).cos(),
                _ => 1.0,
            };
            v as f32
        })
        .collect()
}

fn sinc(x: f64) -> f64 {
    if x.abs() < 1e-12 { 1.0 } else { (PI * x).sin() / (PI * x) }
}

/// 窗函数法线性相位 FIR：低通 / 高通 / 带通 / 带阻。
pub fn design_fir(kind: &str, fs: f64, cutoff: f64, bandwidth: f64, taps: usize) -> Vec<f32> {
    let n = taps.max(3) | 1;
    let m = (n - 1) as f64 / 2.0;
    let fs = fs.max(1.0);
    let nyq = fs / 2.0;
    let lowpass = |fc: f64, i: usize| -> f64 {
        let fc = fc.clamp(1e-6, nyq * 0.999) / fs;
        let k = i as f64 - m;
        2.0 * fc * sinc(2.0 * fc * k)
    };
    let mut h = vec![0.0f64; n];
    match kind {
        "lowpass" => {
            for i in 0..n {
                h[i] = lowpass(cutoff, i);
            }
        }
        "highpass" => {
            for i in 0..n {
                let delta = if i == n / 2 { 1.0 } else { 0.0 };
                h[i] = delta - lowpass(cutoff, i);
            }
        }
        "bandpass" => {
            let f1 = (cutoff - bandwidth / 2.0).max(1e-3);
            let f2 = (cutoff + bandwidth / 2.0).min(nyq * 0.999);
            for i in 0..n {
                h[i] = lowpass(f2, i) - lowpass(f1, i);
            }
        }
        "bandstop" => {
            let f1 = (cutoff - bandwidth / 2.0).max(1e-3);
            let f2 = (cutoff + bandwidth / 2.0).min(nyq * 0.999);
            for i in 0..n {
                let delta = if i == n / 2 { 1.0 } else { 0.0 };
                h[i] = delta - (lowpass(f2, i) - lowpass(f1, i));
            }
        }
        _ => {
            for i in 0..n {
                h[i] = lowpass(cutoff, i);
            }
        }
    }
    let w = window_fn("hamming", n);
    let mut out: Vec<f32> = h.iter().zip(w.iter()).map(|(a, b)| (a * *b as f64) as f32).collect();
    // 归一化直流增益，避免不同抽头数下电平漂移（高通 / 带通不归一化）
    if matches!(kind, "lowpass") {
        let sum: f64 = out.iter().map(|v| *v as f64).sum();
        if sum.abs() > 1e-9 {
            for v in &mut out {
                *v = (*v as f64 / sum) as f32;
            }
        }
    }
    out
}

/// Raised-cosine / RRC / Gaussian 脉冲成形抽头（单位能量归一化，应用时可再乘符号增益）。
pub fn design_pulse_shaper(kind: &str, fs: f64, rolloff: f64, symbol_ms: f64) -> Vec<f32> {
    let sym_samples = (symbol_ms / 1000.0 * fs).max(2.0);
    let span = 6.0; // 每侧 3 个符号
    let half = (span * sym_samples / 2.0).round() as usize;
    let n = half * 2 + 1;
    let alpha = rolloff.clamp(0.0, 1.0);
    let sigma = 0.35 / alpha.max(0.05);
    let mut h = vec![0.0f64; n];
    for i in 0..n {
        let t = (i as f64 - half as f64) / sym_samples;
        let v = match kind {
            "gaussian" => (-(t * t) / (2.0 * sigma * sigma)).exp(),
            "raised_cosine" => {
                let x = PI * t;
                if x.abs() < 1e-9 {
                    1.0
                } else {
                    let sinc_v = x.sin() / x;
                    let denom = 1.0 - (2.0 * alpha * t).powi(2);
                    if denom.abs() < 1e-9 {
                        (PI / 4.0) * sinc_v
                    } else {
                        sinc_v * (PI * alpha * t).cos() / denom
                    }
                }
            }
            "root_raised_cosine" | _ => {
                let x = PI * t;
                let four_a_t = 4.0 * alpha * t;
                if x.abs() < 1e-9 {
                    1.0 - alpha + 4.0 * alpha / PI
                } else if (four_a_t - 1.0).abs() < 1e-6 {
                    0.5 * ((1.0 + std::f64::consts::SQRT_2) * PI / (4.0 * alpha)).sin() * PI / (2.0 * x).max(1e-9)
                } else if (four_a_t + 1.0).abs() < 1e-6 {
                    0.5 * ((1.0 - std::f64::consts::SQRT_2) * PI / (4.0 * alpha)).sin() * PI / (2.0 * x).max(1e-9)
                } else {
                    let num = x.sin() + four_a_t * x.cos();
                    let den = x * (1.0 - four_a_t * four_a_t);
                    num / den
                }
            }
        };
        h[i] = v;
    }
    let energy: f64 = h.iter().map(|v| v * v).sum::<f64>().sqrt().max(1e-9);
    h.into_iter().map(|v| (v / energy) as f32).collect()
}

pub fn wrap_phase(x: f64) -> f64 {
    let mut p = x % (2.0 * PI);
    if p > PI {
        p -= 2.0 * PI;
    } else if p < -PI {
        p += 2.0 * PI;
    }
    p
}
