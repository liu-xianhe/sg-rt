//! 「波形记录器」窗口内容：从播放开始持续记录的波形（时域图 + 瀑布图），
//! 支持缩放查看细节、横向滚动 / 拖动平移与跟随最新；复位后由引擎重建而清空。

use super::theme::*;
use super::widgets;
use crate::engine::RecorderData;
use egui::{Align2, Color32, Pos2, Rect, RichText, Rounding, Shape, Stroke, Ui, Vec2};

#[derive(Clone, Debug)]
pub struct RecorderView {
    pub zoom: f32,
    pub start_s: f64,
    pub follow: bool,
    pub show_wave: bool,
    pub show_waterfall: bool,
}

impl Default for RecorderView {
    fn default() -> Self {
        Self {
            zoom: 1.0,
            start_s: 0.0,
            follow: true,
            show_wave: true,
            show_waterfall: true,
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

impl super::app::App {
    pub fn recorder_content(&mut self, ui: &mut Ui, id: &str) {
        let Some(data) = self.tel.recordings.get(id).cloned() else {
            ui.centered_and_justified(|ui| {
                ui.label(RichText::new("等待波形记录器数据…（点击「▶ 开始」运行）").size(12.0).color(MUTED));
            });
            return;
        };
        let view = self.recorder_views.entry(id.to_string()).or_default();
        let dur = data.duration_s.max(0.001);
        let span = (dur / view.zoom.max(1.0) as f64).max(0.02);
        if view.follow {
            view.start_s = (dur - span).max(0.0);
        }
        let max_start = (dur - span).max(0.0);
        view.start_s = view.start_s.clamp(0.0, max_start);
        let start = view.start_s;
        let end = start + span;

        // ---- 顶部工具栏 ----
        let mut zoom_in = false;
        let mut zoom_out = false;
        let mut follow = false;
        let mut reset = false;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 5.0;
            ui.label(RichText::new(format!("已录 {}", fmt_time(dur))).size(11.5).strong().color(TEXT));
            ui.label(
                RichText::new(format!(
                    "窗口 {} … {}（{:.1}×）",
                    fmt_time(start),
                    fmt_time(end),
                    view.zoom
                ))
                .size(11.0)
                .color(TEXT_DIM),
            );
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
                reset = true;
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if widgets::chip_button(ui, "瀑布图", view.show_waterfall, AMBER).clicked() {
                    view.show_waterfall = !view.show_waterfall;
                }
                if widgets::chip_button(ui, "时域图", view.show_wave, ACCENT).clicked() {
                    view.show_wave = !view.show_wave;
                }
            });
        });
        if zoom_in {
            view.zoom = (view.zoom * 1.6).min(5000.0);
            view.follow = false;
        }
        if zoom_out {
            view.zoom = (view.zoom / 1.6).max(1.0);
        }
        if follow {
            view.follow = true;
        }
        if reset {
            view.zoom = 1.0;
            view.follow = true;
        }

        // ---- 横向滚动条（左右滚动查看任意时间段） ----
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

        // egui 浮窗尺寸由内容尺寸决定，而 allocate_exact_size 会额外附加
        // spacing.item_spacing.y（默认 6 px）。归零后让两图高度 + 4 px 间距
        // 精确等于 available_height：既不逐帧撑大到屏幕上限，也不逐帧收缩。
        ui.spacing_mut().item_spacing.y = 0.0;
        let avail = ui.available_height().max(120.0);
        let (wave_h, wf_h) = match (view.show_wave, view.show_waterfall) {
            (true, true) => {
                let wh = (avail * 0.56).max(60.0).min((avail - 64.0).max(0.0));
                (wh, (avail - wh - 4.0).max(0.0))
            }
            (true, false) => (avail, 0.0),
            (false, true) => (0.0, avail),
            (false, false) => (0.0, 0.0),
        };

        if view.show_wave {
            draw_wave_panel(ui, &data, view, start, end, wave_h);
        }
        if view.show_waterfall {
            ui.add_space(4.0);
            draw_waterfall_panel(ui, &data, view, start, end, wf_h);
        }
    }
}

