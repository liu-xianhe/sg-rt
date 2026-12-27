//! 输出类汇点：长时波形记录器与 3D 时域频谱图。
//!
//! - 从播放开始持续记录输入波形，直至「复位」重新构建引擎时清空；时间轴一直增长。
//! - 长时波形以等效采样率 `record_rate` 存成分块 `Arc<Vec<f32>>`，超出 `capacity_s` 时
//!   自动按倍率抽稀旧数据（时间轴仍从 0 连续），并另保留最近约 0.68 s 的原始样点供细节放大。
//! - 同时按 FFT 逐 hop 生成瀑布 / 3D 频谱行（dBFS），历史行无限增长（按 64 行分块 Arc 共享），
//!   直到「复位」清空，供「波形记录器」与「3D 时域频谱图」窗口显示。

use super::*;
use crate::engine::RecorderData;
use rustfft::FftPlanner;
use std::collections::VecDeque;
use std::sync::Arc;

const CHUNK: usize = 4096;
const WF_CHUNK: usize = 64;

pub struct RecorderNode {
    fs: f64,
    sample_dt: f64,
    capacity_s: f64,
    coarse_dt: f64,
    acc_s: f64,
    coarse_chunks: Vec<Arc<Vec<f32>>>,
    coarse_len: usize,
    fine: VecDeque<f32>,
    fine_cap: usize,
    raw_ring: VecDeque<f32>,
    fft_size: usize,
    fft: Arc<dyn rustfft::Fft<f32>>,
    win: Vec<f32>,
    wf_hop: usize,
    wf_cols: usize,
    wf_acc: usize,
    wf_chunks: Vec<Arc<Vec<Arc<Vec<f32>>>>>,
    wf_rows: usize,
    frames_seen: u64,
    version: u64,
}

impl RecorderNode {
    pub fn new(p: &Params, inputs: &[Option<Descriptor>]) -> Result<Self, String> {
        let ind = inputs
            .first()
            .and_then(|d| d.clone())
            .unwrap_or_else(|| Descriptor::stream(Format::Real, 1, 48000.0));
        let fs = ind.sample_rate.max(1.0);
        let record_rate = p.f("record_rate", 8000.0).clamp(500.0, 96000.0);
        let capacity_s = p.f("capacity_s", 600.0).clamp(10.0, 7200.0);
        let fft_size = (p.i("fft_size", 1024).max(128) as usize).next_power_of_two().min(8192);
        let wf_cols = (p.i("wf_cols", 128) as usize).clamp(16, 512);
        let mut planner = FftPlanner::<f32>::new();
        let fft = planner.plan_fft_forward(fft_size);
        let win: Vec<f32> = (0..fft_size)
            .map(|i| {
                (0.5 - 0.5 * (2.0 * std::f64::consts::PI * i as f64 / (fft_size - 1).max(1) as f64).cos()) as f32
            })
            .collect();
        let fine_cap = (fs * 0.68).round() as usize;
        Ok(Self {
            sample_dt: 1.0 / fs,
            fs,
            capacity_s,
            coarse_dt: 1.0 / record_rate,
            acc_s: 0.0,
            coarse_chunks: Vec::new(),
            coarse_len: 0,
            fine: VecDeque::with_capacity(fine_cap),
            fine_cap,
            raw_ring: VecDeque::with_capacity(fft_size),
            fft_size,
            fft,
            win,
            // 瀑布行按约 60 行/秒取样（且与 FFT 窗保持重叠），历史无限增长
            wf_hop: ((fs / 60.0).round() as usize).max(fft_size / 8).max(1),
            wf_cols,
            wf_acc: 0,
            wf_chunks: Vec::new(),
            wf_rows: 0,
            frames_seen: 0,
            version: 0,
        })
    }

    fn push_coarse(&mut self, x: f32) {
        if self.coarse_chunks.last().map(|c| c.len() >= CHUNK).unwrap_or(true) {
            self.coarse_chunks.push(Arc::new(Vec::with_capacity(CHUNK)));
        }
        let idx = self.coarse_chunks.len() - 1;
        // 只在当前未满块上写时复制；已满块与历史块由 Arc 共享，快照零拷贝
        let mut chunk = (*self.coarse_chunks[idx]).clone();
        chunk.push(x);
        self.coarse_chunks[idx] = Arc::new(chunk);
        self.coarse_len += 1;
    }

    fn maybe_decimate(&mut self) {
        while self.coarse_len > 2 && self.coarse_len as f64 * self.coarse_dt > self.capacity_s {
            let mut kept = Vec::with_capacity(self.coarse_len / 2 + 1);
            let mut idx = 0usize;
            for chunk in &self.coarse_chunks {
                for &v in chunk.iter() {
                    if idx % 2 == 0 {
                        kept.push(v);
                    }
                    idx += 1;
                }
            }
            self.coarse_chunks = kept.chunks(CHUNK).map(|c| Arc::new(c.to_vec())).collect();
            self.coarse_len = kept.len();
            self.coarse_dt *= 2.0;
        }
    }

