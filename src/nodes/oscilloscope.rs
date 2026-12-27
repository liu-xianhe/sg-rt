//! 输出类汇点：示波器（支持波形暂留与逐次叠加渐淡）。
//!
//! 一次「采集」按触发条件捕获一段定长波形；开启波形暂留后，新采集与历史采集叠加，
//! 且每来一次新采集，所有旧波形亮度乘以淡出系数（第一次变淡、第二次更淡……），
//! 超出「暂留深度」时淘汰最旧一条。关闭暂留时每次只显示最新一次采集。

use super::*;
use crate::engine::{ScopeData, ScopeTrace};
use std::collections::VecDeque;
use std::sync::Arc;

/// 每条采集迹线的固定抽样点数（便于多层叠加与零拷贝遥测）。
pub const SCOPE_POINTS: usize = 512;
/// 边沿触发时的预触发占比（触发点位于窗口 25% 处）。
const PRE_FRAC: f32 = 0.25;
const MAX_RING: usize = 262_144;

pub struct Oscilloscope {
    persist: bool,
    depth: usize,
    fade: f32,
    time_ms: f32,
    trigger: u8,
    level: f32,
    hold_ms: f32,
    fs: f64,
    ring: VecDeque<f32>,
    ring_cap: usize,
    elapsed_s: f64,
    last_cap_s: f64,
    prev: f32,
    version: u64,
    data: ScopeData,
    cached: Option<Arc<ScopeData>>,
}

impl Oscilloscope {
    pub fn new(p: &Params, input_descs: &[Option<Descriptor>]) -> Result<Self, String> {
        let d = desc_at(input_descs, 0)?;
        let persist = p.b("persist", true);
        let depth = p.i("depth", 8).clamp(1, 32) as usize;
        let fade = p.f("fade", 0.68).clamp(0.2, 0.95) as f32;
        let time_ms = p.f("time_ms", 20.0).clamp(1.0, 500.0) as f32;
        let trigger = match p.s("trigger", "auto").as_str() {
            "rise" => 1,
            "fall" => 2,
            "free" => 3,
            _ => 0,
        };
        let level = p.f("level", 0.0).clamp(-1.0, 1.0) as f32;
        let hold_ms = p.f("hold_ms", 120.0).clamp(10.0, 2000.0) as f32;
        let v_range = p.f("v_range", 1.0).clamp(0.05, 4.0) as f32;
        let fs = if d.sample_rate > 0.0 && d.sample_rate.is_finite() {
            d.sample_rate
        } else {
            48000.0
        };
        let ring_cap = (((fs * time_ms as f64 / 1000.0) * 1.3).ceil() as usize + 64).min(MAX_RING);
        Ok(Self {
            persist,
            depth,
            fade,
            time_ms,
            trigger,
            level,
            hold_ms,
            fs,
            ring: VecDeque::with_capacity(ring_cap),
            ring_cap,
            elapsed_s: 0.0,
            last_cap_s: -1e9,
            prev: 0.0,
            version: 0,
            data: ScopeData {
                persist,
                depth,
                fade,
                time_ms,
                trigger,
                level,
                hold_ms,
                v_range,
                sample_rate: fs,
                ..Default::default()
            },
            cached: None,
        })
    }

    /// 完成一次采集：旧迹线统一变淡，新迹线以 1.0 亮度叠在最上层。
    fn capture(&mut self, y: Vec<f32>, at_s: f64, trig_frac: f32) {
        self.captures_inc();
        if !self.persist {
            self.data.traces.clear();
        } else {
            for t in &mut self.data.traces {
                t.alpha *= self.fade;
            }
        }
        self.data.traces.push(ScopeTrace {
            y,
            seq: self.data.captures,
            at_s,
            trig_frac,
            alpha: 1.0,
        });
        let cap = if self.persist { self.depth } else { 1 };
        while self.data.traces.len() > cap {
            self.data.traces.remove(0);
        }
        self.version += 1;
        self.data.version = self.version;
        self.cached = Some(Arc::new(self.data.clone()));
    }

