//! 「音程编辑器」浮动钢琴卷帘窗口：按时间格编辑不同时间的音调，形成乐谱。

use super::app::App;
use super::theme::*;
use crate::nodes::melody_editor::{default_notes, note_label, notes_to_value, parse_notes, MelodyNote};
use egui::{Align2, Color32, FontId, RichText, ScrollArea, Sense, Stroke};
use serde_json::Value;

/// 音程编辑器窗口的固定 ID（与动态标题解耦，避免编辑音符时窗口跳位）。
pub fn window_id(node_id: &str) -> egui::Id {
    egui::Id::new(("sg_melody_editor", node_id.to_owned()))
}

impl App {
    /// 「音程编辑器」窗口内容（窗口 ID、停靠、最大化与直接关闭由统一窗口框架负责）。
    pub fn melody_content(&mut self, ui: &mut egui::Ui, id: &str) {
        let Some(orig) = self.node_by_id(id).cloned() else {
            self.close_win(super::tools::DockWin::Melody);
            return;
        };
        if orig.ty != "melody_editor" {
            self.close_win(super::tools::DockWin::Melody);
            return;
        }
        let mut node = orig.clone();
        let mut params_changed = false;
        let get_i = |k: &str, d: i64| -> i64 { node.params.get(k).and_then(|v| v.as_i64()).unwrap_or(d) };
        let get_f = |k: &str, d: f64| -> f64 { node.params.get(k).and_then(|v| v.as_f64()).unwrap_or(d) };
        let orig_base = get_i("base_midi", 69);
        let orig_step = get_f("step_s", 0.25);
        let orig_length = get_f("length_s", 4.0);
        let mut base_midi = orig_base.clamp(24, 96) as u8;
        let mut step_s = orig_step.clamp(0.05, 2.0);
        let mut length_s = orig_length.clamp(0.25, 60.0);
        let mut notes = parse_notes(node.params.get("notes").unwrap_or(&Value::Null));

        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.label(
                    RichText::new("输入一路持续音（如 440 Hz 正弦），在下方按时间格点击编辑不同时刻的音调，即可演奏出乐曲。")
                        .size(11.5)
                        .color(MUTED),
                );
                ui.add_space(6.0);

                // 顶部参数与乐谱操作
                let mut do_example = false;
                let mut do_clear = false;
                let mut do_save = false;
                let mut do_load = false;
                ui.horizontal(|ui| {
                    ui.label(RichText::new("基准音").size(12.0).color(TEXT_DIM));
                    egui::ComboBox::from_id_salt(("melody_base", id))
                        .width(92.0)
                        .selected_text(format!("{} ({:.0} Hz)", note_label(base_midi), crate::nodes::melody_editor::midi_to_freq(base_midi as f64)))
                        .show_ui(ui, |ui| {
                            for m in 36u8..=84 {
                                if ui.selectable_label(base_midi == m, note_label(m)).clicked() {
                                    base_midi = m;
                                }
                            }
                        });
                    ui.label(RichText::new("时间格").size(12.0).color(TEXT_DIM));
                    ui.add(
                        egui::DragValue::new(&mut step_s)
                            .range(0.05..=2.0)
                            .speed(0.05)
                            .suffix(" s"),
                    );
                    ui.label(RichText::new("乐曲时长").size(12.0).color(TEXT_DIM));
                    ui.add(
                        egui::DragValue::new(&mut length_s)
                            .range(0.25..=60.0)
                            .speed(0.25)
                            .suffix(" s"),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        do_load = ui.button("加载乐谱").clicked();
                        do_save = ui.button("保存乐谱").clicked();
                        do_clear = ui.button("清空").clicked();
                        do_example = ui.button("示例旋律").clicked();
                    });
                });
                ui.add_space(6.0);

                if do_example {
                    notes = default_notes();
                    length_s = 4.0;
                    step_s = 0.25;
                }
                if do_clear {
                    notes.clear();
                }
                if do_save {
                    let dlg = rfd::FileDialog::new()
                        .add_filter("音程乐谱 JSON", &["json"])
                        .add_filter("全部文件", &["*"]);
                    if let Some(path) = dlg.save_file() {
                        let json = serde_json::to_string_pretty(&notes_to_value(&notes)).unwrap_or_default();
                        if let Err(e) = std::fs::write(&path, json) {
                            self.toast(format!("保存乐谱失败：{e}"));
                        } else {
                            self.toast(format!("已保存乐谱：{}", path.display()));
                        }
                    }
                }
                if do_load {
                    let dlg = rfd::FileDialog::new()
                        .add_filter("音程乐谱 JSON", &["json"])
                        .add_filter("全部文件", &["*"]);
                    if let Some(path) = dlg.pick_file() {
                        match std::fs::read_to_string(&path)
                            .ok()
                            .and_then(|s| serde_json::from_str::<Value>(&s).ok())
                        {
                            Some(v) => {
                                notes = parse_notes(&v);
                                self.toast(format!("已加载 {} 个音符", notes.len()));
                            }
                            None => self.toast("无法解析乐谱 JSON"),
                        }
                    }
                }

