//! 无线图像传输：SSTV / 无线传真副载波源与无线图像解码器。
//!
//! 副载波约定（与经典 SSTV 一致）：
//! - 1200 Hz = 黑（0），2300 Hz = 白（1），1500 Hz = 行 / 帧同步脉冲；
//! - 每帧先发一段 1500 Hz 长帧同步，随后逐行发 1500 Hz 行同步 + R / G / B 三段扫描；
//! - 解码端用 1750 Hz 正交下变频 + 一阶低通得到复包络，再以相邻样点相位差鉴频，
//!   按 1200~2300 Hz → 0..1 还原像素亮度。因为只依赖瞬时频率，AM 幅度衰落与音量变化不影响成像。

use super::dsp::smooth_coeff;
use super::*;
use std::f64::consts::PI;
use std::sync::Arc;

const F_BLACK: f64 = 1200.0;
const F_WHITE: f64 = 2300.0;
const F_SYNC: f64 = 1500.0;
const F_CENTER: f64 = 1750.0;
const BW: f64 = F_WHITE - F_BLACK;

#[derive(Clone, Copy, Debug)]
pub struct ProtocolSpec {
    pub key: &'static str,
    pub label: &'static str,
    pub width: u32,
    pub height: u32,
    /// 1500 Hz 行同步脉冲时长（ms）
    pub sync_ms: f64,
    /// 每个 R / G / B 段的扫描时长（ms）
    pub ch_ms: f64,
    /// 帧首 1500 Hz 长同步脉冲时长（ms）
    pub frame_sync_ms: f64,
}

pub const PROTOCOLS: [ProtocolSpec; 4] = [
    ProtocolSpec { key: "fast", label: "快速演示 128×96", width: 128, height: 96, sync_ms: 8.0, ch_ms: 24.0, frame_sync_ms: 120.0 },
    ProtocolSpec { key: "robot36", label: "Robot 36 · 320×72", width: 320, height: 72, sync_ms: 9.0, ch_ms: 88.0, frame_sync_ms: 300.0 },
    ProtocolSpec { key: "martin1", label: "Martin M1 · 256×256", width: 256, height: 256, sync_ms: 9.0, ch_ms: 146.0, frame_sync_ms: 300.0 },
    ProtocolSpec { key: "scottie1", label: "Scottie S1 · 320×256", width: 320, height: 256, sync_ms: 9.0, ch_ms: 138.0, frame_sync_ms: 300.0 },
];

pub fn protocol_for(key: &str) -> ProtocolSpec {
    PROTOCOLS
        .iter()
        .copied()
        .find(|p| p.key == key)
        .unwrap_or(PROTOCOLS[0])
}

// ---------------------------------------------------------------------------
// 测试图案（预先生成 RGB 缓冲，扫描时按行查表）
// ---------------------------------------------------------------------------