    fn captures_inc(&mut self) {
        self.data.captures += 1;
    }

    /// 从环形缓冲等距抽取一段长度为 `win` 的波形。
    fn sample_window(&self, start: usize, win: usize) -> Vec<f32> {
        let mut y = Vec::with_capacity(SCOPE_POINTS);
        let denom = (win - 1).max(1);
        for i in 0..SCOPE_POINTS {
            let s = start + (i * denom) / (SCOPE_POINTS - 1);
            y.push(self.ring.get(s).copied().unwrap_or(0.0));
        }
        y
    }
}

impl Processor for Oscilloscope {
    fn process(&mut self, inputs: Vec<Option<Signal>>, _ctx: &ProcessCtx) -> Result<Vec<Signal>, String> {
        let Some(sig) = inputs.into_iter().flatten().next() else {
            return Ok(Vec::new());
        };
        let ch = sig.desc.channels.max(1) as usize;
        let fs = if sig.desc.sample_rate > 0.0 && sig.desc.sample_rate.is_finite() {
            sig.desc.sample_rate
        } else {
            self.fs
        };
        if (fs - self.fs).abs() > 1.0 {
            self.fs = fs;
            self.data.sample_rate = fs;
            self.ring_cap = (((fs * self.time_ms as f64 / 1000.0) * 1.3).ceil() as usize + 64).min(MAX_RING);
            self.ring.clear();
            self.cached = None;
        }
        let win = ((fs * self.time_ms as f64 / 1000.0).round() as usize).clamp(16, MAX_RING / 2);
        let pre = ((win as f32 * PRE_FRAC).round() as usize).min(win - 1);
        let dt = 1.0 / fs;

        let samples: Vec<f32> = match &sig.data {
            Data::Real(v) => (0..v.len() / ch).map(|i| v[i * ch]).collect(),
            Data::Complex(v) => (0..v.len() / ch).map(|i| v[i * ch].re).collect(),
            _ => return Ok(Vec::new()),
        };

        for x in samples {
            self.ring.push_back(x);
            while self.ring.len() > self.ring_cap {
                self.ring.pop_front();
            }
            let now = self.elapsed_s;
            self.elapsed_s += dt;
            let gap_ok = (now - self.last_cap_s) * 1000.0 >= self.hold_ms as f64;
            let edge = (self.prev < self.level && x >= self.level)
                || (self.prev > self.level && x <= self.level);
            let fire = match self.trigger {
                1 | 2 => gap_ok && edge,
                _ => gap_ok,
            };
            if fire {
                match self.trigger {
                    1 | 2 => {
                        // 边沿触发：以刚到达的触发点为基准，取「预触发 + 触发后」
                        let need = pre + win;
                        if self.ring.len() >= need {
                            let start = self.ring.len() - need;
                            let y = self.sample_window(start, win);
                            self.capture(y, now, PRE_FRAC);
                            self.last_cap_s = now;
                        }
                    }
                    _ => {
                        // 自动 / 自由扫描：取最近一段完整时间窗，当前时刻在窗口末端
                        if self.ring.len() >= win {
                            let start = self.ring.len() - win;
                            let y = self.sample_window(start, win);
                            self.capture(y, now, 1.0);
                            self.last_cap_s = now;
                        }
                    }
                }
            }
            self.prev = x;
        }
        Ok(Vec::new())
    }

    fn scope(&self) -> Option<Arc<ScopeData>> {
        Some(self.cached.clone().unwrap_or_else(|| Arc::new(self.data.clone())))
    }

    fn readings(&self) -> HashMap<String, f64> {
        let mut m = HashMap::new();
        m.insert("采集次数".into(), self.data.captures as f64);
        m.insert("暂留层数".into(), self.data.traces.len() as f64);
        m.insert("暂留深度".into(), self.depth as f64);
        m.insert("采样率".into(), self.fs);
        m.insert("触发电平".into(), self.level as f64);
        m
    }
}
