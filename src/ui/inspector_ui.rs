//! 右侧检查器：节点参数、Python 脚本编辑 / 编译 / 信任、实时电表与分析器观测。

use super::app::{script_template, App};
use super::theme::*;
use super::widgets;
use crate::engine::catalog::{node_def, value_label, CatalogParam};
use crate::engine::compile;
use crate::engine::*;
use crate::scripting;
use egui::{Color32, RichText, Rounding, Stroke};
use serde_json::{json, Map, Value};

fn vf(v: &Value, d: f64) -> f64 {
    match v {
        Value::Number(n) => n.as_f64().unwrap_or(d),
        Value::String(s) => s.parse().unwrap_or(d),
        Value::Bool(b) => {
            if *b {
                1.0
            } else {
                0.0
            }
        }
        _ => d,
    }
}

fn vi(v: &Value, d: i64) -> i64 {
    match v {
        Value::Number(n) => n.as_i64().or_else(|| n.as_f64().map(|f| f.round() as i64)).unwrap_or(d),
        Value::String(s) => s.parse().unwrap_or(d),
        _ => d,
    }
}

fn vb(v: &Value, d: bool) -> bool {
    match v {
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().map(|f| f != 0.0).unwrap_or(d),
        Value::String(s) => s == "true" || s == "1",
        _ => d,
    }
}

fn vs(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        other => value_label(other),
    }
}

fn fmt_rate(r: f64) -> String {
    if r >= 1000.0 {
        let k = r / 1000.0;
        if (k - k.round()).abs() < 0.005 {
            format!("{:.0} kHz", k)
        } else {
            format!("{:.2} kHz", k)
        }
    } else {
        format!("{:.0} Hz", r)
    }
}

pub fn desc_text(d: &Descriptor) -> String {
    match d.kind {
        SampleKind::Stream => format!(
            "{} · {} 通道 · {}",
            if d.format == Format::Complex { "复数流" } else { "实数流" },
            d.channels,
            fmt_rate(d.sample_rate)
        ),
        SampleKind::Spectrum => {
            if let Some(m) = &d.spectrum {
                format!("谱帧 · {} 点 · hop {} · {}", m.fft_size, m.hop, fmt_rate(d.sample_rate))
            } else {
                "谱帧".into()
            }
        }
        SampleKind::Control => "控制量".into(),
        SampleKind::Interval => "音程数据".into(),
    }
}

fn section_title(ui: &mut egui::Ui, title: &str, right: &str) {
    ui.horizontal(|ui| {
        ui.label(RichText::new(title).size(12.0).strong().color(ACCENT));
        if !right.is_empty() {
            ui.label(RichText::new(right).size(11.0).color(MUTED));
        }
    });
}

/// 带标签的电平条。
fn meter_row(ui: &mut egui::Ui, label: &str, db: f32, peak: Option<f32>, color: Color32) {
    let w = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(egui::vec2(w, 20.0), egui::Sense::hover());
    let p = ui.painter_at(rect);
    p.text(
        egui::Pos2::new(rect.left(), rect.center().y),
        egui::Align2::LEFT_CENTER,
        label,
        egui::FontId::proportional(11.5),
        TEXT_DIM,
    );
    let bar = egui::Rect::from_min_max(
        egui::Pos2::new(rect.left() + 38.0, rect.center().y - 5.0),
        egui::Pos2::new(rect.right() - 62.0, rect.center().y + 5.0),
    );
    widgets::meter_bar(&p, bar, db, peak);
    p.text(
        egui::Pos2::new(rect.right(), rect.center().y),
        egui::Align2::RIGHT_CENTER,
        if db <= -119.0 { "−∞ dB".to_string() } else { format!("{:.1} dB", db) },
        egui::FontId::monospace(11.0),
        color,
    );
}

fn fmt_num(v: f64) -> String {
    if v.abs() >= 100.0 {
        format!("{:.0}", v)
    } else if v.abs() >= 1.0 {
        format!("{:.1}", v)
    } else if v.abs() >= 0.001 {
        format!("{:.3}", v)
    } else {
        format!("{:.5}", v)
    }
}

fn error_box(ui: &mut egui::Ui, lines: &[String]) {
    if lines.is_empty() {
        return;
    }
    let fill = Color32::from_rgb(52, 24, 29);
    egui::Frame::none()
        .fill(fill)
        .stroke(Stroke::new(1.0_f32, alpha(RED, 140)))
        .rounding(Rounding::same(8.0))
        .inner_margin(egui::Margin::same(9.0))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            for l in lines {
                ui.label(RichText::new(l).size(12.0).color(Color32::from_rgb(255, 205, 208)));
            }
        });
}

