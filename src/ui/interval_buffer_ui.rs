//! 「音程缓存器」输出节点的视图：将检测出的接近音程按时间 / 音高绘成钢琴卷帘，
//! 可缩放、滚动查看，并可将缓存的音符序列反算写回「音程编辑器」的乐谱参数。

use super::theme::*;
use super::tools::LogLevel;
use super::widgets;
use crate::engine::IntervalBufferData;
use crate::nodes::interval::note_label;
use egui::{Align2, Color32, Pos2, Rect, RichText, Rounding, Sense, Stroke, Ui, Vec2};
use serde_json::{json, Value};

#[derive(Clone, Debug)]
pub struct IntervalRollView {
    pub zoom: f32,
    pub start_s: f64,
    pub follow: bool,
}

impl Default for IntervalRollView {
    fn default() -> Self {
        Self {
            zoom: 1.0,
            start_s: 0.0,
            follow: true,
        }
    }
}

fn fmt_time(sec: f64) -> String {
    if sec < 60.0 {
        format!("{sec:.2}s")
    } else {
        format!("{}:{:04.1}", (sec / 60.0) as u32, sec % 60.0)
    }
}

fn pitch_color(midi: u8) -> Color32 {
    let pc = (midi as usize) % 12;
    let black = [1, 3, 6, 8, 10].contains(&pc);
    let base = if black { Color32::from_rgb(96, 64, 176) } else { Color32::from_rgb(52, 140, 196) };
    mix(base, AMBER, ((pc as f32 * 5.0) % 12.0) / 36.0)
}

/// 音高范围：按可见音符自适应，至少覆盖 12 个半音。
fn pitch_range(data: &IntervalBufferData, t0: f64, t1: f64) -> (u8, u8) {
    let mut lo = 255u8;
    let mut hi = 0u8;
    for n in &data.notes {
        if n.end_s >= t0 && n.start_s <= t1 {
            lo = lo.min(n.midi);
            hi = hi.max(n.midi);
        }
    }
    if lo > hi {
        let c = data.current;
        let mid = if c.active { c.midi } else { 69 };
        (mid.saturating_sub(6), mid.saturating_add(6).min(127))
    } else {
        (lo.saturating_sub(2), hi.saturating_add(2).min(127))
    }
}

/// 在给定矩形绘制音程钢琴卷帘时间轴；`compact = true` 用于节点卡片内嵌预览。
pub fn draw_interval_roll(
    ui: &mut Ui,
    data: &IntervalBufferData,
    start: f64,
    end: f64,
    compact: bool,
) -> egui::Response {
    let w = ui.available_width().max(120.0);
    let h = ui.available_height().max(if compact { 60.0 } else { 120.0 });
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, h), Sense::click_and_drag());
    let p = ui.painter_at(rect);
    p.rect_filled(rect, Rounding::same(5.0), Color32::from_rgb(11, 13, 17));
    p.rect_stroke(rect, Rounding::same(5.0), Stroke::new(1.0_f32, BORDER));
    let inner = rect.shrink(if compact { 5.0 } else { 8.0 });
    let left_axis = if compact { 32.0 } else { 46.0 };
    let plot = widgets::plot_rect(inner, left_axis, 4.0, if compact { 14.0 } else { 22.0 }, 5.0);
    if plot.width() < 30.0 || plot.height() < 24.0 {
        return resp;
    }
    let span = (end - start).max(1e-4);
    let (lo, hi) = pitch_range(data, start, end);
    let pitch_span = (hi - lo).max(1) as f64;
    let xt = (0..=4)
        .map(|i| (i as f32 / 4.0, fmt_time(start + span * i as f64 / 4.0)))
        .collect::<Vec<_>>();
    let mut yt = Vec::new();
    let ticks = if compact { 4 } else { 8 };
    for i in 0..=ticks {
        let frac = i as f32 / ticks as f32;
        let midi = (hi as f64 - pitch_span * frac as f64).round() as u8;
        yt.push((frac, note_label(midi)));
    }
    widgets::draw_axes(&p, plot, 1.0, &xt, &yt, true);

    // 黑键半音浅底纹，便于辨认音阶
    for m in lo..=hi {
        if [1, 3, 6, 8, 10].contains(&((m as usize) % 12)) {
            let y0 = plot.bottom() - ((m - lo) as f32 + 1.0) / (pitch_span as f32 + 1.0) * plot.height();
            let y1 = plot.bottom() - ((m - lo) as f32) / (pitch_span as f32 + 1.0) * plot.height();
            p.rect_filled(
                Rect::from_min_max(Pos2::new(plot.left(), y0), Pos2::new(plot.right(), y1)),
                Rounding::same(0.0),
                Color32::from_rgb(18, 20, 27),
            );
        }
    }

    let pc = p.with_clip_rect(plot);
    let row_h = plot.height() / (pitch_span as f32 + 1.0);
    for n in &data.notes {
        if n.end_s < start || n.start_s > end {
            continue;
        }
        let x0 = plot.left() + ((n.start_s - start) / span) as f32 * plot.width();
        let x1 = plot.left() + ((n.end_s - start) / span) as f32 * plot.width();
        let w = (x1 - x0).max(if compact { 1.5 } else { 2.5 });
        let y1 = plot.bottom() - ((n.midi - lo) as f32) / (pitch_span as f32 + 1.0) * plot.height();
        let y0 = y1 - row_h * 0.82;
        let r = Rect::from_min_max(Pos2::new(x0, y0), Pos2::new(x0 + w, y1));
        let col = pitch_color(n.midi);
        pc.rect_filled(r, Rounding::same(1.5), col);
        pc.rect_stroke(r, Rounding::same(1.5), Stroke::new(0.8_f32, alpha(AMBER, 110)));
        if !compact && r.width() > 26.0 && row_h > 9.0 {
            widgets::text(
                &pc,
                Pos2::new(r.left() + 3.0, r.center().y),
                Align2::LEFT_CENTER,
                format!("{} {:+}", note_label(n.midi), n.semitone),
                8.5,
                Color32::from_rgb(14, 18, 24),
            );
        }
    }
    // 当前时间游标
    let x_now = plot.left() + ((data.duration_s - start) / span).clamp(0.0, 1.0) as f32 * plot.width();
    p.line_segment(
        [Pos2::new(x_now, plot.top()), Pos2::new(x_now, plot.bottom())],
        Stroke::new(1.2_f32, alpha(AMBER, 190)),
    );
    if data.notes.is_empty() {
        widgets::text(
            &p,
            plot.center(),
            Align2::CENTER_CENTER,
            if compact { "等待音程…" } else { "等待「最接近音程」输入…（点击「▶ 开始」持续记录）" },
            if compact { 9.5 } else { 11.0 },
            MUTED,
        );
    }
    resp
}