pub fn pattern_rgb(kind: &str, w: u32, h: u32) -> Vec<u8> {
    let bars: [[u8; 3]; 8] = [
        [255, 255, 255], [255, 255, 0], [0, 255, 255], [0, 255, 0],
        [255, 0, 255], [255, 0, 0], [0, 0, 255], [24, 24, 28],
    ];
    let mut buf = vec![0u8; (w * h * 3) as usize];
    for y in 0..h {
        let v = y as f32 / h.max(1) as f32;
        for x in 0..w {
            let u = x as f32 / w.max(1) as f32;
            let rgb = match kind {
                "testcard" => {
                    let grid = (x % (w / 8).max(1) == 0) || (y % (h / 6).max(1) == 0);
                    let dx = (u - 0.5) * (w as f32 / h.max(1) as f32);
                    let dy = v - 0.5;
                    let r = (dx * dx + dy * dy).sqrt();
                    if r < 0.28 {
                        // 中心靶心圆：同心环 + 十字
                        let ring = ((r * 10.0).floor() as i32) % 2 == 0;
                        if (dx.abs() < 0.015 || dy.abs() < 0.015) && r < 0.07 {
                            [240, 240, 240]
                        } else if ring {
                            [230, 70, 60]
                        } else {
                            [35, 40, 60]
                        }
                    } else if v > 0.86 {
                        bars[(u * 8.0).clamp(0.0, 7.999) as usize]
                    } else if grid {
                        [190, 198, 205]
                    } else {
                        let g = ((u * 0.5 + v * 0.5) * 160.0 + 55.0) as u8;
                        [g, g, g]
                    }
                }
                "gradient" => {
                    let wave = ((u * 6.0 * PI as f32 + v * 4.0 * PI as f32).sin() * 0.5 + 0.5) * 60.0;
                    [
                        (u * 210.0 + 25.0) as u8,
                        (v * 210.0 + 25.0) as u8,
                        ((u + v) * 0.5 * 190.0 + wave + 20.0).clamp(0.0, 255.0) as u8,
                    ]
                }
                _ => {
                    // 彩条 / 16 级灰阶 / 彩色棋盘 + 圆形靶标
                    if v < 0.38 {
                        bars[(u * 8.0).clamp(0.0, 7.999) as usize]
                    } else if v < 0.68 {
                        let g = (((v - 0.38) / 0.30) * 15.0).floor() as u8;
                        let g = g.saturating_mul(17).min(255);
                        [g, g, g]
                    } else {
                        let cx = u - 0.5;
                        let cy = (v - 0.68) / 0.32 - 0.5;
                        let r = (cx * cx * 2.2 + cy * cy).sqrt();
                        if r < 0.30 {
                            let a = cx.atan2(cy);
                            let hue = ((a / (2.0 * PI as f32) + 1.0) * 6.0).floor() as usize % 6;
                            match hue {
                                0 => [240, 70, 70],
                                1 => [240, 180, 60],
                                2 => [80, 230, 110],
                                3 => [70, 200, 240],
                                4 => [120, 90, 240],
                                _ => [235, 80, 220],
                            }
                        } else {
                            let chk = ((x / (w / 16).max(1) + y / (h / 8).max(1)) % 2) == 0;
                            if chk { [42, 54, 74] } else { [205, 215, 228] }
                        }
                    }
                }
            };
            let i = ((y * w + x) * 3) as usize;
            buf[i..i + 3].copy_from_slice(&rgb);
        }
    }
    buf
}

/// 按帧内时间（ms）返回 1500~2300 Hz 的 SSTV 副载波瞬时频率。
fn encode_freq(t_ms: f64, pattern: &[u8], spec: ProtocolSpec, phase: usize) -> f64 {
    if t_ms < spec.frame_sync_ms {
        return F_SYNC;
    }
    let line_ms = spec.sync_ms + 3.0 * spec.ch_ms;
    let lt = (t_ms - spec.frame_sync_ms) % line_ms;
    if lt < spec.sync_ms {
        return F_SYNC;
    }
    let st = lt - spec.sync_ms;
    let seg = (st / spec.ch_ms).floor() as usize;
    if seg >= 3 {
        return F_SYNC;
    }
    let frac = (st - seg as f64 * spec.ch_ms) / spec.ch_ms;
    // 相邻像素线性插值，避免阶梯频率突变带来的高频毛刺
    let pos = (frac * (spec.width - 1) as f64).clamp(0.0, (spec.width - 1) as f64);
    let x0 = pos.floor() as u32;
    let x1 = (x0 + 1).min(spec.width - 1);
    let t = pos - x0 as f64;
    let row = (((t_ms - spec.frame_sync_ms) / line_ms).floor() as u32) % spec.height;
    let sample = |x: u32| -> f64 {
        let i = ((row * spec.width + x) * 3 + phase as u32) as usize;
        pattern.get(i).copied().unwrap_or(0) as f64 / 255.0
    };
    let val = sample(x0) * (1.0 - t) + sample(x1) * t;
    let mut freq = F_BLACK + BW * val.clamp(0.0, 1.0);
    // 为 1500 Hz 同步脉冲留出死区：任何图像像素都不会落入同步判定频带
    if (1440.0..1560.0).contains(&freq) {
        freq = if freq < F_SYNC { 1440.0 } else { 1560.0 };
    }
    freq
}

// ---------------------------------------------------------------------------
// 无线图像源（SSTV 副载波发生器）
// ---------------------------------------------------------------------------

pub struct SstvGen {
    desc: Descriptor,
    spec: ProtocolSpec,
    pattern: Vec<u8>,
    amp: f64,
    fs: f64,
    phase: f64,
    t_ms: f64,
}

