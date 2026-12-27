//! 输出类汇点：五度图（Circle of Fifths）。
//!
//! 接收「音程数据」流（来自音程编辑器的 pitch 端口，或「最接近音程」检测节点），
//! 以五度圈顺时针每格 +7 半音（纯五度）排列十二音级，记录历史强度、音程变化连线与最近音高轨迹，
//! 并把快照回传遥测供节点卡片与独立窗口绘制。

use super::*;
use crate::engine::{FifthData, FifthLink};
use std::collections::HashMap;
use std::sync::Arc;

pub struct FifthCircle {
    root_midi: u8,
    decay: f32,
    persist: bool,
    link_mode: u8,
    link_keep: usize,
    data: FifthData,
    version: u64,
}

impl FifthCircle {
    pub fn new(p: &Params, input_descs: &[Option<Descriptor>]) -> Result<Self, String> {
        let _ind = desc_at(input_descs, 0)?;
        let root_midi = p.i("root_midi", 69).clamp(24, 96) as u8;
        let link_mode = p.i("link_mode", 1).clamp(0, 2) as u8;
        let link_keep = p.i("link_keep", 24).clamp(1, 128) as usize;
        Ok(Self {
            root_midi,
            decay: p.f("decay", 0.985).clamp(0.8, 0.999) as f32,
            persist: p.b("persist", true),
            link_mode,
            link_keep,
            data: FifthData {
                root_midi,
                persist: p.b("persist", true),
                link_mode,
                link_keep,
                ..Default::default()
            },
            version: 0,
        })
    }
}

impl Processor for FifthCircle {
    fn process(&mut self, inputs: Vec<Option<Signal>>, _ctx: &ProcessCtx) -> Result<Vec<Signal>, String> {
        let mut touched = false;
        for sig in inputs.iter().flatten() {
            if let Data::Interval(iv) = &sig.data {
                touched = true;
                self.data.frames_seen += 1;
                let prev = self.data.current;
                let mut cur = *iv;
                // 以本节点设定的参考音重算半音距离，便于不同基准的上游统一显示
                cur.semitone = if cur.active {
                    cur.midi as i32 - self.root_midi as i32
                } else {
                    0
                };
                self.data.current = cur;

                if self.persist {
                    for w in &mut self.data.weights {
                        *w = (*w * self.decay).max(0.0);
                    }
                    for l in &mut self.data.links {
                        l.strength *= self.decay;
                    }
                } else {
                    self.data.weights = [0.0; 12];
                    self.data.links.clear();
                    self.data.trail.clear();
                }

                if cur.active {
                    let pc = cur.pitch_class();
                    let step = if self.persist { 1.0 - self.decay } else { 1.0 };
                    self.data.weights[pc] = (self.data.weights[pc] + step).min(1.0);

                    // 变化连线：前一个有效音程 → 当前音程（音高真正变化时记录）
                    if self.link_mode > 0 && prev.active && prev.midi != cur.midi {
                        let link = FifthLink {
                            from_pc: prev.pitch_class(),
                            to_pc: pc,
                            from_midi: prev.midi,
                            to_midi: cur.midi,
                            semitone: cur.midi as i32 - prev.midi as i32,
                            strength: 1.0,
                            seq: self.data.link_count + 1,
                        };
                        self.data.link_count += 1;
                        self.data.links.push(link);
                        while self.data.links.len() > self.link_keep {
                            self.data.links.remove(0);
                        }
                    }

                    let changed = self
                        .data
                        .trail
                        .last()
                        .map(|last| last.midi != cur.midi || last.active != cur.active)
                        .unwrap_or(true);
                    if changed {
                        self.data.trail.push(cur);
                        let trail_cap = if self.persist { 48 } else { 18 };
                        if self.data.trail.len() > trail_cap {
                            self.data.trail.remove(0);
                        }
                    }
                } else if let Some(last) = self.data.trail.last_mut() {
                    *last = cur;
                }
            }
        }
        if touched {
            self.version += 1;
            self.data.version = self.version;
        }
        Ok(Vec::new())
    }

    fn fifth(&self) -> Option<Arc<FifthData>> {
        Some(Arc::new(self.data.clone()))
    }

    fn readings(&self) -> HashMap<String, f64> {
        let mut m = HashMap::new();
        let c = self.data.current;
        m.insert("参考音".into(), self.root_midi as f64);
        m.insert("画面帧".into(), self.data.frames_seen as f64);
        m.insert("变化连线".into(), self.data.link_count as f64);
        if c.active {
            m.insert("当前音高".into(), c.midi as f64);
            m.insert("当前音程".into(), c.semitone as f64);
            m.insert("音分偏差".into(), c.cents as f64);
            m.insert("置信度".into(), c.confidence as f64);
        }
        m
    }
}