    fn push_waterfall_row(&mut self) {
        let mut buf: Vec<Complex32> = self
            .raw_ring
            .iter()
            .enumerate()
            .map(|(i, &s)| Complex32::new(s * self.win.get(i).copied().unwrap_or(1.0), 0.0))
            .collect();
        self.fft.process(&mut buf);
        let half = (self.fft_size / 2).max(1);
        let scale = 2.0 / self.fft_size as f32;
        let mut row = Vec::with_capacity(self.wf_cols);
        for j in 0..self.wf_cols {
            let lo = j * half / self.wf_cols;
            let hi = ((j + 1) * half / self.wf_cols).max(lo + 1).min(half);
            let m = if lo < half {
                buf[lo..hi].iter().fold(0.0f32, |a, z| a.max(z.norm() * scale))
            } else {
                0.0
            };
            let db = if m <= 1e-9 { -100.0 } else { (20.0 * m.log10()).clamp(-100.0, 0.0) };
            row.push(db);
        }
        // 与长时波形相同的 COW 分块：历史行无限保留、已满块快照零拷贝
        let row = Arc::new(row);
        if self.wf_chunks.last().map(|c| c.len() >= WF_CHUNK).unwrap_or(true) {
            self.wf_chunks.push(Arc::new(Vec::with_capacity(WF_CHUNK)));
        }
        let idx = self.wf_chunks.len() - 1;
        let mut chunk = (*self.wf_chunks[idx]).clone();
        chunk.push(row);
        self.wf_chunks[idx] = Arc::new(chunk);
        self.wf_rows += 1;
    }

    fn push_sample(&mut self, raw: f32) {
        let x = if raw.is_finite() { raw.clamp(-8.0, 8.0) } else { 0.0 };
        if self.fine.len() >= self.fine_cap {
            self.fine.pop_front();
        }
        self.fine.push_back(x);

        self.acc_s += self.sample_dt;
        if self.acc_s >= self.coarse_dt {
            self.acc_s -= self.coarse_dt;
            if self.acc_s >= self.coarse_dt {
                self.acc_s = 0.0;
            }
            self.push_coarse(x);
        }

        self.raw_ring.push_back(x);
        if self.raw_ring.len() > self.fft_size {
            self.raw_ring.pop_front();
        }
        self.wf_acc += 1;
        if self.wf_acc >= self.wf_hop && self.raw_ring.len() == self.fft_size {
            self.wf_acc = 0;
            self.push_waterfall_row();
        }
    }
}

impl Processor for RecorderNode {
    fn process(&mut self, inputs: Vec<Option<Signal>>, ctx: &ProcessCtx) -> Result<Vec<Signal>, String> {
        let frames = ctx.frames_for(self.fs);
        let ch = inputs.first().and_then(|s| s.as_ref()).map(|s| s.desc.channels.max(1)).unwrap_or(1);
        if let Some(sig) = inputs.first().and_then(|s| s.as_ref()) {
            match &sig.data {
                Data::Real(v) => {
                    for f in 0..frames {
                        self.push_sample(v.get(f * ch).copied().unwrap_or(0.0));
                    }
                }
                Data::Complex(v) => {
                    for f in 0..frames {
                        self.push_sample(v.get(f * ch).map(|z| z.re).unwrap_or(0.0));
                    }
                }
                // 谱帧输入：取第 0 频点的幅度包络作为波形记录
                Data::Spectrum(rows) => {
                    for row in rows.iter().take(frames.max(1)) {
                        let m = row.first().map(|z| z.norm()).unwrap_or(0.0);
                        self.push_sample(m.min(8.0));
                    }
                }
                _ => {}
            }
        }
        self.frames_seen += frames as u64;
        self.version = self.version.wrapping_add(1);
        self.maybe_decimate();
        Ok(Vec::new())
    }

    fn recording(&self) -> Option<Arc<RecorderData>> {
        let duration_s = self.frames_seen as f64 / self.fs;
        Some(Arc::new(RecorderData {
            version: self.version,
            sample_rate: self.fs as f32,
            duration_s,
            coarse_dt: self.coarse_dt,
            coarse_chunks: self.coarse_chunks.clone(),
            coarse_len: self.coarse_len,
            fine: Arc::new(self.fine.iter().copied().collect()),
            fine_start_s: (duration_s - self.fine.len() as f64 / self.fs).max(0.0),
            wf_chunks: self.wf_chunks.clone(),
            wf_rows: self.wf_rows,
            wf_hop_s: self.wf_hop as f64 / self.fs,
            db_min: -100.0,
            db_max: 0.0,
            frames_seen: self.frames_seen,
        }))
    }

    fn readings(&self) -> std::collections::HashMap<String, f64> {
        let mut m = std::collections::HashMap::new();
        m.insert("已录时长".into(), self.frames_seen as f64 / self.fs);
        m.insert("粗采样率".into(), 1.0 / self.coarse_dt);
        m.insert("瀑布行数".into(), self.wf_rows as f64);
        m
    }
}