impl SstvGen {
    pub fn new(p: &Params, outputs: &[Option<Descriptor>]) -> Result<Self, String> {
        let desc = out_desc_at(outputs, 0)?;
        let fs = desc.sample_rate;
        if !(fs.is_finite() && fs >= 8000.0) {
            return Err("无线图像源采样率需不低于 8000 Hz".into());
        }
        let spec = protocol_for(&p.s("mode", "fast"));
        let picture = p.s("picture", "bars");
        Ok(Self {
            desc,
            pattern: pattern_rgb(&picture, spec.width, spec.height),
            spec,
            amp: p.f("amp", 0.5),
            fs,
            phase: 0.0,
            t_ms: 0.0,
        })
    }
}

impl Processor for SstvGen {
    fn process(&mut self, _inputs: Vec<Option<Signal>>, ctx: &ProcessCtx) -> Result<Vec<Signal>, String> {
        let frames = ctx.frames_for(self.desc.sample_rate);
        let mut out = Signal::silence(&self.desc, frames);
        let dt = 1000.0 / self.fs;
        let step = 2.0 * PI / self.fs;
        let line_ms = self.spec.sync_ms + 3.0 * self.spec.ch_ms;
        if let Data::Real(v) = &mut out.data {
            for f in 0..frames {
                let seg = if self.t_ms < self.spec.frame_sync_ms {
                    0
                } else {
                    let lt = (self.t_ms - self.spec.frame_sync_ms) % line_ms;
                    if lt < self.spec.sync_ms {
                        0
                    } else {
                        ((lt - self.spec.sync_ms) / self.spec.ch_ms).floor() as usize
                    }
                };
                let freq = encode_freq(self.t_ms, &self.pattern, self.spec, seg.min(2));
                self.phase += step * freq;
                if self.phase > 2.0 * PI {
                    self.phase -= 2.0 * PI;
                }
                v[f] = (self.amp * self.phase.sin()) as f32;
                self.t_ms += dt;
            }
        }
        let total_ms = self.spec.frame_sync_ms + self.spec.height as f64 * (self.spec.sync_ms + 3.0 * self.spec.ch_ms);
        if self.t_ms >= total_ms {
            self.t_ms %= total_ms;
        }
        Ok(vec![out])
    }
}

// ---------------------------------------------------------------------------
// 无线图像解码器（正交鉴频 + 同步检测 + RGB 逐行还原）
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum DecState {
    /// 等待帧首长同步（尚未开始任何一帧）
    WaitFrame,
    /// 已同步到帧，等待下一行同步脉冲
    WaitLine,
    /// 正在扫描当前行 R / G / B
    Scanning,
}

pub struct RadioImageDecoder {
    desc: Descriptor,
    spec: ProtocolSpec,
    picture_mode: String,
    gain: f64,
    lpf_alpha: f64,
    fs: f64,
    osc_phase: f64,
    /// 输入去直流高通（包络检波输出常带直流偏置，下变频后会变成 ω_c 镜像）
    dc_alpha: f64,
    dc_x: f64,
    dc_y: f64,
    /// 三阶级联一阶低通状态：充分抑制下变频的 2ω_c 镜像，避免鉴频相位抖动
    lp: [[f64; 2]; 3],
    group_delay_ms: f64,
    prev_re: f64,
    prev_im: f64,
    freq_smooth: f64,
    state: DecState,
    sync_run_ms: f64,
    frame_thresh_ms: f64,
    line_thresh_ms: f64,
    scan_ms: f64,
    row: u32,
    buf: Vec<u8>,
    version: u64,
    published_version: u64,
    published: Option<Arc<DecodedImage>>,
    frames: u32,
    sync_hits: u64,
    sync_total: u64,
    sync_quality: f32,
    since_publish: usize,
    last_freq: f64,
}