impl super::app::App {
    /// 将缓存的音符序列写回首个「音程编辑器」节点（音程编辑器的反算）。
    fn notes_to_melody_editor(&mut self, data: &IntervalBufferData) {
        if data.notes.is_empty() {
            self.toast("缓存中还没有音符可反算");
            return;
        }
        let Some(eid) = self.project.nodes.iter().find(|n| n.ty == "melody_editor").map(|n| n.id.clone()) else {
            self.toast("当前工程没有「音程编辑器」节点，请先添加");
            return;
        };
        let js: Vec<Value> = data
            .notes
            .iter()
            .map(|n| {
                json!({
                    "start": (n.start_s * 100.0).round() / 100.0,
                    "dur": ((n.dur_s() * 100.0).round().max(10.0)) / 100.0,
                    "midi": n.midi,
                })
            })
            .collect();
        let end = data.notes.last().map(|n| n.end_s).unwrap_or(1.0);
        let length = ((end * 4.0).ceil() / 4.0).clamp(0.25, 60.0);
        // 上游音程以参考音为原点（semitone = midi - ref），据此还原音程编辑器的基准音，
        // 使按 440 Hz 等基准音重新演奏时音高与检测出的音符一致。
        let base_midi = (data.notes[0].midi as i32 - data.notes[0].semitone).clamp(24, 96);
        if let Some(n) = self.node_by_id_mut(&eid) {
            n.params.insert("notes".into(), Value::Array(js));
            n.params.insert("length_s".into(), json!(length));
            n.params.insert("base_midi".into(), json!(base_midi));
        }
        self.touch_structure();
        let msg = format!("已反算 {} 个音符写入「音程编辑器」（时长 {:.2}s）", data.notes.len(), length);
        self.log(LogLevel::Info, msg.clone());
        self.toast(msg);
    }

