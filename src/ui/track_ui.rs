//! 「音轨编辑器」浮动多轨时间轴窗口：按轨道与时间格编排音频片段，混合成多轨乐曲。

use super::app::App;
use super::theme::*;
use crate::nodes::melody_editor::{midi_to_freq, note_label};
use crate::nodes::track_editor::{
    default_tracks, parse_tracks, tracks_to_value, wave_label, TrackClip, TrackLane, WAVE_OPTIONS,
};
use egui::{Align2, Color32, FontId, RichText, ScrollArea, Sense, Stroke};
use serde_json::Value;

/// 音轨编辑器窗口的固定 ID（与动态标题解耦，避免编辑片段时窗口跳位）。
pub fn window_id(node_id: &str) -> egui::Id {
    egui::Id::new(("sg_track_editor", node_id.to_owned()))
}

impl App {
    /// 「音轨编辑器」窗口内容（窗口 ID、停靠、最大化与直接关闭由统一窗口框架负责）。
    pub fn track_content(&mut self, ui: &mut egui::Ui, id: &str) {
        let Some(orig) = self.node_by_id(id).cloned() else {
            self.close_win(super::tools::DockWin::Track);
            return;
        };
        if orig.ty != "track_editor" {
            self.close_win(super::tools::DockWin::Track);
            return;
        }
        let mut node = orig.clone();
        let mut params_changed = false;
        let orig_step = node.params.get("step_s").and_then(|v| v.as_f64()).unwrap_or(0.25);
        let orig_length = node.params.get("length_s").and_then(|v| v.as_f64()).unwrap_or(4.0);
        let orig_brush = node.params.get("brush_midi").and_then(|v| v.as_i64()).unwrap_or(69);
        let mut step_s = orig_step.clamp(0.05, 2.0);
        let mut length_s = orig_length.clamp(0.25, 60.0);
        let mut lanes = parse_tracks(node.params.get("tracks").unwrap_or(&Value::Null));
        let mut brush_midi = orig_brush.clamp(24, 96) as u8;
        let orig_notes = lanes.clone();

        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
            ui.label(
                RichText::new("每条轨道可选「输入信号」变调或内置波形，在下方时间格点击增删片段；多轨按片段起止与淡变混合输出成乐曲。")
                    .size(11.5)
                    .color(MUTED),
            );
            ui.add_space(6.0);

            let mut do_example = false;
            let mut do_clear = false;
            let mut do_add_lane = false;
            let mut do_save = false;
            let mut do_load = false;
            ui.horizontal(|ui| {
                ui.label(RichText::new("时间格").size(12.0).color(TEXT_DIM));
                ui.add(egui::DragValue::new(&mut step_s).range(0.05..=2.0).speed(0.05).suffix(" s"));
                ui.label(RichText::new("乐曲时长").size(12.0).color(TEXT_DIM));
                ui.add(egui::DragValue::new(&mut length_s).range(0.25..=60.0).speed(0.25).suffix(" s"));
                ui.label(RichText::new("片段音高").size(12.0).color(TEXT_DIM));
                egui::ComboBox::from_id_salt(("track_brush", id))
                    .width(110.0)
                    .selected_text(format!("{} ({:.0} Hz)", note_label(brush_midi), midi_to_freq(brush_midi as f64)))
                    .show_ui(ui, |ui| {
                        for m in 36u8..=84 {
                            if ui.selectable_label(brush_midi == m, note_label(m)).clicked() {
                                brush_midi = m;
                            }
                        }
                    });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    do_load = ui.button("加载编曲").clicked();
                    do_save = ui.button("保存编曲").clicked();
                    do_clear = ui.button("清空片段").clicked();
                    do_example = ui.button("示例编曲").clicked();
                    do_add_lane = ui.button("添加音轨").clicked();
                });
            });
            if do_example {
                lanes = default_tracks();
                length_s = 4.0;
                step_s = 0.25;
            }
            if do_clear {
                for lane in &mut lanes {
                    lane.clips.clear();
                }
            }
            if do_add_lane && lanes.len() < 12 {
                lanes.push(TrackLane::new(lanes.len(), "sine"));
            }
            if do_save {
                let dlg = rfd::FileDialog::new()
                    .add_filter("音轨编曲 JSON", &["json"])
                    .add_filter("全部文件", &["*"]);
                if let Some(path) = dlg.save_file() {
                    let json = serde_json::to_string_pretty(&tracks_to_value(&lanes)).unwrap_or_default();
                    if let Err(e) = std::fs::write(&path, json) {
                        self.toast(format!("保存编曲失败：{e}"));
                    } else {
                        self.toast(format!("已保存编曲：{}", path.display()));
                    }
                }
            }
            if do_load {
                let dlg = rfd::FileDialog::new()
                    .add_filter("音轨编曲 JSON", &["json"])
                    .add_filter("全部文件", &["*"]);
                if let Some(path) = dlg.pick_file() {
                    match std::fs::read_to_string(&path)
                        .ok()
                        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
                    {
                        Some(v) => {
                            lanes = parse_tracks(&v);
                            self.toast(format!("已加载 {} 条音轨", lanes.len()));
                        }
                        None => self.toast("无法解析音轨编曲 JSON"),
                    }
                }
            }
            ui.add_space(6.0);

            let avail = ui.available_size();
            ScrollArea::both()
                .auto_shrink([false, false])
                .max_width(avail.x.max(300.0))
                .max_height(avail.y.max(160.0))
                .show(ui, |ui| {
                    let cols = ((length_s / step_s).ceil() as usize).clamp(1, 240);
                    let label_w = 430.0;
                    // 时间格随窗口可用空间自适应，最大化时铺满编辑区（超出上限则按最小格滚动）
                    let col_w = ((avail.x.max(300.0) - label_w) / cols as f32).max(30.0);
                    let row_h = ((avail.y.max(160.0) - 24.0) / lanes.len().max(1) as f32).max(30.0);
                    let grid_w = cols as f32 * col_w;
                    let grid_h = (lanes.len().max(1)) as f32 * row_h;

                    // 时间刻度
                    ui.horizontal(|ui| {
                        ui.add_sized([label_w, 20.0], egui::Label::new(RichText::new("音轨 / 声源 / 音量 / 声像 / M · S").size(10.0).color(MUTED)));
                        for c in 0..cols {
                            let (r, _) = ui.allocate_exact_size(egui::vec2(col_w, 20.0), Sense::hover());
                            if c % 4 == 0 {
                                ui.painter().text(
                                    r.left_top() + egui::vec2(3.0, 2.0),
                                    Align2::LEFT_TOP,
                                    format!("{:.2}s", c as f64 * step_s),
                                    FontId::proportional(9.5),
                                    MUTED,
                                );
                            }
                        }
                    });

                    let (rect, _) = ui.allocate_exact_size(
                        egui::vec2(label_w + grid_w, grid_h),
                        Sense::hover(),
                    );
                    let p = ui.painter_at(rect);
                    let grid_left = rect.left() + label_w;
                    p.rect_filled(rect, egui::Rounding::same(4.0), Color32::from_rgb(17, 20, 27));

                    let any_solo = lanes.iter().any(|l| l.solo);
                    let mut remove_lane: Option<usize> = None;
                    for (li, lane) in lanes.iter_mut().enumerate() {
                        let y0 = rect.top() + li as f32 * row_h;
                        let row_rect = egui::Rect::from_min_size(
                            egui::pos2(rect.left(), y0),
                            egui::vec2(label_w + grid_w, row_h),
                        );
                        p.rect_filled(
                            row_rect,
                            egui::Rounding::same(0.0),
                            if li % 2 == 0 { Color32::from_rgb(20, 24, 32) } else { Color32::from_rgb(17, 20, 27) },
                        );

                        // 轨道控制条（占据左侧 label_w；控件高度固定，行变高时垂直居中）
                        let ctrl_h = row_h.min(30.0) - 6.0;
                        let ctrl_rect = egui::Rect::from_min_size(
                            egui::pos2(rect.left() + 4.0, y0 + (row_h - ctrl_h) * 0.5),
                            egui::vec2(label_w - 8.0, ctrl_h),
                        );
                        let mut child = ui.new_child(
                            egui::UiBuilder::new()
                                .id_salt(("track_lane", id, li))
                                .max_rect(ctrl_rect)
                                .layout(egui::Layout::left_to_right(egui::Align::Center)),
                        );
                        child.set_clip_rect(ctrl_rect.intersect(ui.clip_rect()));
                        child.spacing_mut().item_spacing = egui::vec2(3.0, 0.0);
                        child.style_mut().spacing.interact_size = egui::vec2(14.0, ctrl_h);

                        child.add_sized([62.0, ctrl_h], egui::TextEdit::singleline(&mut lane.name).font(egui::TextStyle::Small));
                        egui::ComboBox::from_id_salt(("track_wave", id, li))
                            .selected_text(wave_label(&lane.wave))
                            .width(54.0)
                            .show_ui(&mut child, |ui| {
                                for w in WAVE_OPTIONS {
                                    if ui.selectable_label(lane.wave == w, wave_label(w)).clicked() {
                                        lane.wave = w.into();
                                    }
                                }
                            });
                        if lane.wave == "input" {
                            let mut base = lane.base_midi;
                            egui::ComboBox::from_id_salt(("track_base", id, li))
                                .selected_text(note_label(base))
                                .width(42.0)
                                .show_ui(&mut child, |ui| {
                                    for m in 36u8..=84 {
                                        if ui.selectable_label(base == m, note_label(m)).clicked() {
                                            base = m;
                                        }
                                    }
                                });
                            lane.base_midi = base;
                        }
                        child.add_sized(
                            [46.0, ctrl_h],
                            egui::DragValue::new(&mut lane.gain)
                                .range(0.0..=1.5)
                                .speed(0.02)
                                .prefix("G")
                                .custom_formatter(|v, _| format!("{v:.2}")),
                        );
                        child.add_sized(
                            [46.0, ctrl_h],
                            egui::DragValue::new(&mut lane.pan)
                                .range(-1.0..=1.0)
                                .speed(0.05)
                                .prefix("P")
                                .custom_formatter(|v, _| format!("{v:.2}")),
                        );
                        child.add(egui::Checkbox::new(&mut lane.mute, "M"));
                        child.add(egui::Checkbox::new(&mut lane.solo, "S"));
                        if child.add_sized([30.0, ctrl_h], egui::Button::new("删")).clicked() && li > 0 {
                            remove_lane = Some(li);
                        }

                        // 时间格片段交互
                        let dim = lane.mute || (any_solo && !lane.solo);
                        let clip_h = (row_h - 4.0).min(48.0);
                        for c in 0..cols {
                            let start = c as f64 * step_s;
                            let cell = egui::Rect::from_min_size(
                                egui::pos2(grid_left + c as f32 * col_w, y0 + (row_h - clip_h) * 0.5),
                                egui::vec2(col_w - 1.0, clip_h),
                            );
                            let hit = |cl: &TrackClip| -> bool {
                                cl.midi == brush_midi
                                    && start < cl.start + cl.dur - 1e-6
                                    && start + step_s > cl.start + 1e-6
                            };
                            let clip_here = lane.clips.iter().find(|cl| {
                                start < cl.start + cl.dur - 1e-6 && start + step_s > cl.start + 1e-6
                            }).copied();
                            let active = lane.clips.iter().any(hit);
                            let resp = ui.allocate_rect(cell, Sense::click());
                            if clip_here.is_some() || resp.hovered() {
                                let col = if dim {
                                    alpha(MUTED, 55)
                                } else if active {
                                    alpha(EDITOR, 215)
                                } else if clip_here.is_some() {
                                    Color32::from_rgb(62, 56, 94)
                                } else {
                                    alpha(EDITOR, 55)
                                };
                                p.rect_filled(cell.shrink(1.0), egui::Rounding::same(2.0), col);
                            }
                            if let Some(cl) = clip_here {
                                p.text(
                                    cell.center(),
                                    Align2::CENTER_CENTER,
                                    note_label(cl.midi),
                                    FontId::proportional(10.0),
                                    if dim { MUTED } else if active { Color32::from_rgb(16, 18, 24) } else { TEXT_DIM },
                                );
                            }
                            resp.clone().on_hover_text(format!(
                                "{} · {:.2}s ~ {:.2}s（左键{}，右键清除本格全部片段）",
                                clip_here.map(|cl| note_label(cl.midi)).unwrap_or_else(|| note_label(brush_midi)),
                                start,
                                start + step_s,
                                if active { "删除当前音高片段" } else { "按当前音高添加片段" }
                            ));
                            if resp.secondary_clicked() {
                                lane.clips.retain(|cl| {
                                    !(start < cl.start + cl.dur - 1e-6 && start + step_s > cl.start + 1e-6)
                                });
                            } else if resp.clicked() {
                                if active {
                                    lane.clips.retain(|cl| !hit(cl));
                                } else {
                                    lane.clips.push(TrackClip { start, dur: step_s, midi: brush_midi });
                                }
                            }
                        }
                    }

                    for c in 0..=cols {
                        let x = grid_left + c as f32 * col_w;
                        p.line_segment(
                            [egui::pos2(x, rect.top()), egui::pos2(x, rect.bottom())],
                            Stroke::new(if c % 4 == 0 { 1.0_f32 } else { 0.5_f32 }, BORDER),
                        );
                    }
                    for row in 0..=lanes.len() {
                        let y = rect.top() + row as f32 * row_h;
                        p.line_segment(
                            [egui::pos2(grid_left, y), egui::pos2(rect.right(), y)],
                            Stroke::new(0.5_f32, BORDER),
                        );
                    }
                    if let Some(li) = remove_lane {
                        if lanes.len() > 1 {
                            lanes.remove(li);
                        }
                    }
                });

            let total: usize = lanes.iter().map(|l| l.clips.len()).sum();
            ui.add_space(6.0);
            ui.label(
                RichText::new(format!(
                    "{} 条音轨 · {} 个片段 · 当前画笔音高 {}（输入轨按片段音高相对基准音变调；M 静音 / S 独奏）",
                    lanes.len(),
                    total,
                    note_label(brush_midi)
                ))
                .size(11.0)
                .color(MUTED),
            );
        });

        if self.track_edit_node.as_deref() == Some(id) {
            if (step_s - orig_step).abs() > 1e-9 {
                node.params.insert("step_s".into(), Value::from(step_s));
                params_changed = true;
            }
            if (length_s - orig_length).abs() > 1e-9 {
                node.params.insert("length_s".into(), Value::from(length_s));
                params_changed = true;
            }
            if brush_midi as i64 != orig_brush {
                node.params.insert("brush_midi".into(), Value::from(brush_midi as i64));
                params_changed = true;
            }
            if lanes != orig_notes {
                node.params.insert("tracks".into(), tracks_to_value(&lanes));
                params_changed = true;
            }
            if let Some(n) = self.node_by_id_mut(&id) {
                *n = node;
            }
            if params_changed {
                self.touch_params();
                self.saved = false;
            }
        }
    }
}