/// 从分块粗采样中按列取 min/max 包络（ stride 限制每列采样数，保证长时录制仍流畅）。
fn sample_envelope_coarse(
    data: &RecorderData,
    t0: f64,
    t1: f64,
    cols: usize,
) -> Vec<(f32, f32)> {
    let dt = data.coarse_dt.max(1e-6);
    let total = data.coarse_len;
    let mut out = Vec::with_capacity(cols);
    let sample_at = |idx: usize| -> Option<f32> {
        if idx >= total {
            return None;
        }
        let mut rem = idx;
        for chunk in &data.coarse_chunks {
            if rem < chunk.len() {
                return Some(chunk[rem]);
            }
            rem -= chunk.len();
        }
        None
    };
    for c in 0..cols {
        let a = t0 + (t1 - t0) * c as f64 / cols as f64;
        let b = t0 + (t1 - t0) * (c + 1) as f64 / cols as f64;
        let i0 = (a / dt).floor().max(0.0) as usize;
        let i1 = ((b / dt).ceil() as usize).min(total).max(i0 + 1);
        let stride = ((i1 - i0) / 8).max(1);
        let mut lo = f32::INFINITY;
        let mut hi = f32::NEG_INFINITY;
        let mut i = i0;
        while i < i1 {
            if let Some(v) = sample_at(i) {
                lo = lo.min(v);
                hi = hi.max(v);
            }
            i += stride;
        }
        if !lo.is_finite() {
            lo = 0.0;
            hi = 0.0;
        }
        out.push((lo, hi));
    }
    out
}

/// 从最近原始样点缓冲按列取 min/max 包络（细节放大时替代粗采样）。
fn sample_envelope_fine(data: &RecorderData, t0: f64, t1: f64, cols: usize) -> Vec<(f32, f32)> {
    let fs = data.sample_rate.max(1.0) as f64;
    let fine = &data.fine;
    let mut out = Vec::with_capacity(cols);
    for c in 0..cols {
        let a = t0 + (t1 - t0) * c as f64 / cols as f64;
        let b = t0 + (t1 - t0) * (c + 1) as f64 / cols as f64;
        let i0 = ((a - data.fine_start_s) * fs).floor().max(0.0) as usize;
        let i1 = (((b - data.fine_start_s) * fs).ceil().max(0.0) as usize).min(fine.len()).max(i0 + 1);
        if i0 >= fine.len() {
            out.push((0.0, 0.0));
            continue;
        }
        let stride = ((i1 - i0) / 8).max(1);
        let mut lo = f32::INFINITY;
        let mut hi = f32::NEG_INFINITY;
        let mut i = i0;
        while i < i1 {
            let v = fine[i];
            lo = lo.min(v);
            hi = hi.max(v);
            i += stride;
        }
        if !lo.is_finite() {
            lo = 0.0;
            hi = 0.0;
        }
        out.push((lo, hi));
    }
    out
}