/// Python 源码语法高亮：关键字 / 内置类型 / 字符串 / 注释 / 数字 / 函数名分色。
/// 返回由带色 TextFormat 分段构成的 LayoutJob，供 TextEdit::layouter 使用。
pub fn python_layout_job(src: &str) -> egui::text::LayoutJob {
    use egui::text::{LayoutJob, TextFormat};
    let font = egui::FontId::new(12.0, egui::FontFamily::Monospace);
    let mut job = LayoutJob::default();
    let bytes = src.as_bytes();
    let len = bytes.len();
    let mut i = 0usize;
    let mut seg_start = 0usize;
    let mut cur_col = TEXT;
    let mut cur_italic = false;
    let mut last_word = String::new();
    let mut line_start = true;

    let flush_to = |job: &mut LayoutJob, start: usize, end: usize, col: Color32, italics: bool| {
        if end > start {
            let mut fmt = TextFormat::simple(font.clone(), col);
            fmt.italics = italics;
            job.append(&src[start..end], 0.0, fmt);
        }
    };

    const KEYWORDS: &[&str] = &[
        "def", "class", "import", "from", "as", "return", "if", "elif", "else", "for", "while", "in",
        "not", "and", "or", "is", "with", "try", "except", "finally", "raise", "pass", "break",
        "continue", "lambda", "yield", "global", "nonlocal", "assert", "del", "async", "await",
    ];
    const BUILTINS: &[&str] = &[
        "True", "False", "None", "self", "cls", "float", "int", "str", "bool", "dict", "list",
        "tuple", "set", "bytes", "range", "len", "print", "min", "max", "abs", "sum", "np",
        "SampleRate", "Frames", "RealStream", "ComplexStream", "ValueError", "RuntimeError",
        "TypeError", "Exception", "float32", "float64",
    ];

    while i < len {
        let b = bytes[i];
        if b == b'\n' {
            last_word.clear();
            line_start = true;
            i += 1;
            continue;
        }
        if b == b' ' || b == b'\t' || b == b'\r' {
            i += 1;
            continue;
        }
        // 注释
        if b == b'#' {
            let end = src[i..].find('\n').map(|p| i + p).unwrap_or(len);
            flush_to(&mut job, seg_start, i, cur_col, cur_italic);
            flush_to(&mut job, i, end, MUTED, true);
            i = end;
            seg_start = end;
            cur_col = TEXT;
            cur_italic = false;
            continue;
        }
        // 字符串（支持三引号）
        if b == b'\'' || b == b'"' {
            let triple = i + 2 < len && bytes[i + 1] == b && bytes[i + 2] == b;
            let mut j = if triple { i + 3 } else { i + 1 };
            while j < len {
                if bytes[j] == b'\\' {
                    let next_len = src[j + 1..].chars().next().map(|c| c.len_utf8()).unwrap_or(1);
                    j = (j + 1 + next_len).min(len);
                    continue;
                }
                if triple {
                    if j + 2 < len && bytes[j] == b && bytes[j + 1] == b && bytes[j + 2] == b {
                        j += 3;
                        break;
                    }
                } else if bytes[j] == b {
                    j += 1;
                    break;
                } else if bytes[j] == b'\n' {
                    break;
                }
                j += 1;
            }
            flush_to(&mut job, seg_start, i, cur_col, cur_italic);
            flush_to(&mut job, i, j, GREEN, false);
            i = j;
            seg_start = j;
            cur_col = TEXT;
            cur_italic = false;
            continue;
        }
        // 装饰器
        if b == b'@' && line_start {
            let mut j = i + 1;
            while j < len && (bytes[j].is_ascii_alphanumeric() || bytes[j] == b'_' || bytes[j] == b'.') {
                j += 1;
            }
            flush_to(&mut job, seg_start, i, cur_col, cur_italic);
            flush_to(&mut job, i, j, PINK, false);
            i = j;
            seg_start = j;
            line_start = false;
            continue;
        }
        // 标识符 / 关键字 / 数字
        if b.is_ascii_alphabetic() || b == b'_' {
            let mut j = i + 1;
            while j < len && (bytes[j].is_ascii_alphanumeric() || bytes[j] == b'_') {
                j += 1;
            }
            let word = &src[i..j];
            let col = if KEYWORDS.contains(&word) {
                PURPLE
            } else if last_word == "def" {
                ACCENT
            } else if BUILTINS.contains(&word) {
                BLUE
            } else {
                TEXT
            };
            if col != TEXT {
                flush_to(&mut job, seg_start, i, cur_col, cur_italic);
                flush_to(&mut job, i, j, col, false);
                i = j;
                seg_start = j;
                cur_col = TEXT;
                cur_italic = false;
            } else {
                i = j;
            }
            last_word = word.to_string();
            line_start = false;
            continue;
        }
        if b.is_ascii_digit() {
            let mut j = i + 1;
            while j < len && (bytes[j].is_ascii_digit() || bytes[j] == b'.' || bytes[j] == b'e' || bytes[j] == b'E' || bytes[j] == b'+' || bytes[j] == b'-') {
                j += 1;
            }
            flush_to(&mut job, seg_start, i, cur_col, cur_italic);
            flush_to(&mut job, i, j, AMBER, false);
            i = j;
            seg_start = j;
            cur_col = TEXT;
            cur_italic = false;
            last_word.clear();
            line_start = false;
            continue;
        }
        if !b.is_ascii_whitespace() {
            last_word.clear();
            line_start = false;
        }
        // 非 ASCII（如中文注释 / 字符串内容）按完整字符步进，保证分段边界落在 UTF-8 字符边界
        let step = src[i..].chars().next().map(|c| c.len_utf8()).unwrap_or(1);
        i += step;
    }
    flush_to(&mut job, seg_start, len, cur_col, cur_italic);
    job
}