    pub fn interval_buffer_content(&mut self, ui: &mut Ui, id: &str) {
        let Some(data) = self.tel.interval_buffers.get(id).cloned() else {
            ui.centered_and_justified(|ui| {
                ui.label(RichText::new("等待音程缓存器数据…（把「最接近音程」或「音程编辑器」的音程输出接进来，并点击「▶ 开始」）").size(12.0).color(MUTED));
            });
            return;
        };
        let view = self.interval_roll_views.entry(id.to_string()).or_default();
        let dur = data.duration_s.max(0.001);
        let span = (dur / view.zoom.max(1.0) as f64).max(0.25);
        if view.follow {
            view.start_s = (dur - span).max(0.0);
        }
        let max_start = (dur - span).max(0.0);
        view.start_s = view.start_s.clamp(0.0, max_start);
        let start = view.start_s;
        let end = start + span;

        let mut zoom_in = false;
        let mut zoom_out = false;
        let mut follow = false;
        let mut reset_view = false;
        let mut to_melody = false;
        let mut clear = false;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 5.0;
            ui.label(RichText::new(format!("{} 个音符 · {}", data.notes.len(), fmt_time(dur))).size(11.5).strong().color(TEXT));
            if widgets::chip_button(ui, "＋ 放大", false, ACCENT).clicked() {
                zoom_in = true;
            }
            if widgets::chip_button(ui, "－ 缩小", false, ACCENT).clicked() {
                zoom_out = true;
            }
            if widgets::chip_button(ui, "跟随最新", view.follow, ACCENT).clicked() {
                follow = true;
            }
            if widgets::chip_button(ui, "复位视图", false, TEXT_DIM).clicked() {
                reset_view = true;
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if widgets::chip_button(ui, "清空缓存", false, MUTED).clicked() {
                    clear = true;
                }
                if widgets::chip_button(ui, "反算为乐谱", false, AMBER).clicked() {
                    to_melody = true;
                }
            });
        });
        if zoom_in {
            view.zoom = (view.zoom * 1.6).min(500.0);
            view.follow = false;
        }
        if zoom_out {
            view.zoom = (view.zoom / 1.6).max(1.0);
        }
        if follow {
            view.follow = true;
        }
        if reset_view {
            view.zoom = 1.0;
            view.follow = true;
        }
        ui.add_space(3.0);
        if max_start > 1e-6 {
            let mut f = (view.start_s / max_start).clamp(0.0, 1.0) as f32;
            ui.horizontal(|ui| {
                ui.label(RichText::new("滚动").size(10.5).color(TEXT_DIM));
                if ui.add(egui::Slider::new(&mut f, 0.0..=1.0).show_value(false)).changed() {
                    view.start_s = f as f64 * max_start;
                    view.follow = view.start_s >= max_start - span * 0.002;
                }
            });
        }
        ui.add_space(3.0);
        let zoom = view.zoom;
        let follow_flag = view.follow;
        ui.spacing_mut().item_spacing.y = 0.0;
        let avail = ui.available_height().max(120.0);
        let resp = ui
            .scope(|ui| {
                ui.set_height(avail - 20.0);
                draw_interval_roll(ui, &data, start, end, false)
            })
            .response;
        // 画布内滚轮缩放 / 横向拖动平移
        if resp.hovered() || resp.dragged() {
            let scroll = ui.input(|i| i.raw_scroll_delta);
            if scroll.y.abs() > 0.01 {
                let ptr = ui.input(|i| i.pointer.hover_pos()).unwrap_or(resp.rect.center());
                let tx = ((ptr.x - resp.rect.left()) / resp.rect.width().max(1.0)).clamp(0.0, 1.0) as f64;
                let anchor = start + tx * span;
                let factor = if scroll.y < 0.0 { 1.25 } else { 1.0 / 1.25 };
                let new_zoom = (zoom * factor).clamp(1.0, 500.0);
                let new_span = (dur / new_zoom as f64).max(0.25);
                let v = self.interval_roll_views.entry(id.to_string()).or_default();
                v.start_s = (anchor - tx * new_span).clamp(0.0, (dur - new_span).max(0.0));
                v.zoom = new_zoom;
                v.follow = v.start_s >= (dur - new_span).max(0.0) - new_span * 0.002;
            }
            if scroll.x.abs() > 0.01 {
                let v = self.interval_roll_views.entry(id.to_string()).or_default();
                v.start_s += scroll.x as f64 / resp.rect.width().max(1.0) as f64 * span;
                v.follow = false;
            }
            if resp.dragged_by(egui::PointerButton::Primary) {
                let v = self.interval_roll_views.entry(id.to_string()).or_default();
                v.start_s -= resp.drag_delta().x as f64 / resp.rect.width().max(1.0) as f64 * span;
                v.follow = false;
            }
        }
        let _ = follow_flag;
        ui.label(RichText::new("横轴为记录时间、纵轴为 MIDI 音高 · 连续同音高合并为一个音符 · 「反算为乐谱」写入音程编辑器").size(10.5).color(MUTED));
        if to_melody {
            self.notes_to_melody_editor(&data);
        }
        if clear {
            self.reset_engine();
        }
    }
}