fn draw_wave_panel(ui: &mut Ui, data: &RecorderData, view: &mut RecorderView, start: f64, end: f64, h: f32) {
    let w = ui.available_width().max(160.0);
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, h), egui::Sense::click_and_drag());
    let p = ui.painter_at(rect);
    p.rect_filled(rect, Rounding::same(5.0), Color32::from_rgb(11, 13, 17));
    p.rect_stroke(rect, Rounding::same(5.0), Stroke::new(1.0_f32, BORDER));
    let inner = rect.shrink(8.0);
    let plot = widgets::plot_rect(inner, 48.0, 10.0, 15.0, 6.0);
    if plot.width() < 20.0 || plot.height() < 20.0 {
        return;
    }
    let span = end - start;
    let cols = (plot.width().max(1.0) / 2.0).ceil() as usize;
    let use_fine = span <= (data.fine.len() as f64 / data.sample_rate.max(1.0) as f64)
        && start >= data.fine_start_s - 1e-3;
    let env = if use_fine {
        sample_envelope_fine(data, start, end, cols)
    } else {
        sample_envelope_coarse(data, start, end, cols)
    };
    let amp = env.iter().fold(0.2f32, |m, &(lo, hi)| m.max(lo.abs()).max(hi.abs())) * 1.15;
    let amp = amp.min(8.0);
    let yt = vec![
        (0.0, format!("{:.2}", -amp)),
        (0.5, "0".to_string()),
        (1.0, format!("{amp:.2}")),
    ];
    let xt = (0..=4)
        .map(|i| (i as f32 / 4.0, fmt_time(start + span * i as f64 / 4.0)))
        .collect::<Vec<_>>();
    widgets::draw_axes(&p, plot, 1.0, &xt, &yt, true);
    let cy = plot.center().y;
    p.line_segment(
        [Pos2::new(plot.left(), cy), Pos2::new(plot.right(), cy)],
        Stroke::new(1.0_f32, widgets::AXIS_COL),
    );

    let pc = p.with_clip_rect(plot);
    let dy = plot.height() * 0.5 / amp;
    let dx = plot.width() / cols as f32;
    let hi_pts: Vec<Pos2> = env
        .iter()
        .enumerate()
        .map(|(i, &(_, hi))| Pos2::new(plot.left() + (i as f32 + 0.5) * dx, cy - hi * dy))
        .collect();
    let lo_pts: Vec<Pos2> = env
        .iter()
        .enumerate()
        .map(|(i, &(lo, _))| Pos2::new(plot.left() + (i as f32 + 0.5) * dx, cy - lo * dy))
        .collect();
    // 连续上下包络折线（避免柱状竖条观感），中间以半透明带连接
    for i in 0..cols.saturating_sub(1) {
        let quad = vec![hi_pts[i], hi_pts[i + 1], lo_pts[i + 1], lo_pts[i]];
        pc.add(Shape::convex_polygon(quad, alpha(ACCENT, 48), Stroke::NONE));
    }
    pc.add(Shape::line(hi_pts, Stroke::new(1.25_f32, ACCENT)));
    pc.add(Shape::line(lo_pts, Stroke::new(1.0_f32, alpha(ACCENT, 190))));

    // 提示标签：当前视图使用的精度
    let tag = if use_fine { "波形记录器 · 原始样点" } else { "波形记录器 · 长时波形" };
    widgets::text(&p, Pos2::new(plot.left() + 6.0, plot.top() + 8.0), Align2::LEFT_TOP, tag, 10.0, TEXT_DIM);

    apply_nav(&resp, ui, view, data, plot, start, span);
}

fn apply_nav(
    resp: &egui::Response,
    ui: &Ui,
    view: &mut RecorderView,
    data: &RecorderData,
    plot: Rect,
    start: f64,
    span: f64,
) {
    if !resp.hovered() && !resp.dragged() {
        return;
    }
    let scroll = ui.input(|i| i.raw_scroll_delta);
    if scroll.y.abs() > 0.01 {
        let ptr = ui.input(|i| i.pointer.hover_pos()).unwrap_or(plot.center());
        let tx = ((ptr.x - plot.left()) / plot.width().max(1.0)).clamp(0.0, 1.0) as f64;
        let anchor = start + tx * span;
        let factor = if scroll.y < 0.0 { 1.25 } else { 1.0 / 1.25 };
        let new_zoom = (view.zoom * factor).clamp(1.0, 5000.0);
        let new_span = (data.duration_s.max(0.001) / new_zoom as f64).max(0.02);
        view.start_s = (anchor - tx * new_span).clamp(0.0, (data.duration_s - new_span).max(0.0));
        view.zoom = new_zoom;
        view.follow = view.start_s >= (data.duration_s - new_span).max(0.0) - new_span * 0.002;
    }
    if scroll.x.abs() > 0.01 {
        view.start_s += scroll.x as f64 / plot.width().max(1.0) as f64 * span;
        view.follow = false;
    }
    if resp.dragged_by(egui::PointerButton::Primary) {
        let d = resp.drag_delta();
        view.start_s -= d.x as f64 / plot.width().max(1.0) as f64 * span;
        view.follow = false;
    }
}