                // 钢琴卷帘：行 = MIDI 音高，列 = 时间格
                let hi = (base_midi as i32 + 24).min(96);
                let lo = (base_midi as i32 - 12).max(24);
                let rows = (hi - lo + 1).max(1) as usize;
                let cols = ((length_s / step_s).ceil() as usize).clamp(1, 240);
                let label_w = 46.0;
                let avail = ui.available_size();
                // 时间格随窗口可用空间自适应，最大化时铺满编辑区（超出上限则按最小格滚动）
                let col_w = ((avail.x.max(200.0) - label_w) / cols as f32).max(24.0);
                let row_h = ((avail.y.max(120.0) - 24.0) / rows as f32).max(15.0);
                let grid_w = cols as f32 * col_w;
                let grid_h = rows as f32 * row_h;

                ScrollArea::both()
                    .auto_shrink([false, false])
                    .max_width(avail.x.max(200.0))
                    .max_height(avail.y.max(120.0))
                    .show(ui, |ui| {
                        // 时间刻度
                        ui.horizontal(|ui| {
                            ui.add_sized([label_w, 20.0], egui::Label::new(RichText::new("音高").size(10.0).color(MUTED)));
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

                        for row in 0..rows {
                            let midi = (hi - row as i32) as u8;
                            let y0 = rect.top() + row as f32 * row_h;
                            let is_c = midi % 12 == 0;
                            let is_base = midi == base_midi;
                            let lab = egui::Rect::from_min_size(
                                egui::pos2(rect.left(), y0),
                                egui::vec2(label_w, row_h),
                            );
                            p.text(
                                lab.center(),
                                Align2::CENTER_CENTER,
                                note_label(midi),
                                FontId::proportional(10.0),
                                if is_base { EDITOR } else if is_c { TEXT } else { MUTED },
                            );
                            let row_rect = egui::Rect::from_min_size(
                                egui::pos2(grid_left, y0),
                                egui::vec2(grid_w, row_h),
                            );
                            p.rect_filled(
                                row_rect,
                                egui::Rounding::same(0.0),
                                if is_base {
                                    alpha(EDITOR, 20)
                                } else if is_c {
                                    alpha(TEXT, 9)
                                } else {
                                    Color32::from_rgb(17, 20, 27)
                                },
                            );
                        }
                        for c in 0..=cols {
                            let x = grid_left + c as f32 * col_w;
                            p.line_segment(
                                [egui::pos2(x, rect.top()), egui::pos2(x, rect.bottom())],
                                Stroke::new(if c % 4 == 0 { 1.0_f32 } else { 0.5_f32 }, BORDER),
                            );
                        }
                        for row in 0..=rows {
                            let y = rect.top() + row as f32 * row_h;
                            p.line_segment(
                                [egui::pos2(grid_left, y), egui::pos2(rect.right(), y)],
                                Stroke::new(0.5_f32, BORDER),
                            );
                        }

                        // 单元格交互：点击添加 / 删除音符
                        for row in 0..rows {
                            let midi = (hi - row as i32) as u8;
                            let y0 = rect.top() + row as f32 * row_h;
                            for c in 0..cols {
                                let start = c as f64 * step_s;
                                let cell = egui::Rect::from_min_size(
                                    egui::pos2(grid_left + c as f32 * col_w, y0),
                                    egui::vec2(col_w, row_h),
                                );
                                let hit = |n: &MelodyNote| -> bool {
                                    n.midi == midi
                                        && start < n.start + n.dur - 1e-6
                                        && start + step_s > n.start + 1e-6
                                };
                                let active = notes.iter().any(hit);
                                let resp = ui.allocate_rect(cell, Sense::click());
                                if active || resp.hovered() {
                                    p.rect_filled(
                                        cell.shrink(1.0),
                                        egui::Rounding::same(2.0),
                                        if active {
                                            alpha(EDITOR, 195)
                                        } else {
                                            alpha(EDITOR, 60)
                                        },
                                    );
                                }
                                let clicked = resp.clicked();
                                resp.on_hover_text(format!(
                                    "{} · {:.2}s ~ {:.2}s（点击{}）",
                                    note_label(midi),
                                    start,
                                    start + step_s,
                                    if active { "删除音符" } else { "添加音符" }
                                ));
                                if clicked {
                                    if active {
                                        notes.retain(|n| !hit(n));
                                    } else {
                                        notes.push(MelodyNote { start, dur: step_s, midi });
                                    }
                                }
                            }
                        }
                    });

                ui.add_space(6.0);
                ui.label(
                    RichText::new(format!(
                        "共 {} 个音符 · 当前高亮行为基准音 {}（输入信号音高），其他行按半音相对变调；音符间空白处为休止。"
                        , notes.len(),
                        note_label(base_midi)
                    ))
                    .size(11.0)
                    .color(MUTED),
                );
            });

        if self.melody_edit_node.as_deref() == Some(id) {
            let set_int = |node: &mut crate::engine::Node, k: &str, v: i64| {
                node.params.insert(k.into(), Value::from(v));
            };
            let set_float = |node: &mut crate::engine::Node, k: &str, v: f64| {
                node.params.insert(k.into(), Value::from(v));
            };
            if base_midi as i64 != orig_base {
                set_int(&mut node, "base_midi", base_midi as i64);
                params_changed = true;
            }
            if (step_s - orig_step).abs() > 1e-9 {
                set_float(&mut node, "step_s", step_s);
                params_changed = true;
            }
            if (length_s - orig_length).abs() > 1e-9 {
                set_float(&mut node, "length_s", length_s);
                params_changed = true;
            }
            let orig_notes = parse_notes(orig.params.get("notes").unwrap_or(&Value::Null));
            if notes != orig_notes {
                node.params.insert("notes".into(), notes_to_value(&notes));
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
