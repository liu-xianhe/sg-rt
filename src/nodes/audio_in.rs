//! 实时音频输入节点：从声卡采集环里取设备采样，线性重采样到节点声明的采样率。
//! 支持两条独立输入源：`audio_input`（麦克风 / 线路输入）与
//! `system_audio_input`（Windows WASAPI 环回，采集系统内部正在播放的声音）。

use super::*;
use std::collections::VecDeque;

use super::dsp::db_to_lin;

fn create_with(
    p: &Params,
    outputs: &[Option<Descriptor>],
    loopback: bool,
) -> Result<Box<dyn Processor>, String> {
    let desc = out_desc_at(outputs, 0)?;
    if desc.format != Format::Real {
        return Err("音频输入节点只输出实数流".into());
    }
    Ok(Box::new(AudioInput {
        desc,
        gain: db_to_lin(p.f("gain_db", 0.0)) as f32,
        loopback,
        dev_ch: 1,
        dev_rate: 48000.0,
        device_seen: false,
        buf: VecDeque::new(),
        cursor: 0.0,
        peak: 0.0,
        rms_acc: 0.0,
        frames_seen: 0,
    }))
}

/// 麦克风 / 线路输入（`audio_input`）。
pub fn create(
    _node: &Node,
    p: &Params,
    outputs: &[Option<Descriptor>],
) -> Result<Box<dyn Processor>, String> {
    create_with(p, outputs, false)
}

/// 系统内部声音输入（`system_audio_input`，WASAPI loopback）。
pub fn create_loopback(
    _node: &Node,
    p: &Params,
    outputs: &[Option<Descriptor>],
) -> Result<Box<dyn Processor>, String> {
    create_with(p, outputs, true)
}

struct AudioInput {
    desc: Descriptor,
    gain: f32,
    loopback: bool,
    dev_ch: usize,
    dev_rate: f64,
    device_seen: bool,
    /// 设备原采样率的交织缓冲
    buf: VecDeque<f32>,
    /// 以设备帧为单位的分数读取游标（相对 buf 起始）
    cursor: f64,
    peak: f32,
    rms_acc: f64,
    frames_seen: u64,
}

impl AudioInput {
    fn pull(&mut self, want_samples: usize) {
        let want = want_samples.max(self.dev_ch * 8);
        let (samples, rate, ch) = if self.loopback {
            crate::bus::pop_loopback(want)
        } else {
            crate::bus::pop_input(want)
        };
        if !samples.is_empty() || rate != self.dev_rate || ch != self.dev_ch {
            self.dev_rate = rate.max(1.0);
            self.dev_ch = ch.max(1);
            self.device_seen = true;
        }
        self.buf.extend(samples);
    }

    fn buf_frames(&self) -> usize {
        self.buf.len() / self.dev_ch.max(1)
    }

    fn sample(&self, frame: usize, ch: usize) -> f32 {
        let base = frame * self.dev_ch + (ch % self.dev_ch);
        self.buf.get(base).copied().unwrap_or(0.0)
    }
}

impl Processor for AudioInput {
    fn process(&mut self, _inputs: Vec<Option<Signal>>, ctx: &ProcessCtx) -> Result<Vec<Signal>, String> {
        let frames = ctx.frames_for(self.desc.sample_rate);
        let ch = self.desc.channels;
        let mut out = Signal::silence(&self.desc, frames);
        let ratio = self.dev_rate / self.desc.sample_rate.max(1.0);

        // 需要的设备采样上限（含一个插值余量）
        let want_frames = (self.cursor + ratio * frames as f64).ceil() as usize + 2;
        let have_frames = self.buf_frames();
        if want_frames > have_frames {
            let need_samples = (want_frames - have_frames) * self.dev_ch;
            self.pull(need_samples);
        }

        let mut cursor = self.cursor;
        let avail_frames = self.buf_frames() as f64;
        if let Data::Real(v) = &mut out.data {
            for f in 0..frames {
                if cursor >= avail_frames {
                    // 暂时没有采集数据：输出静音并等待（不推进时间线）
                    break;
                }
                let i0 = cursor.floor() as usize;
                let frac = (cursor - i0 as f64) as f32;
                let i1 = if (i0 + 1) as f64 <= avail_frames { i0 + 1 } else { i0 };
                for c in 0..ch {
                    let a = self.sample(i0, c);
                    let b = self.sample(i1, c);
                    let x = (a + (b - a) * frac) * self.gain;
                    v[f * ch + c] = x;
                    let ax = x.abs();
                    self.peak = self.peak.max(ax);
                    self.rms_acc += (x as f64) * (x as f64);
                }
                self.frames_seen += 1;
                cursor += ratio;
            }
        }
        // 丢掉已经消费的整数帧
        let consumed = (cursor.floor() as usize).min(self.buf_frames());
        if consumed > 0 {
            let n = consumed * self.dev_ch;
            self.buf.drain(..n.min(self.buf.len()));
            cursor -= consumed as f64;
        }
        self.cursor = cursor.max(0.0);
        Ok(vec![out])
    }

    fn set_param(&mut self, key: &str, value: f64) {
        if key == "gain_db" {
            self.gain = db_to_lin(value) as f32;
        }
    }

    fn readings(&self) -> HashMap<String, f64> {
        let mut m = HashMap::new();
        m.insert("frames".into(), self.frames_seen as f64);
        m.insert("device_rate".into(), if self.device_seen { self.dev_rate } else { 0.0 });
        m.insert("peak_db".into(), if self.peak > 1e-9 { 20.0 * (self.peak as f64).log10() } else { -240.0 });
        let rms = if self.frames_seen > 0 { (self.rms_acc / self.frames_seen as f64).sqrt() } else { 0.0 };
        m.insert("rms_db".into(), if rms > 1e-9 { 20.0 * rms.log10() } else { -240.0 });
        m
    }
}