fn draw_waterfall_panel(ui: &mut Ui, data: &RecorderData, view: &RecorderView, start: f64, end: f64, h: f32) {
    let w = ui.available_width().max(160.0);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(w, h), egui::Sense::hover());
    let p = ui.painter_at(rect);
    p.rect_filled(rect, Rounding::same(5.0), Color32::from_rgb(11, 13, 17));
    p.rect_stroke(rect, Rounding::same(5.0), Stroke::new(1.0_f32, BORDER));
    let inner = rect.shrink(8.0);
    let plot = widgets::plot_rect(inner, 48.0, 54.0, 15.0, 6.0);
    if plot.width() < 20.0 || plot.height() < 20.0 {
        return;
    }
    let span = (end - start).max(1e-6);
    let n = data.waterfall_len();
    let hop = data.wf_hop_s.max(1e-6);
    let dur = data.duration_s;
    // 第 i 行时间 t_i = last_t + i*hop；直接定位可见索引区间，不遍历无限历史
    let last_t = dur - (n.saturating_sub(1) as f64) * hop;
    let i0 = ((start - hop - last_t) / hop).ceil().max(0.0) as usize;
    let i1 = (((end + hop - last_t) / hop).floor().max(0.0) as usize).min(n);
    let rows_in_view: Vec<(f64, &[f32])> = if i1 > i0 {
        data.waterfall_range(i0, i1)
            .map(|(i, row)| (last_t + i as f64 * hop, row))
            .collect()
    } else {
        Vec::new()
    };
    // 横轴为时间（与上方时域图窗口 start..end 严格对齐），纵轴为频率 0 .. fs/2
    let xt = (0..=4)
        .map(|i| (i as f32 / 4.0, fmt_time(start + span * i as f64 / 4.0)))
        .collect::<Vec<_>>();
    let yt = (0..=4)
        .map(|i| (i as f32 / 4.0, widgets::fmt_freq(data.sample_rate * 0.5 * i as f32 / 4.0)))
        .collect::<Vec<_>>();
    widgets::draw_axes(&p, plot, 1.0, &xt, &yt, true);

    if rows_in_view.is_empty() {
        widgets::text(
            &p,
            plot.center(),
            Align2::CENTER_CENTER,
            "瀑布图历史从播放开始持续累积（复位清空）",
            10.5,
            MUTED,
        );
    } else {
        let pc = p.with_clip_rect(plot);
        let max_rows = 120usize;
        let step = (rows_in_view.len() / max_rows).max(1);
        let cw = (hop * step as f64 / span * plot.width() as f64).max(2.0) as f32;
        let cols = rows_in_view[0].1.len().max(1);
        let max_cols = 96usize;
        let col_step = (cols / max_cols).max(1);
        let nrows = (cols + col_step - 1) / col_step;
        let rh = plot.height() / nrows as f32;
        for &(t, row) in rows_in_view.iter().step_by(step) {
            let x = plot.left() + ((t - start) / span) as f32 * plot.width();
            let mut ci = 0usize;
            let mut y = plot.bottom();
            while ci < cols {
                let db = row[ci];
                let t_col = ((db - data.db_min) / (data.db_max - data.db_min).max(1e-6)).clamp(0.0, 1.0);
                pc.rect_filled(
                    Rect::from_min_max(Pos2::new(x, y - rh - 0.5), Pos2::new(x + cw + 0.5, y)),
                    Rounding::same(0.0),
                    widgets::intensity_color(t_col),
                );
                ci += col_step;
                y -= rh;
            }
        }
    }
    widgets::draw_colorbar(&p, plot, 1.0, data.db_min, data.db_max);
    widgets::text(&p, Pos2::new(plot.left() + 6.0, plot.top() + 8.0), Align2::LEFT_TOP, "瀑布图 · 时间 / 频率", 10.0, TEXT_DIM);
    let _ = view;
}