impl App {
    /// 「Python 脚本编辑器」窗口内容（由统一窗口框架绘制标题栏、停靠与最大化）。
    pub fn script_content(&mut self, ui: &mut egui::Ui, id: &str) {
        let Some(orig) = self.node_by_id(id).cloned() else {
            self.close_win(super::tools::DockWin::Script);
            return;
        };
        if orig.ty != "script" {
            self.close_win(super::tools::DockWin::Script);
            return;
        }
        let mut node = orig.clone();
        let mut close_requested = false;
        let mut delete_clicked = false;
        let mut params_changed = false;
        let mut struct_changed = false;
        let mut view_changed = false;
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                let mut name_val = node.name.clone().unwrap_or_default();
                ui.horizontal(|ui| {
                    ui.label(RichText::new("节点名称").size(12.0).color(TEXT_DIM));
                    if ui
                        .add(
                            egui::TextEdit::singleline(&mut name_val)
                                .hint_text("留空则使用脚本函数名")
                                .desired_width(280.0),
                        )
                        .changed()
                    {
                        let t = name_val.trim();
                        node.name = if t.is_empty() { None } else { Some(t.to_string()) };
                        view_changed = true;
                    }
                });
                ui.add_space(6.0);
                self.script_section(
                    ui,
                    id,
                    &mut node,
                    &mut params_changed,
                    &mut struct_changed,
                    &mut view_changed,
                );
                ui.add_space(14.0);
                if ui
                    .add(
                        egui::Button::new(
                            RichText::new("删除该脚本节点").size(12.0).color(Color32::from_rgb(255, 196, 200)),
                        )
                        .fill(Color32::from_rgb(56, 26, 31))
                        .stroke(Stroke::new(1.0_f32, alpha(RED, 130)))
                        .rounding(Rounding::same(7.0)),
                    )
                    .clicked()
                {
                    delete_clicked = true;
                    close_requested = true;
                }
            });
        if close_requested {
            self.close_win(super::tools::DockWin::Script);
        }
        if delete_clicked {
            self.selected_nodes = vec![id.to_string()];
            self.delete_selected();
        } else if self.script_edit_node.as_deref() == Some(id) && !close_requested {
            if let Some(n) = self.node_by_id_mut(id) {
                *n = node;
            }
            if params_changed {
                self.touch_params();
            }
            if struct_changed {
                self.touch_structure();
            }
            if view_changed {
                self.saved = false;
            }
        }
    }

    pub fn inspector_ui(&mut self, ui: &mut egui::Ui) {
        egui::Frame::none()
            .fill(Color32::from_rgb(17, 20, 27))
            .inner_margin(egui::Margin::symmetric(14.0, 10.0))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("检查器").size(15.0).strong().color(TEXT));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if !self.selected_nodes.is_empty() {
                            ui.label(RichText::new("节点").size(11.0).color(MUTED));
                        } else if self.selected_conn.is_some() {
                            ui.label(RichText::new("连线").size(11.0).color(MUTED));
                        } else {
                            ui.label(RichText::new("工程 / 引擎").size(11.0).color(MUTED));
                        }
                    });
                });
            });
        ui.separator();
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                egui::Frame::none()
                    .inner_margin(egui::Margin::symmetric(14.0, 10.0))
                    .show(ui, |ui| {
                        if let Some(id) = self.selected_nodes.last().cloned() {
                            self.inspector_node(ui, &id);
                        } else if let Some(cid) = self.selected_conn.clone() {
                            self.inspector_conn(ui, &cid);
                        } else {
                            self.inspector_project(ui);
                        }
                        ui.add_space(24.0);
                    });
            });
    }

    fn inspector_empty_hint(&self, ui: &mut egui::Ui, text: &str) {
        ui.add_space(6.0);
        ui.label(RichText::new(text).size(12.5).color(MUTED));
    }

    // -----------------------------------------------------------------------
    // 工程 / 引擎概览
    // -----------------------------------------------------------------------

    fn inspector_project(&mut self, ui: &mut egui::Ui) {
        section_title(ui, "工程", "");
        ui.add_space(4.0);
        let mut name = self.project.name.clone();
        ui.horizontal(|ui| {
            ui.label(RichText::new("名称").size(12.0).color(TEXT_DIM));
            if ui.add(egui::TextEdit::singleline(&mut name).desired_width(f32::INFINITY)).changed() {
                self.project.name = name;
                self.saved = false;
            }
        });
        ui.add_space(6.0);
        let mut sr = self.project.sample_rate();
        let mut slice = self.project.slice_ms();
        let mut changed = false;
        ui.horizontal(|ui| {
            ui.label(RichText::new("采样率").size(12.0).color(TEXT_DIM));
            if ui
                .add(egui::DragValue::new(&mut sr).speed(100.0).range(8000.0..=192000.0).suffix(" Hz"))
                .changed()
            {
                changed = true;
            }
            ui.label(RichText::new("调度片").size(12.0).color(TEXT_DIM));
            if ui
                .add(egui::DragValue::new(&mut slice).speed(0.5).range(1.0..=50.0).suffix(" ms"))
                .changed()
            {
                changed = true;
            }
        });
        if changed {
            self.project.settings.sample_rate = sr;
            self.project.settings.slice_ms = slice;
            self.touch_params();
        }
        ui.label(
            RichText::new("采样率是实时输出时间轴基准；调度片越小延迟越低、CPU 调度越频繁（默认 5 ms / 240 帧）。")
                .size(11.0)
                .color(MUTED),
        );

        ui.add_space(12.0);
        ui.separator();
        ui.add_space(8.0);
        section_title(ui, "实时引擎", if self.is_paused() { "已暂停" } else if self.is_running() { "运行中" } else { "已停止" });
        ui.add_space(4.0);
        let t = &self.tel;
        let rows: Vec<(&str, String, Color32)> = vec![
            ("状态", if self.is_paused() { "已暂停（进度保留）".into() } else if t.status.is_empty() { "空闲".into() } else { t.status.clone() }, if self.is_paused() { AMBER } else if self.is_running() { GREEN } else { TEXT_DIM }),
            ("输出设备", if t.device.is_empty() { "—".into() } else { t.device.clone() }, TEXT),
            ("采样率 / 调度片", format!("{} / {} ms", fmt_rate(self.project.sample_rate()), self.project.slice_ms()), TEXT),
            ("已处理", format!("{:.1} s · {} 帧 · {} 片", t.frames as f64 / self.project.sample_rate().max(1.0), t.frames, t.slices), TEXT),
            ("CPU 负载", format!("{:.1}%（单核） · 单片 {:.2} ms", t.cpu_load, t.engine_ms), if t.cpu_load > 85.0 { RED } else if t.cpu_load > 60.0 { AMBER } else { GREEN }),
            ("估算延迟", format!("{:.0} ms", t.latency_ms), TEXT),
            ("输出欠载", format!("{} 帧", t.underruns), if t.underruns > 0 { AMBER } else { GREEN }),
        ];
        for (k, v, c) in rows {
            ui.horizontal(|ui| {
                ui.label(RichText::new(k).size(12.0).color(MUTED));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(RichText::new(v).size(12.0).color(c));
                });
            });
            ui.add_space(2.0);
        }
        if !self.device_note.is_empty() {
            ui.add_space(4.0);
            ui.label(RichText::new(&self.device_note).size(11.5).color(AMBER));
        }
        if !self.is_running() {
            ui.add_space(10.0);
            let btn = egui::Button::new(RichText::new("▶  开始实时运行").size(13.5).strong().color(ACCENT))
                .fill(Color32::from_rgb(22, 58, 56))
                .stroke(Stroke::new(1.0_f32, ACCENT))
                .rounding(Rounding::same(8.0))
                .min_size(egui::vec2(ui.available_width(), 34.0));
            if ui.add(btn).clicked() {
                self.start_engine();
            }
        }
        if let Some(path) = self.tel.output_paths.first() {
            if !path.is_empty() {
                ui.add_space(6.0);
                ui.label(RichText::new(format!("录制写入：{path}")).size(11.0).color(GREEN));
            }
        }

        ui.add_space(12.0);
        ui.separator();
        ui.add_space(8.0);
        section_title(ui, "诊断", "");
        ui.add_space(4.0);
        let mut list: Vec<(String, String)> = self
            .analysis
            .diagnostics
            .iter()
            .map(|d| (d.severity.clone(), d.message.clone()))
            .collect();
        for d in &self.tel.diagnostics {
            if d.severity == "warning" && !list.iter().any(|(_, m)| m == &d.message) {
                list.push((d.severity.clone(), d.message.clone()));
            }
        }
        if list.is_empty() {
            self.inspector_empty_hint(ui, "没有问题。静态校验通过，可以运行。");
        } else {
            for (sev, msg) in list {
                let col = if sev == "error" { RED } else { AMBER };
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new(if sev == "error" { "错误" } else { "提示" }).size(11.0).strong().color(col));
                    ui.label(RichText::new(msg).size(12.0).color(TEXT));
                });
                ui.add_space(3.0);
            }
        }

        ui.add_space(12.0);
        ui.separator();
        ui.add_space(8.0);
        section_title(ui, "快捷操作", "");
        ui.add_space(4.0);
        let tips = [
            "选中节点后在这里调参；运行中改动会自动热重建。",
            "从输出端口拖到输入端口建立连线；Delete 删除选中的节点或连线。",
            "空格 / F5 切换开始与暂停（暂停保留进度），「复位」回到起点并保持当前播放 / 暂停状态；Ctrl+S 保存工程。",
            "添加「音频输入」节点后，运行时会自动打开默认麦克风采集。",
        ];
        for t in tips {
            ui.label(RichText::new(format!("· {t}")).size(11.5).color(TEXT_DIM));
            ui.add_space(2.0);
        }
    }

    // -----------------------------------------------------------------------
    // 连线检查器
    // -----------------------------------------------------------------------

    fn inspector_conn(&mut self, ui: &mut egui::Ui, cid: &str) {
        let Some(c) = self.project.connections.iter().find(|c| c.id == cid).cloned() else { return };
        let from_title = self.node_by_id(&c.from.node).map(|n| self.node_title(n)).unwrap_or_else(|| c.from.node.clone());
        let to_title = self.node_by_id(&c.to.node).map(|n| self.node_title(n)).unwrap_or_else(|| c.to.node.clone());
        section_title(ui, "连线", "");
        ui.add_space(8.0);
        ui.label(RichText::new(format!("{from_title} · {}", c.from.port)).size(13.5).strong().color(TEXT));
        ui.label(RichText::new("↓").size(14.0).color(ACCENT));
        ui.label(RichText::new(format!("{to_title} · {}", c.to.port)).size(13.5).strong().color(TEXT));
        ui.add_space(10.0);
        if let Some(ni) = self.analysis.nodes.get(&c.from.node) {
            if let Some(Some(d)) = ni.outputs.get(&c.from.port) {
                ui.label(RichText::new(format!("源端数据：{}", desc_text(d))).size(12.0).color(TEXT_DIM));
            }
        }
        if let Some(d) = self.analysis.diagnostics.iter().find(|d| d.connection_id.as_deref() == Some(cid)) {
            ui.add_space(8.0);
            error_box(ui, &[d.message.clone()]);
        }
        ui.add_space(12.0);
        let btn = egui::Button::new(RichText::new("删除这条连线").size(12.5).color(Color32::from_rgb(255, 196, 200)))
            .fill(Color32::from_rgb(56, 26, 31))
            .stroke(Stroke::new(1.0_f32, alpha(RED, 150)))
            .rounding(Rounding::same(8.0))
            .min_size(egui::vec2(ui.available_width(), 30.0));
        if ui.add(btn).clicked() {
            self.project.connections.retain(|x| x.id != cid);
            self.selected_conn = None;
            self.touch_structure();
        }
    }

    // -----------------------------------------------------------------------
    // 节点检查器
    // -----------------------------------------------------------------------

    fn inspector_node(&mut self, ui: &mut egui::Ui, id: &str) {
        let Some(orig) = self.node_by_id(id).cloned() else { return };
        let mut node = orig.clone();
        let def = node_def(&node.ty).cloned();
        let is_script = node.ty == "script";
        let mut params_changed = false;
        let mut struct_changed = false;
        let mut view_changed = false;
        let mut delete = false;

        let cat = self.node_category(&node);
        let cat_col = category_color(&cat);
        let type_name = def.as_ref().map(|d| d.name.clone()).unwrap_or_else(|| "Python 脚本节点".into());

        // 标题区
        ui.horizontal(|ui| {
            let (r, _) = ui.allocate_exact_size(egui::vec2(10.0, 10.0), egui::Sense::hover());
            ui.painter().circle_filled(r.center(), 4.0, cat_col);
            ui.label(RichText::new(type_name.clone()).size(14.5).strong().color(TEXT));
            ui.label(RichText::new(format!("· {}", category_label(&cat))).size(11.5).color(MUTED));
        });
        ui.add_space(6.0);
        let mut name_val = node.name.clone().unwrap_or_default();
        let hint = self.node_title(&node);
        let resp = ui.add(
            egui::TextEdit::singleline(&mut name_val)
                .hint_text(RichText::new(format!("节点名称（默认：{hint}）")).color(MUTED))
                .desired_width(f32::INFINITY)
                .margin(egui::Margin::symmetric(8.0, 6.0)),
        );
        if resp.changed() {
            let trimmed = name_val.trim();
            node.name = if trimmed.is_empty() { None } else { Some(trimmed.to_string()) };
            view_changed = true;
        }
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.label(RichText::new(format!("{} · {}", node.ty, node.id)).size(11.0).color(MUTED));
        });

        // 错误与提示
        let mut errors: Vec<String> = Vec::new();
        if let Some(ni) = self.analysis.nodes.get(id) {
            if let Some(e) = &ni.error {
                errors.push(e.clone());
            }
        }
        for d in &self.analysis.diagnostics {
            if d.severity == "error" && d.node_id.as_deref() == Some(id) {
                let line = match &d.port_id {
                    Some(p) => format!("端口 {p}：{}", d.message),
                    None => d.message.clone(),
                };
                if !errors.contains(&line) {
                    errors.push(line);
                }
            }
        }
        if let Some(e) = self.tel.node_errors.get(id) {
            errors.push(format!("运行错误：{e}"));
        }
        if let Some(d) = self.tel.diagnostics.iter().find(|d| d.node_id.as_deref() == Some(id) && d.severity == "warning") {
            if !errors.contains(&d.message) {
                errors.push(d.message.clone());
            }
        }
        if !errors.is_empty() {
            ui.add_space(6.0);
            error_box(ui, &errors);
        }

        // 旁路 / 删除
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            let bypassable = self.analysis.nodes.get(id).map(|n| n.bypassable).unwrap_or(false);
            if bypassable {
                let mut b = node.bypassed;
                if ui.checkbox(&mut b, RichText::new("旁路（直通）").size(12.5)).changed() {
                    node.bypassed = b;
                    struct_changed = true;
                }
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui
                    .add(
                        egui::Button::new(RichText::new("删除").size(12.0).color(Color32::from_rgb(255, 196, 200)))
                            .fill(Color32::from_rgb(56, 26, 31))
                            .stroke(Stroke::new(1.0_f32, alpha(RED, 130)))
                            .rounding(Rounding::same(7.0)),
                    )
                    .clicked()
                {
                    delete = true;
                }
            });
        });

        if delete {
            self.selected_nodes = vec![id.to_string()];
            self.delete_selected();
            return;
        }

        ui.add_space(8.0);
        ui.separator();
        ui.add_space(8.0);

        if is_script {
            self.script_section(ui, id, &mut node, &mut params_changed, &mut struct_changed, &mut view_changed);
        } else if let Some(def) = &def {
            self.params_section(ui, id, &def.params, &mut node, &mut params_changed);
        }

        // 端口描述符
        ui.add_space(10.0);
        ui.separator();
        ui.add_space(8.0);
        section_title(ui, "端口", "");
        ui.add_space(4.0);
        if let Some(ni) = self.analysis.nodes.get(id) {
            let mut any = false;
            for p in &ni.input_order {
                let d = ni.inputs.get(p).and_then(|x| x.as_ref());
                ui.horizontal(|ui| {
                    let t = self.port_kind_color(id, p, true);
                    let (r, _) = ui.allocate_exact_size(egui::vec2(12.0, 12.0), egui::Sense::hover());
                    ui.painter().circle_filled(r.center(), 3.5, t);
                    ui.label(RichText::new(format!("入 · {p}")).size(11.5).color(TEXT_DIM));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.label(RichText::new(d.map(desc_text).unwrap_or_else(|| "未连接".into())).size(11.0).color(if d.is_some() { TEXT_DIM } else { MUTED }));
                    });
                });
                any = true;
            }
            for p in &ni.output_order {
                let d = ni.outputs.get(p).and_then(|x| x.as_ref());
                ui.horizontal(|ui| {
                    let t = self.port_kind_color(id, p, false);
                    let (r, _) = ui.allocate_exact_size(egui::vec2(12.0, 12.0), egui::Sense::hover());
                    ui.painter().circle_filled(r.center(), 3.5, t);
                    ui.label(RichText::new(format!("出 · {p}")).size(11.5).color(TEXT_DIM));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.label(RichText::new(d.map(desc_text).unwrap_or_else(|| "—".into())).size(11.0).color(if d.is_some() { TEXT_DIM } else { MUTED }));
                    });
                });
                any = true;
            }
            if !any {
                self.inspector_empty_hint(ui, "该节点当前没有可用端口。");
            }
        }

        // 实时遥测：电表 / 读数 / 变量 / 分析器
        ui.add_space(10.0);
        ui.separator();
        ui.add_space(8.0);
        self.live_section(ui, id, &node);

        // 写回节点与变更通知
        if let Some(n) = self.node_by_id_mut(id) {
            *n = node;
        }
        if params_changed {
            self.touch_params();
        }
        if struct_changed {
            self.touch_structure();
        }
        if view_changed {
            self.saved = false;
        }
    }

    fn port_kind_color(&self, id: &str, port: &str, is_input: bool) -> Color32 {
        let Some(ni) = self.analysis.nodes.get(id) else { return MUTED };
        let d = if is_input { ni.inputs.get(port) } else { ni.outputs.get(port) };
        match d.and_then(|x| x.as_ref()) {
            Some(desc) => match desc.kind {
                SampleKind::Stream => {
                    if desc.format == Format::Complex {
                        PURPLE
                    } else {
                        BLUE
                    }
                }
                SampleKind::Spectrum => AMBER,
                SampleKind::Control => GREEN,
                SampleKind::Interval => PINK,
            },
            None => MUTED,
        }
    }

    // -----------------------------------------------------------------------
    // 内置参数控件
    // -----------------------------------------------------------------------

    fn params_section(&mut self, ui: &mut egui::Ui, id: &str, params: &[CatalogParam], node: &mut Node, params_changed: &mut bool) {
        let mut last_group: Option<String> = None;
        for p in params {
            let group = p.group.clone().unwrap_or_default();
            if last_group.as_deref() != Some(group.as_str()) {
                if last_group.is_some() {
                    ui.add_space(8.0);
                }
                if !group.is_empty() {
                    ui.label(RichText::new(group.clone()).size(11.0).strong().color(MUTED));
                    ui.add_space(3.0);
                }
                last_group = Some(group);
            }
            let current = node.params.get(&p.key).cloned().or_else(|| p.default.clone()).unwrap_or(Value::Null);
            let mut val = current.clone();
            let mut changed = false;

            // 标签行
            ui.horizontal(|ui| {
                ui.label(RichText::new(if p.label.is_empty() { p.key.clone() } else { p.label.clone() }).size(12.0).color(TEXT_DIM));
                if let Some(u) = &p.unit {
                    if !u.is_empty() {
                        ui.label(RichText::new(u.clone()).size(11.0).color(MUTED));
                    }
                }
            });
            match p.r#type.as_str() {
                "float" => {
                    let mut v = vf(&val, p.default.as_ref().and_then(|x| x.as_f64()).unwrap_or(0.0));
                    let min = p.min;
                    let max = p.max;
                    ui.horizontal(|ui| {
                        if let (Some(mn), Some(mx)) = (min, max) {
                            let w = (ui.available_width() - 78.0).max(70.0);
                            let step = p.step.unwrap_or(0.01).abs().max(1e-6);
                            let slider = egui::Slider::new(&mut v, mn..=mx).show_value(false);
                            let slider = slider.step_by(step);
                            if ui.add_sized([w, 20.0], slider).changed() {
                                changed = true;
                            }
                        }
                        let speed = p.step.unwrap_or(0.1).abs().max(0.0001) * 0.5;
                        let mut dv = egui::DragValue::new(&mut v).speed(speed).max_decimals(4);
                        if let Some(mn) = min {
                            dv = dv.range(mn..=max.unwrap_or(f64::INFINITY));
                        }
                        if ui.add(dv).changed() {
                            changed = true;
                        }
                    });
                    if changed {
                        val = json!(v);
                    }
                }
                "int" => {
                    let mut v = vi(&val, p.default.as_ref().and_then(|x| x.as_i64()).unwrap_or(0));
                    let mut dv = egui::DragValue::new(&mut v).speed(1.0).max_decimals(0);
                    if let Some(mn) = p.min {
                        dv = dv.range(mn as i64..=p.max.unwrap_or(1_000_000.0) as i64);
                    }
                    if ui.add(dv).changed() {
                        changed = true;
                        val = json!(v);
                    }
                }
                "bool" => {
                    let mut v = vb(&val, p.default.as_ref().and_then(|x| x.as_bool()).unwrap_or(false));
                    if ui.checkbox(&mut v, RichText::new("启用").size(12.0)).changed() {
                        changed = true;
                        val = json!(v);
                    }
                }
                "enum" => {
                    let options = p.options.clone().unwrap_or_default();
                    let cur_label = options
                        .iter()
                        .enumerate()
                        .find(|(_, o)| **o == val)
                        .map(|(i, _)| p.option_label(i))
                        .unwrap_or_else(|| vs(&val));
                    egui::ComboBox::from_id_salt(("param_enum", id, p.key.as_str()))
                        .width(ui.available_width().max(120.0))
                        .selected_text(RichText::new(cur_label).size(12.5))
                        .show_ui(ui, |ui| {
                            for (i, o) in options.iter().enumerate() {
                                let sel = *o == val;
                                if ui.selectable_label(sel, p.option_label(i)).clicked() && !sel {
                                    val = o.clone();
                                    changed = true;
                                }
                            }
                        });
                }
                "melody" | "tracks" => {
                    let count = val.as_array().map(|a| a.len()).unwrap_or(0);
                    let text = if p.r#type == "tracks" {
                        format!("打开多轨编辑器（{count} 轨）")
                    } else {
                        format!("打开钢琴卷帘（{count} 音符）")
                    };
                    if ui.button(RichText::new(text).size(12.0)).clicked() {
                        if p.r#type == "tracks" {
                            self.open_editor_win(super::tools::DockWin::Track, id.to_string());
                        } else {
                            self.open_editor_win(super::tools::DockWin::Melody, id.to_string());
                        }
                    }
                }
                "path" => {
                    let mut s = vs(&val);
                    ui.horizontal(|ui| {
                        let w = (ui.available_width() - 70.0).max(80.0);
                        if ui
                            .add(egui::TextEdit::singleline(&mut s).desired_width(w).hint_text("文件路径…"))
                            .changed()
                        {
                            changed = true;
                        }
                        if ui.button("浏览…").clicked() {
                            let mut dlg = rfd::FileDialog::new();
                            if node.ty == "file_input" {
                                dlg = dlg.add_filter("音频 / 数据文件", &["wav", "mp3", "csv", "f32", "iq", "raw"]).add_filter("所有文件", &["*"]);
                            } else {
                                dlg = dlg.add_filter("输出文件", &["wav", "csv", "f32"]).add_filter("所有文件", &["*"]);
                            }
                            if let Some(path) = dlg.pick_file() {
                                s = path.to_string_lossy().to_string();
                                changed = true;
                            }
                        }
                    });
                    if changed {
                        val = json!(s);
                        // 文件输入：按扩展名自动同步格式
                        if node.ty == "file_input" {
                            if let Some(path) = val.as_str() {
                                let ext = std::path::Path::new(path)
                                    .extension()
                                    .and_then(|e| e.to_str())
                                    .map(|e| e.to_lowercase())
                                    .unwrap_or_default();
                                let fmt = match ext.as_str() {
                                    "wav" => Some("wav"),
                                    "mp3" => Some("mp3"),
                                    "csv" | "txt" => Some("csv"),
                                    "iq" => Some("raw_iq"),
                                    "f32" | "raw" | "bin" => Some("raw_f32"),
                                    _ => None,
                                };
                                if let Some(f) = fmt {
                                    if node.params.get("format").map(|v| vs(v)) != Some(f.to_string()) {
                                        node.params.insert("format".into(), json!(f));
                                    }
                                }
                            }
                        }
                    }
                }
                _ => {
                    let mut s = vs(&val);
                    if ui
                        .add(egui::TextEdit::singleline(&mut s).desired_width(f32::INFINITY))
                        .changed()
                    {
                        changed = true;
                        val = json!(s);
                    }
                }
            }
            if changed {
                node.params.insert(p.key.clone(), val);
                *params_changed = true;
            }
            if let Some(h) = &p.hint {
                ui.label(RichText::new(h.clone()).size(10.5).color(MUTED));
            }
            ui.add_space(3.0);
        }
        ui.add_space(4.0);
    }

    // -----------------------------------------------------------------------
    // Python 脚本节点
    // -----------------------------------------------------------------------

    fn script_section(
        &mut self,
        ui: &mut egui::Ui,
        id: &str,
        node: &mut Node,
        params_changed: &mut bool,
        struct_changed: &mut bool,
        view_changed: &mut bool,
    ) {
        let Some(script) = node.script.clone() else {
            ui.label(RichText::new("脚本节点缺少脚本定义").color(RED));
            return;
        };
        let contract = script.contract.clone().filter(|c| c.get("ok").and_then(|v| v.as_bool()).unwrap_or(false));
        let compiled = contract.is_some();
        let source = script.source.clone();
        let hash = scripting::sha256_hex(&source);
        let trusted = scripting::load_trusted().iter().any(|h| h == &hash);
        let contract_hash = contract
            .as_ref()
            .and_then(|c| c.get("sha256"))
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let hash_match = compiled && contract_hash == hash;

        // 状态行
        ui.horizontal(|ui| {
            section_title(ui, "Python 脚本节点", "");
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if !compiled {
                    widgets::badge(ui.painter(), egui::Pos2::ZERO, "", MUTED, 10.0);
                    ui.label(RichText::new("未编译").size(11.5).color(MUTED));
                } else if !hash_match {
                    ui.label(RichText::new("源码已改动 · 需重新编译").size(11.5).color(AMBER));
                } else if trusted {
                    ui.label(RichText::new("已信任 · 可运行").size(11.5).color(GREEN));
                } else {
                    ui.label(RichText::new("已编译 · 未信任").size(11.5).color(AMBER));
                }
            });
        });
        ui.add_space(4.0);
        ui.label(RichText::new("写一个 Python 函数，编译后自动生成端口、参数与读数；脚本只在隔离工作进程中执行。").size(11.0).color(MUTED));

        // 类别 + 入口名
        let default_cat = contract
            .as_ref()
            .and_then(|c| c.get("category"))
            .and_then(|v| v.as_str())
            .unwrap_or("process")
            .to_string();
        let cat = self.script_cat.entry(id.to_string()).or_insert(default_cat).clone();
        let mut new_cat = cat.clone();
        let mut entry_val = script.entry.clone().unwrap_or_default();
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            ui.label(RichText::new("类别").size(12.0).color(TEXT_DIM));
            egui::ComboBox::from_id_salt(("script_cat", id))
                .width(110.0)
                .selected_text(match new_cat.as_str() {
                    "input" => "输入",
                    "output" => "输出",
                    _ => "处理",
                })
                .show_ui(ui, |ui| {
                    for (v, l) in [("input", "输入"), ("process", "处理"), ("output", "输出")] {
                        if ui.selectable_label(new_cat == v, l).clicked() {
                            new_cat = v.to_string();
                        }
                    }
                });
            ui.label(RichText::new("入口函数").size(12.0).color(TEXT_DIM));
            ui.add(egui::TextEdit::singleline(&mut entry_val).hint_text("自动").desired_width(90.0));
        });
        if new_cat != cat {
            self.script_cat.insert(id.to_string(), new_cat.clone());
        }
        if entry_val != script.entry.clone().unwrap_or_default() {
            if let Some(s) = node.script.as_mut() {
                s.entry = if entry_val.trim().is_empty() { None } else { Some(entry_val.trim().to_string()) };
            }
            *view_changed = true;
        }

        // 源码编辑（Python 语法高亮，缓存 Galley 降低每帧开销）
        ui.add_space(4.0);
        let script_maximized = self.win_maximized(super::tools::DockWin::Script);
        let mut src = source.clone();
        let mut layouter = |ui: &egui::Ui, text: &str, wrap_width: f32| {
            if let Some((cached_src, cached_w, galley)) = &self.py_hl_cache {
                if cached_src == text && (cached_w - wrap_width).abs() < 0.5 {
                    return galley.clone();
                }
            }
            let job = python_layout_job(text);
            let galley = egui::WidgetText::LayoutJob(job).into_galley(
                ui,
                Some(egui::TextWrapMode::Extend),
                wrap_width,
                egui::FontId::new(12.0, egui::FontFamily::Monospace),
            );
            self.py_hl_cache = Some((text.to_owned(), wrap_width, galley.clone()));
            galley
        };
        // 最大化时让源码编辑区随可用高度伸展，便于阅读长脚本
        let rows = if script_maximized {
            ((ui.available_height() - 210.0) / 18.0).clamp(15.0, 70.0) as usize
        } else {
            15
        };
        // 横向滚动区保证侧栏停靠（较窄）时也能查看长代码行，宽窗口时铺满可用宽度
        egui::ScrollArea::horizontal()
            .auto_shrink([false, true])
            .show(ui, |ui| {
                let editor_w = if ui.available_width() >= 560.0 { f32::INFINITY } else { 560.0 };
                let editor = egui::TextEdit::multiline(&mut src)
                    .font(egui::TextStyle::Monospace)
                    .code_editor()
                    .layouter(&mut layouter)
                    .desired_rows(rows)
                    .desired_width(editor_w);
                if ui.add(editor).changed() {
                    if let Some(s) = node.script.as_mut() {
                        s.source = src.clone();
                    }
                    *struct_changed = true; // 源码哈希变化：需要重建以更新信任状态
                }
            });
        ui.horizontal(|ui| {
            ui.label(RichText::new(format!("哈希 {}", &hash[..12.min(hash.len())])).size(10.5).color(MUTED));
            if let Some((msg, ok)) = self.script_msg.get(id) {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(RichText::new(msg.clone()).size(11.0).color(if *ok { GREEN } else { RED }));
                });
            }
        });
        ui.add_space(6.0);

        // 操作按钮
        let prev_msg = self.script_msg.get(id).cloned();
        let mut do_compile = false;
        let mut do_trial = false;
        let mut do_trust = false;
        let mut do_revoke = false;
        let mut do_save_py = false;
        let mut do_load_py = false;
        ui.horizontal(|ui| {
            if ui.button(RichText::new("保存 .py").size(12.0)).clicked() {
                do_save_py = true;
            }
            if ui.button(RichText::new("加载 .py").size(12.0)).clicked() {
                do_load_py = true;
            }
            ui.label(RichText::new("存为独立 Python 文件 / 从文件重新载入").size(10.5).color(MUTED));
        });
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            if ui
                .add(
                    egui::Button::new(RichText::new("编译为节点").size(12.5).strong().color(ACCENT))
                        .fill(Color32::from_rgb(22, 58, 56))
                        .stroke(Stroke::new(1.0_f32, ACCENT))
                        .rounding(Rounding::same(7.0)),
                )
                .clicked()
            {
                do_compile = true;
            }
            if ui.button(RichText::new("试运行").size(12.5)).clicked() {
                do_trial = true;
            }
        });
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            let can_trust = hash_match && !trusted && compiled;
            if ui
                .add_enabled(
                    can_trust,
                    egui::Button::new(RichText::new("信任并运行").size(12.5).strong().color(if can_trust { GREEN } else { MUTED }))
                        .fill(if can_trust { Color32::from_rgb(22, 58, 38) } else { PANEL_HI })
                        .stroke(Stroke::new(1.0_f32, if can_trust { GREEN } else { BORDER }))
                        .rounding(Rounding::same(7.0)),
                )
                .on_disabled_hover_text("需要先编译当前源码，且尚未信任")
                .clicked()
            {
                do_trust = true;
            }
            if trusted && ui.button(RichText::new("撤销信任").size(12.5)).clicked() {
                do_revoke = true;
            }
        });

        // 处理动作
        if do_compile || do_trial || do_trust {
            let entry_str = node.script.as_ref().and_then(|s| s.entry.clone()).unwrap_or_default();
            let cat_now = self.script_cat.get(id).cloned().unwrap_or_else(|| "process".into());
            if do_compile || (do_trust && !hash_match) {
                let res = scripting::compile_script(&source, &cat_now, &entry_str);
                if res.get("ok").and_then(|v| v.as_bool()).unwrap_or(false) {
                    apply_contract(node, &res, &source);
                    let name = res.get("name").and_then(|v| v.as_str()).unwrap_or("脚本节点");
                    self.script_msg.insert(id.to_string(), (format!("编译成功：{name}"), true));
                    *params_changed = true;
                    *struct_changed = true;
                } else {
                    let msg = first_diag(&res).unwrap_or_else(|| "编译失败".into());
                    self.script_msg.insert(id.to_string(), (msg, false));
                }
            }
            if do_trial {
                let res = scripting::trial_script(&source, &cat_now, &entry_str);
                if res.get("ok").and_then(|v| v.as_bool()).unwrap_or(false) {
                    self.script_msg.insert(id.to_string(), ("试运行通过".into(), true));
                } else {
                    let msg = res
                        .get("error")
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_string())
                        .or_else(|| first_diag(&res))
                        .unwrap_or_else(|| "试运行失败".into());
                    self.script_msg.insert(id.to_string(), (msg, false));
                }
            }
            if do_trust {
                let h = scripting::sha256_hex(&source);
                match scripting::trust_script(&h) {
                    Ok(_) => {
                        self.script_msg.insert(id.to_string(), ("已信任，实时引擎将运行该脚本".into(), true));
                        *struct_changed = true;
                    }
                    Err(e) => {
                        self.script_msg.insert(id.to_string(), (format!("信任失败：{e}"), false));
                    }
                }
            }
        }
        if do_revoke {
            let h = scripting::sha256_hex(&source);
            match scripting::revoke_script(&h) {
                Ok(_) => {
                    self.script_msg.insert(id.to_string(), ("已撤销信任，脚本输出静音".into(), true));
                    *struct_changed = true;
                }
                Err(e) => {
                    self.script_msg.insert(id.to_string(), (format!("撤销失败：{e}"), false));
                }
            }
        }

        if do_save_py {
            let dlg = rfd::FileDialog::new()
                .add_filter("Python 脚本", &["py"])
                .add_filter("全部文件", &["*"]);
            if let Some(path) = dlg.save_file() {
                match std::fs::write(&path, source.as_bytes()) {
                    Ok(_) => self.script_msg.insert(
                        id.to_string(),
                        (format!("已保存脚本：{}", path.display()), true),
                    ),
                    Err(e) => self.script_msg.insert(
                        id.to_string(),
                        (format!("保存脚本失败：{e}"), false),
                    ),
                };
            }
        }
        if do_load_py {
            let dlg = rfd::FileDialog::new()
                .add_filter("Python 脚本", &["py"])
                .add_filter("全部文件", &["*"]);
            if let Some(path) = dlg.pick_file() {
                match std::fs::read_to_string(&path) {
                    Ok(text) => {
                        if let Some(s) = node.script.as_mut() {
                            s.source = text;
                        }
                        *struct_changed = true;
                        *view_changed = true;
                        self.script_msg.insert(
                            id.to_string(),
                            (format!("已加载脚本：{}（请重新编译并信任）", path.display()), true),
                        );
                    }
                    Err(e) => {
                        self.script_msg.insert(
                            id.to_string(),
                            (format!("加载脚本失败：{e}"), false),
                        );
                    }
                }
            }
        }

        // 把编译 / 试运行 / 信任 / 撤销信任的结果同步写入「消息输出」窗
        if let Some((msg, ok)) = self.script_msg.get(id).cloned() {
            if prev_msg.as_ref() != Some(&(msg.clone(), ok)) {
                self.log(
                    if ok { super::tools::LogLevel::Info } else { super::tools::LogLevel::Error },
                    format!("Python 脚本节点：{msg}"),
                );
            }
        }

        // 编译诊断
        if let Some(c) = node.script.as_ref().and_then(|s| s.contract.clone()) {
            if let Some(diags) = c.get("diagnostics").and_then(|v| v.as_array()) {
                let msgs: Vec<String> = diags
                    .iter()
                    .filter_map(|d| {
                        let m = d.get("message").and_then(|v| v.as_str())?;
                        let line = d.get("line").and_then(|v| v.as_u64()).unwrap_or(0);
                        let sev = d.get("severity").and_then(|v| v.as_str()).unwrap_or("error");
                        if sev == "error" {
                            Some(format!("第 {line} 行：{m}"))
                        } else {
                            Some(format!("提示（第 {line} 行）：{m}"))
                        }
                    })
                    .collect();
                if !msgs.is_empty() {
                    ui.add_space(6.0);
                    error_box(ui, &msgs);
                }
            }
        }

        // 参数（来自契约）+ 变量初值
        if let Some(c) = contract {
            let params = c.get("params").and_then(|v| v.as_array()).cloned().unwrap_or_default();
            if !params.is_empty() {
                ui.add_space(10.0);
                ui.separator();
                ui.add_space(8.0);
                section_title(ui, "脚本参数", &format!("{} 个", params.len()));
                ui.add_space(4.0);
                for p in &params {
                    let key = p.get("name").and_then(|v| v.as_str()).unwrap_or("").to_string();
                    if key.is_empty() {
                        continue;
                    }
                    let ty = p.get("type").and_then(|v| v.as_str()).unwrap_or("float").to_string();
                    let default = p.get("default").cloned().unwrap_or(Value::Null);
                    let label = p.get("label").and_then(|v| v.as_str()).map(|s| s.to_string()).filter(|s| !s.is_empty()).unwrap_or_else(|| key.clone());
                    let current = node.params.get(&key).cloned().unwrap_or_else(|| default.clone());
                    let mut val = current.clone();
                    let mut changed = false;
                    ui.label(RichText::new(format!("{label}")).size(12.0).color(TEXT_DIM));
                    match ty.as_str() {
                        "int" => {
                            let mut v = vi(&val, 0);
                            if ui.add(egui::DragValue::new(&mut v).speed(1.0)).changed() {
                                changed = true;
                                val = json!(v);
                            }
                        }
                        "bool" => {
                            let mut v = vb(&val, false);
                            if ui.checkbox(&mut v, "启用").changed() {
                                changed = true;
                                val = json!(v);
                            }
                        }
                        "str" => {
                            let mut s = vs(&val);
                            if ui.add(egui::TextEdit::singleline(&mut s).desired_width(f32::INFINITY)).changed() {
                                changed = true;
                                val = json!(s);
                            }
                        }
                        _ => {
                            let mut v = vf(&val, 0.0);
                            if ui.add(egui::DragValue::new(&mut v).speed(0.05).max_decimals(4)).changed() {
                                changed = true;
                                val = json!(v);
                            }
                        }
                    }
                    if changed {
                        node.params.insert(key, val);
                        *params_changed = true;
                    }
                    ui.add_space(3.0);
                }
            }
            // 变量初值
            let vars = c.get("variables").and_then(|v| v.as_array()).cloned().unwrap_or_default();
            if !vars.is_empty() {
                ui.add_space(8.0);
                section_title(ui, "变量初值", &format!("{} 个", vars.len()));
                ui.add_space(4.0);
                for vdef in &vars {
                    let key = vdef.get("name").and_then(|v| v.as_str()).unwrap_or("").to_string();
                    if key.is_empty() {
                        continue;
                    }
                    let ty = vdef.get("type").and_then(|v| v.as_str()).unwrap_or("float").to_string();
                    let default = vdef.get("default").cloned().unwrap_or(Value::Null);
                    let current = node
                        .script
                        .as_ref()
                        .and_then(|s| s.var_init.get(&key))
                        .cloned()
                        .unwrap_or_else(|| default.clone());
                    let mut val = current.clone();
                    let mut changed = false;
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(key.clone()).size(12.0).color(TEXT_DIM));
                        if ty == "int" {
                            let mut v = vi(&val, 0);
                            if ui.add(egui::DragValue::new(&mut v).speed(1.0)).changed() {
                                changed = true;
                                val = json!(v);
                            }
                        } else if ty == "bool" {
                            let mut v = vb(&val, false);
                            if ui.checkbox(&mut v, "").changed() {
                                changed = true;
                                val = json!(v);
                            }
                        } else {
                            let mut v = vf(&val, 0.0);
                            if ui.add(egui::DragValue::new(&mut v).speed(0.05).max_decimals(4)).changed() {
                                changed = true;
                                val = json!(v);
                            }
                        }
                    });
                    if changed {
                        if let Some(s) = node.script.as_mut() {
                            s.var_init.insert(key, val);
                        }
                        *params_changed = true;
                    }
                }
            }
        } else {
            ui.add_space(8.0);
            self.inspector_empty_hint(ui, "尚未编译：点击「编译为节点」生成契约，再「信任并运行」把脚本接入实时图。");
        }
    }

    // -----------------------------------------------------------------------
    // 实时观测
    // -----------------------------------------------------------------------

    fn live_section(&mut self, ui: &mut egui::Ui, id: &str, node: &Node) {
        let running = self.is_running();
        let (rms, peak) = self.smooth.get(id).copied().unwrap_or((-120.0, -120.0));
        let has_meter = self.tel.meters.contains_key(id) || running;
        section_title(ui, "实时电平", if running { "LIVE" } else { "已停止" });
        ui.add_space(4.0);
        if has_meter {
            meter_row(ui, "峰值", peak, Some(peak), level_color(peak));
            meter_row(ui, "RMS", rms, None, level_color(rms));
        } else {
            self.inspector_empty_hint(ui, "点击「▶ 开始」后显示实时电平。");
        }

        // 读数
        if let Some(rd) = self.tel.readings.get(id) {
            if !rd.is_empty() {
                ui.add_space(8.0);
                section_title(ui, "读数", "");
                ui.add_space(3.0);
                let mut keys: Vec<&String> = rd.keys().collect();
                keys.sort();
                for k in keys {
                    let v = rd[k];
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(k.clone()).size(11.5).color(TEXT_DIM));
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.label(RichText::new(fmt_num(v)).size(11.5).color(TEXT).monospace());
                        });
                    });
                }
            }
        }
        // 变量
        if let Some(vars) = self.tel.variables.get(id) {
            if !vars.is_empty() {
                ui.add_space(8.0);
                section_title(ui, "变量实时值", "");
                ui.add_space(3.0);
                let mut keys: Vec<&String> = vars.keys().collect();
                keys.sort();
                for k in keys {
                    let v = vars[k];
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(k.clone()).size(11.5).color(TEXT_DIM));
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.label(RichText::new(fmt_num(v)).size(11.5).color(ACCENT).monospace());
                        });
                    });
                }
            }
        }

        // 分析器
        let is_analyzer = node.ty == "analyzer";
        if is_analyzer {
            let mode = node.params.get("mode").map(vs).unwrap_or_else(|| "spectrum".into());
            let mode_label = match mode.as_str() {
                "waveform" => "示波器",
                "spectrum" => "频谱",
                "waterfall" => "瀑布图",
                "constellation" => "星座图",
                "lissajous" => "李萨如图形",
                "eye" => "眼图",
                "levels" => "电平表",
                _ => "分析器",
            };
            ui.add_space(10.0);
            section_title(ui, "分析器观测", mode_label);
            ui.add_space(4.0);
            if let Some(data) = self.tel.analyzers.get(id).cloned() {
                let view = self.chart_views.entry(id.to_string()).or_default();
                widgets::draw_analyzer(ui, &mode, &data, 190.0, 1.0, view);
                ui.add_space(3.0);
                ui.label(
                    RichText::new(format!(
                        "已累计观测 {} 帧 / 片{}",
                        data.frames_seen,
                        if running { " · 实时刷新中" } else { "" }
                    ))
                    .size(10.5)
                    .color(MUTED),
                );
            } else {
                let (rect, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 120.0), egui::Sense::hover());
                let p = ui.painter_at(rect);
                p.rect_filled(rect, Rounding::same(8.0), Color32::from_rgb(10, 13, 18));
                p.rect_stroke(rect, Rounding::same(8.0), Stroke::new(1.0_f32, BORDER));
                p.text(
                    rect.center(),
                    egui::Align2::CENTER_CENTER,
                    if running { "等待实时数据…" } else { "停止中 · 运行后显示实时观测" },
                    egui::FontId::proportional(12.0),
                    MUTED,
                );
            }
        }
    }
}