impl RadioImageDecoder {
    pub fn new(p: &Params, inputs: &[Option<Descriptor>], outputs: &[Option<Descriptor>]) -> Result<Self, String> {
        let ind = desc_at(inputs, 0)?;
        let desc = out_desc_at(outputs, 0)?;
        let fs = ind.sample_rate;
        if !(fs.is_finite() && fs >= 8000.0) {
            return Err("无线图像解码器采样率需不低于 8000 Hz".into());
        }
        let spec = protocol_for(&p.s("protocol", "fast"));
        let cutoff = p.f("lpf_hz", 700.0).clamp(100.0, 5000.0);
        let lpf_alpha = smooth_coeff(159.1549 / cutoff, fs);
        let n = (spec.width * spec.height * 3) as usize;
        Ok(Self {
            desc,
            spec,
            picture_mode: p.s("picture_mode", "sstv"),
            gain: p.f("gain", 1.0),
            lpf_alpha,
            fs,
            osc_phase: 0.0,
            dc_alpha: 1.0 / (1.0 + 2.0 * PI * 100.0 / fs),
            dc_x: 0.0,
            dc_y: 0.0,
            lp: [[0.0; 2]; 3],
            group_delay_ms: 3.0 * (1.0 - lpf_alpha) / lpf_alpha / fs * 1000.0,
            prev_re: 0.0,
            prev_im: 0.0,
            freq_smooth: F_CENTER,
            state: DecState::WaitFrame,
            sync_run_ms: 0.0,
            frame_thresh_ms: spec.frame_sync_ms * 0.55,
            line_thresh_ms: spec.sync_ms * 0.55,
            scan_ms: 0.0,
            row: 0,
            buf: vec![18; n],
            version: 0,
            published_version: u64::MAX,
            published: None,
            frames: 0,
            sync_hits: 0,
            sync_total: 0,
            sync_quality: 0.0,
            since_publish: 0,
            last_freq: F_CENTER,
        })
    }

    fn publish(&mut self) {
        self.version = self.version.wrapping_add(1);
        let q = if self.sync_total > 0 {
            self.sync_hits as f32 / self.sync_total as f32
        } else {
            self.sync_quality
        };
        self.sync_quality = q;
        self.sync_hits = 0;
        self.sync_total = 0;
        let img = Arc::new(DecodedImage {
            version: self.version,
            width: self.spec.width,
            height: self.spec.height,
            rgb: self.buf.clone(),
            protocol: self.spec.label.into(),
            picture_mode: self.picture_mode.clone(),
            lines: self.row,
            progress: (self.row as f32 / self.spec.height as f32).clamp(0.0, 1.0),
            frames: self.frames,
            freq_hz: self.last_freq as f32,
            sync_quality: q,
        });
        self.published_version = self.version;
        self.published = Some(img);
    }

