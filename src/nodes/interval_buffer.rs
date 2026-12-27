//! 输出类汇点：音程缓存器（音程编辑器的反算）。
//!
//! 接收「最接近音程」或「音程编辑器」输出的音程数据流，把持续算出的接近音程按时间与时长
//! 合并记录为音符片段（start_s / dur_s / midi / semitone / cents / confidence），
//! 供窗口以钢琴卷帘时间轴查看，并可一键写回音程编辑器的乐谱参数。

use super::*;
use crate::engine::{IntervalBufferData, IntervalNote};
use std::collections::HashMap;
use std::sync::Arc;

pub struct IntervalBuffer {
    min_conf: f32,
    min_hold_s: f64,
    max_notes: usize,
    t_s: f64,
    /// 当前末尾音符是否仍在持续累积
    open: bool,
    sum_cents: f64,
    sum_conf: f64,
    data: IntervalBufferData,
    version: u64,
}

impl IntervalBuffer {
    pub fn new(p: &Params, input_descs: &[Option<Descriptor>]) -> Result<Self, String> {
        let _ind = desc_at(input_descs, 0)?;
        Ok(Self {
            min_conf: p.f("min_conf", 0.35).clamp(0.0, 1.0) as f32,
            min_hold_s: (p.i("hold_ms", 120).clamp(20, 1000) as f64) / 1000.0,
            max_notes: p.i("max_notes", 2048).clamp(64, 16384) as usize,
            t_s: 0.0,
            open: false,
            sum_cents: 0.0,
            sum_conf: 0.0,
            data: IntervalBufferData::default(),
            version: 0,
        })
    }

    /// 结束当前末尾音符；若持续时长不足最短音符门限则丢弃为抖动。
    fn close_open(&mut self) {
        if !self.open {
            return;
        }
        self.open = false;
        if let Some(last) = self.data.notes.last() {
            if last.dur_s() < self.min_hold_s {
                self.data.notes.pop();
                self.data.total_notes = self.data.total_notes.saturating_sub(1);
            }
        }
    }
}

impl Processor for IntervalBuffer {
    fn process(&mut self, inputs: Vec<Option<Signal>>, ctx: &ProcessCtx) -> Result<Vec<Signal>, String> {
        self.t_s += ctx.slice_ms / 1000.0;
        self.data.duration_s = self.t_s;
        let mut touched = false;
        for sig in inputs.iter().flatten() {
            if let Data::Interval(iv) = &sig.data {
                touched = true;
                self.data.frames_seen += 1;
                self.data.current = *iv;
                let valid = iv.active && iv.confidence >= self.min_conf;
                if valid {
                    let same = self.open
                        && self
                            .data
                            .notes
                            .last()
                            .map(|n| n.midi == iv.midi)
                            .unwrap_or(false);
                    if same {
                        if let Some(last) = self.data.notes.last_mut() {
                            last.end_s = self.t_s;
                            last.frames += 1;
                            self.sum_cents += iv.cents as f64;
                            self.sum_conf += iv.confidence as f64;
                            last.cents = (self.sum_cents / last.frames as f64) as f32;
                            last.confidence = (self.sum_conf / last.frames as f64) as f32;
                        }
                    } else {
                        self.close_open();
                        let note = IntervalNote {
                            midi: iv.midi,
                            semitone: iv.semitone,
                            cents: iv.cents,
                            confidence: iv.confidence,
                            start_s: self.t_s,
                            end_s: self.t_s,
                            frames: 1,
                        };
                        self.sum_cents = iv.cents as f64;
                        self.sum_conf = iv.confidence as f64;
                        self.data.notes.push(note);
                        self.data.counts[(iv.midi as usize) % 12] += 1;
                        self.data.total_notes += 1;
                        self.open = true;
                    }
                } else {
                    self.close_open();
                    self.data.rest_frames += 1;
                }
                let excess = self.data.notes.len().saturating_sub(self.max_notes);
                if excess > 0 {
                    self.data.notes.drain(0..excess);
                }
            }
        }
        if touched {
            self.version += 1;
            self.data.version = self.version;
        }
        Ok(Vec::new())
    }

    fn finish(&mut self, _ctx: &ProcessCtx) -> Result<(), String> {
        self.close_open();
        Ok(())
    }

    fn interval_buffer(&self) -> Option<Arc<IntervalBufferData>> {
        Some(Arc::new(self.data.clone()))
    }

    fn readings(&self) -> HashMap<String, f64> {
        let mut m = HashMap::new();
        m.insert("已录时长".into(), self.data.duration_s);
        m.insert("已存音符".into(), self.data.notes.len() as f64);
        m.insert("累计音符".into(), self.data.total_notes as f64);
        m.insert("休止帧".into(), self.data.rest_frames as f64);
        let c = self.data.current;
        if c.active {
            m.insert("当前音高".into(), c.midi as f64);
            m.insert("当前音程".into(), c.semitone as f64);
            m.insert("音分偏差".into(), c.cents as f64);
            m.insert("置信度".into(), c.confidence as f64);
        }
        m
    }
}
