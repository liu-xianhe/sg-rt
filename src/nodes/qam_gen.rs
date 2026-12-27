//! 数字调制源（QPSK / MQAM / MPSK）：生成带升余弦符号过渡与信道损伤的复基带 I/Q 流，
//! 供「频域输出 · 星座图」直接观测离散星座点云。

use super::dsp::Rng;
use super::*;
use std::f64::consts::PI;

pub struct QamGen {
    desc: Descriptor,
    modulation: String,
    bits: u32,
    symbol_rate: f64,
    /// 符号边界升余弦过渡宽度（以符号周期为单位）
    transition: f64,
    noise_sigma: f64,
    phase_deg: f32,
    freq_offset: f64,
    amp: f32,
    fs: f64,
    sym_rng: Rng,
    noise_rng: Rng,
    prev_symbol: Complex32,
    curr_symbol: Complex32,
    curr_sym_index: i64,
    sample_index: u64,
}

impl QamGen {
    pub fn new(p: &Params, outputs: &[Option<Descriptor>]) -> Result<Self, String> {
        let desc = out_desc_at(outputs, 0)?;
        let modulation = p.s("modulation", "16qam");
        let bits = match modulation.as_str() {
            "qpsk" => 2,
            "16qam" | "16psk" => 4,
            "64qam" => 6,
            "8psk" => 3,
            other => return Err(format!("未知数字调制方式：{other}")),
        };
        let fs = desc.sample_rate;
        let symbol_rate = p.f("symbol_rate", 2400.0).clamp(100.0, fs.max(100.0));
        let rolloff = p.f("rolloff", 0.35).clamp(0.05, 1.0);
        let noise_db = p.f("noise_db", -32.0).clamp(-80.0, 0.0);
        let seed = p.i("seed", 7).max(0) as u64;
        let mut sym_rng = Rng::new(seed ^ 0x5A17_D3B1);
        let first = Self::map_symbol(&mut sym_rng, &modulation, bits);
        Ok(Self {
            desc,
            modulation,
            bits,
            symbol_rate,
            // α 越大符号边界过渡越平滑、占用符号比例越高
            transition: (0.05 + 0.35 * rolloff).clamp(0.05, 0.4),
            // 噪声总能量 10^(db/10)，I/Q 各分一半 → 每路标准差 10^(db/20)/√2
            noise_sigma: 10.0_f64.powf(noise_db / 20.0) / 2.0_f64.sqrt(),
            phase_deg: p.f("phase_deg", 0.0) as f32,
            freq_offset: p.f("freq_offset", 0.0),
            amp: p.f("amp", 0.9) as f32,
            fs,
            sym_rng,
            noise_rng: Rng::new(seed ^ 0xA3C5_9E21),
            prev_symbol: first,
            curr_symbol: first,
            curr_sym_index: 0,
            sample_index: 0,
        })
    }

    /// 生成平均符号能量归一为 1 的调制符号。
    fn map_symbol(rng: &mut Rng, modulation: &str, bits: u32) -> Complex32 {
        let raw = (rng.next_u64() >> 32) & ((1u64 << bits) - 1);
        match modulation {
            "qpsk" => {
                let i = if raw & 1 == 0 { 1.0 } else { -1.0 };
                let q = if raw & 2 == 0 { 1.0 } else { -1.0 };
                Complex32::new((i / 2.0_f32.sqrt()) as f32, (q / 2.0_f32.sqrt()) as f32)
            }
            "16qam" => {
                let lv = |x: u64| -> f32 { ((2 * (x as i64) - 3) as f32) / 10.0_f32.sqrt() };
                Complex32::new(lv(raw & 3), lv((raw >> 2) & 3))
            }
            "64qam" => {
                let lv = |x: u64| -> f32 { ((2 * (x as i64) - 7) as f32) / 42.0_f32.sqrt() };
                Complex32::new(lv(raw & 7), lv((raw >> 3) & 7))
            }
            "8psk" => {
                let a = ((raw as f64 + 0.5) * PI / 4.0) as f32;
                Complex32::new(a.cos(), a.sin())
            }
            "16psk" => {
                let a = ((raw as f64 + 0.5) * PI / 8.0) as f32;
                Complex32::new(a.cos(), a.sin())
            }
            _ => Complex32::new(1.0, 0.0),
        }
    }

    fn advance_to_symbol(&mut self, k: i64) {
        while self.curr_sym_index < k {
            self.prev_symbol = self.curr_symbol;
            self.curr_symbol = Self::map_symbol(&mut self.sym_rng, &self.modulation, self.bits);
            self.curr_sym_index += 1;
        }
    }
}

impl Processor for QamGen {
    fn process(&mut self, _inputs: Vec<Option<Signal>>, ctx: &ProcessCtx) -> Result<Vec<Signal>, String> {
        let frames = ctx.frames_for(self.desc.sample_rate);
        let mut out = Signal::silence(&self.desc, frames);
        let Data::Complex(buf) = &mut out.data else {
            return Ok(vec![out]);
        };
        let sps = self.fs / self.symbol_rate;
        let trans = self.transition;
        for f in 0..frames {
            let n = self.sample_index + f as u64;
            let t_sym = n as f64 / sps;
            let k = t_sym.floor() as i64;
            self.advance_to_symbol(k);
            let frac = t_sym - k as f64;
            let mut z = if frac < trans {
                let a = 0.5 - 0.5 * (PI * frac / trans).cos();
                self.prev_symbol * (1.0 - a as f32) + self.curr_symbol * (a as f32)
            } else {
                self.curr_symbol
            };
            // 复高斯噪声（实、虚独立）
            z += Complex32::new(
                (self.noise_rng.gauss() * self.noise_sigma) as f32,
                (self.noise_rng.gauss() * self.noise_sigma) as f32,
            );
            let angle = self.phase_deg as f64 * PI / 180.0
                + 2.0 * PI * self.freq_offset * (n as f64) / self.fs;
            let rot = Complex32::new(angle.cos() as f32, angle.sin() as f32);
            buf[f] = z * rot * self.amp;
        }
        self.sample_index += frames as u64;
        Ok(vec![out])
    }

    fn set_param(&mut self, key: &str, value: f64) {
        match key {
            "phase_deg" => self.phase_deg = value as f32,
            "amp" => self.amp = value as f32,
            "freq_offset" => self.freq_offset = value,
            _ => {}
        }
    }

    fn readings(&self) -> std::collections::HashMap<String, f64> {
        let mut m = std::collections::HashMap::new();
        m.insert("symbol_rate".into(), self.symbol_rate);
        m.insert("sps".into(), self.fs / self.symbol_rate);
        m.insert("sample_index".into(), self.sample_index as f64);
        m
    }
}