    fn step_sample(&mut self, x: f64) {
        let dt = 1000.0 / self.fs;
        // 一阶高通去直流（截止 ~100 Hz，对 1200~2300 Hz 副载波几乎无损）
        let x_hp = self.dc_alpha * (self.dc_y + x - self.dc_x);
        self.dc_x = x;
        self.dc_y = x_hp;
        let x = x_hp;
        // 正交下变频 e^{-jω_c n}，三级低通滤除 2ω_c 镜像
        let osc_re = self.osc_phase.cos();
        let osc_im = -self.osc_phase.sin();
        self.osc_phase += 2.0 * PI * F_CENTER / self.fs;
        if self.osc_phase > 2.0 * PI {
            self.osc_phase -= 2.0 * PI;
        }
        let mut u_re = x * osc_re;
        let mut u_im = x * osc_im;
        let a = self.lpf_alpha;
        for st in &mut self.lp {
            st[0] += a * (u_re - st[0]);
            st[1] += a * (u_im - st[1]);
            u_re = st[0];
            u_im = st[1];
        }
        let z_re = u_re;
        let z_im = u_im;

        // 相邻样点相位差 → 瞬时频偏（幅度过低时保持上一次频率）
        let prod_re = z_re * self.prev_re + z_im * self.prev_im;
        let prod_im = z_im * self.prev_re - z_re * self.prev_im;
        self.prev_re = z_re;
        self.prev_im = z_im;
        let amp2 = z_re * z_re + z_im * z_im;
        if amp2 > 1e-8 && prod_re * prod_re + prod_im * prod_im > 1e-16 {
            let dphi = prod_im.atan2(prod_re);
            let freq = (F_CENTER + dphi * self.fs / (2.0 * PI)).clamp(F_BLACK - 300.0, F_WHITE + 300.0);
            self.freq_smooth += 0.12 * (freq - self.freq_smooth);
        }
        self.last_freq = self.freq_smooth;
        let in_sync = amp2 > 1e-8 && (self.freq_smooth - F_SYNC).abs() < 30.0;
        if self.state != DecState::Scanning && self.since_publish % 16 == 0 {
            self.sync_total += 1;
            if in_sync {
                self.sync_hits += 1;
            }
        }

        let ch = self.spec.ch_ms;
        let total = 3.0 * ch;
        if self.state == DecState::Scanning {
            // 扫描态只按时间推进 R / G / B 像素，深灰像素落在 1500 Hz 也不打断扫描
            self.scan_ms += dt;
            if self.scan_ms >= total {
                self.state = DecState::WaitLine;
                self.row = (self.row + 1).min(self.spec.height);
                self.sync_run_ms = 0.0;
                self.publish();
            } else if self.scan_ms >= 0.0 {
                let val = ((self.freq_smooth - F_BLACK) / BW).clamp(0.0, 1.0);
                let byte = (val * 255.0).round() as u8;
                let w = self.spec.width;
                if self.picture_mode == "fax" {
                    let px = ((self.scan_ms / total) * w as f64).floor() as u32;
                    let px = px.min(w - 1);
                    if self.row < self.spec.height {
                        let i = ((self.row * w + px) * 3) as usize;
                        self.buf[i..i + 3].copy_from_slice(&[byte, byte, byte]);
                    }
                } else {
                    let seg = (self.scan_ms / ch).floor() as usize;
                    let frac = (self.scan_ms - seg as f64 * ch) / ch;
                    let px = (frac * w as f64).floor() as u32;
                    let px = px.min(w - 1);
                    if self.row < self.spec.height && seg < 3 {
                        let i = ((self.row * w + px) * 3 + seg as u32) as usize;
                        self.buf[i] = byte;
                    }
                }
            }
        } else if in_sync {
            // 等待态：累计 1500 Hz 同步脉冲时长
            self.sync_run_ms += dt;
        } else {
            // 同步脉冲结束：按持续时长区分帧同步（长）与行同步（短）
            if self.sync_run_ms >= self.frame_thresh_ms {
                // 保留上一帧完整画面，新帧逐行覆盖（避免帧同步瞬间闪黑）
                self.row = 0;
                self.frames = self.frames.wrapping_add(1);
                self.state = DecState::WaitLine;
                self.scan_ms = 0.0;
                self.publish();
            } else if self.sync_run_ms >= self.line_thresh_ms && self.state == DecState::WaitLine {
                self.state = DecState::Scanning;
                // 补偿三级低通的群延迟，使像素水平位置与发射端对齐
                self.scan_ms = -self.group_delay_ms;
            }
            self.sync_run_ms = 0.0;
        }
        self.since_publish = (self.since_publish + 1) % 4096;
    }
}

impl Processor for RadioImageDecoder {
    fn process(&mut self, inputs: Vec<Option<Signal>>, ctx: &ProcessCtx) -> Result<Vec<Signal>, String> {
        let frames = ctx.frames_for(self.desc.sample_rate);
        let mut out = Signal::silence(&self.desc, frames);
        let src = inputs.first().and_then(|s| s.as_ref());
        let g = self.gain;
        for f in 0..frames {
            let x = match src.map(|s| &s.data) {
                Some(Data::Real(v)) => v.get(f).copied().unwrap_or(0.0) as f64,
                Some(Data::Complex(v)) => v.get(f).map(|z| z.re as f64).unwrap_or(0.0),
                _ => 0.0,
            } * g;
            self.step_sample(x);
            if let Data::Real(v) = &mut out.data {
                v[f] = x as f32;
            }
        }
        Ok(vec![out])
    }

    fn set_param(&mut self, key: &str, value: f64) {
        if key == "gain" {
            self.gain = value;
        }
    }

    fn image(&self) -> Option<Arc<DecodedImage>> {
        self.published.clone()
    }

    fn readings(&self) -> HashMap<String, f64> {
        let mut m = HashMap::new();
        m.insert("freq_hz".into(), self.last_freq);
        m.insert("sync_quality".into(), self.sync_quality as f64);
        m.insert("progress".into(), (self.row as f64 / self.spec.height as f64).clamp(0.0, 1.0));
        m.insert("frames".into(), self.frames as f64);
        m.insert("image_version".into(), self.version as f64);
        m
    }
}