/// 把编译结果写入节点：契约、入口、参数与变量初值按名称保留。
fn apply_contract(node: &mut Node, res: &Value, source: &str) {
    let Some(script) = node.script.as_mut() else { return };
    script.source = source.to_string();
    script.entry = res.get("entry").and_then(|v| v.as_str()).map(|s| s.to_string());
    script.contract = Some(res.clone());
    let mut params = Map::new();
    if let Some(list) = res.get("params").and_then(|v| v.as_array()) {
        for p in list {
            if let Some(name) = p.get("name").and_then(|v| v.as_str()) {
                let v = node
                    .params
                    .get(name)
                    .cloned()
                    .or_else(|| p.get("default").cloned())
                    .unwrap_or(Value::Null);
                params.insert(name.to_string(), v);
            }
        }
    }
    node.params = params;
    let mut var_init = Map::new();
    if let Some(list) = res.get("variables").and_then(|v| v.as_array()) {
        for v in list {
            if let Some(name) = v.get("name").and_then(|v| v.as_str()) {
                if let Some(old) = script.var_init.get(name) {
                    var_init.insert(name.to_string(), old.clone());
                }
            }
        }
    }
    script.var_init = var_init;
    if node.name.as_ref().map(|n| n.trim().is_empty()).unwrap_or(true) {
        if let Some(n) = res.get("name").and_then(|v| v.as_str()).filter(|s| !s.is_empty()) {
            node.name = Some(n.to_string());
        }
    }
}

fn first_diag(res: &Value) -> Option<String> {
    let arr = res.get("diagnostics").and_then(|v| v.as_array())?;
    let d = arr.iter().find(|d| d.get("severity").and_then(|v| v.as_str()) != Some("warning"))?;
    let msg = d.get("message").and_then(|v| v.as_str()).unwrap_or("编译失败");
    let line = d.get("line").and_then(|v| v.as_u64()).unwrap_or(0);
    Some(if line > 0 { format!("第 {line} 行：{msg}") } else { msg.to_string() })
}

#[allow(dead_code)]
fn _keep(_: &CatalogParam, _: &compile::Analysis, _: &str) {
    let _ = script_template("process");
}
