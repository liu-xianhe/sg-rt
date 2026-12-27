//! 通用绘制组件：电平表、分析器图形（随画布缩放）、卡片按钮。

use super::theme::*;
use crate::engine::AnalyzerData;
use egui::{Align2, Color32, FontId, Painter, Pos2, Rect, Response, Rounding, Sense, Shape, Stroke, Ui, Vec2};

pub fn text(
    painter: &Painter,
    pos: Pos2,
    align: Align2,
    s: impl Into<String>,
    size: f32,
    color: Color32,
) {
    painter.text(pos, align, s.into(), FontId::proportional(size.max(7.0)), color);
}

pub fn text_mono(
    painter: &Painter,
    pos: Pos2,
    align: Align2,
    s: impl Into<String>,
    size: f32,
    color: Color32,
) {
    painter.text(pos, align, s.into(), FontId::monospace(size.max(7.0)), color);
}

/// 圆角小徽标（纯绘制），返回尺寸。
pub fn badge(painter: &Painter, pos: Pos2, label: &str, color: Color32, size: f32) -> Vec2 {
    let font = FontId::proportional(size.max(7.0));
    let galley = painter.layout_no_wrap(label.to_string(), font, color);
    let pad = Vec2::new(7.0, 2.5);
    let rect = Rect::from_min_size(pos, galley.size() + pad * 2.0);
    painter.rect_filled(rect, Rounding::same(4.0), alpha(color, 26));
    painter.rect_stroke(rect, Rounding::same(4.0), Stroke::new(1.0_f32, alpha(color, 90)));
    painter.galley(pos + pad, galley, color);
    rect.size()
}

/// 电平条：db ∈ [-60, 0]（更小视为静音），peak 可选。
pub fn meter_bar(painter: &Painter, rect: Rect, db: f32, peak: Option<f32>) {
    let rr = Rounding::same((rect.height() * 0.5).min(3.0));
    painter.rect_filled(rect, rr, Color32::from_rgb(22, 26, 34));
    let t = ((db + 60.0) / 60.0).clamp(0.0, 1.0);
    if t > 0.002 {
        let fill = Rect::from_min_size(rect.min, Vec2::new(rect.width() * t, rect.height()));
        painter.rect_filled(fill, rr, level_color(db));
    }
    if let Some(pk) = peak {
        let tp = ((pk + 60.0) / 60.0).clamp(0.0, 1.0);
        if tp > 0.002 {
            let x = rect.left() + rect.width() * tp;
            painter.line_segment(
                [Pos2::new(x, rect.top()), Pos2::new(x, rect.bottom())],
                Stroke::new(2.0_f32, mix(level_color(pk), Color32::WHITE, 0.45)),
            );
        }
    }
    for d in [-48.0f32, -24.0, -12.0, -6.0, -3.0] {
        let x = rect.left() + rect.width() * ((d + 60.0) / 60.0);
        painter.line_segment(
            [Pos2::new(x, rect.top()), Pos2::new(x, rect.bottom())],
            Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(0, 0, 0, 70)),
        );
    }
}

fn db_color(t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    if t < 0.45 {
        mix(Color32::from_rgb(14, 22, 40), BLUE, t / 0.45)
    } else if t < 0.75 {
        mix(BLUE, ACCENT, (t - 0.45) / 0.30)
    } else if t < 0.9 {
        mix(ACCENT, AMBER, (t - 0.75) / 0.15)
    } else {
        mix(AMBER, RED, (t - 0.9) / 0.1)
    }
}

/// 分析仪实时图表的显示范围视图：滚轮调节范围（可放大到子区间）、放大后拖动平移、双击复位。
/// 每个分析仪节点各存一份（与节点卡片、频谱放大窗共享同一种显示模式与同一显示范围）。
#[derive(Clone, Debug)]
pub struct ChartView {
    pub mode: String,
    pub zoom: f32,
    /// 横向可见范围中心（0..1 归一化：频率 / 时间列）
    pub cx: f32,
    /// 纵向可见范围中心（仅梅尔频谱 / 瀑布图等二维图使用）
    pub cy: f32,
}

impl Default for ChartView {
    fn default() -> Self {
        Self { mode: String::new(), zoom: 1.0, cx: 0.5, cy: 0.5 }
    }
}

impl ChartView {
    pub fn reset(&mut self) {
        self.zoom = 1.0;
        self.cx = 0.5;
        self.cy = 0.5;
    }

    fn span(&self) -> f32 {
        1.0 / self.zoom.max(1.0)
    }

    pub fn x_range(&self) -> (f32, f32) {
        let s = self.span();
        let x0 = (self.cx - s * 0.5).clamp(0.0, 1.0 - s);
        (x0, x0 + s)
    }

    pub fn y_range(&self) -> (f32, f32) {
        let s = self.span();
        let y0 = (self.cy - s * 0.5).clamp(0.0, 1.0 - s);
        (y0, y0 + s)
    }
}

/// 绘制分析器观测图；`zoom` 用于让图表内的文字、线宽随画布等比例缩放。
/// `view` 为图表显示范围（滚轮缩放 / 双击复位），绘制后同步更新。
pub fn draw_analyzer(
    ui: &mut Ui,
    mode: &str,
    data: &AnalyzerData,
    height: f32,
    zoom: f32,
    view: &mut ChartView,
) -> Response {
    let z = zoom.clamp(0.45, 2.2);
    let w = ui.available_width().max(120.0);
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, height), Sense::click_and_drag());
    let p = ui.painter_at(rect);
    let rr = Rounding::same(5.0);
    p.rect_filled(rect, rr, Color32::from_rgb(11, 13, 17));
    p.rect_stroke(rect, rr, Stroke::new(1.0_f32, BORDER));
    let inner = rect.shrink(8.0 * z);
    if inner.width() < 10.0 || inner.height() < 10.0 {
        return resp;
    }
    let two_d = matches!(mode, "mel" | "waterfall");
    let can_zoom = mode != "levels";
    if view.mode != mode {
        view.mode = mode.to_string();
        view.reset();
    }
    // 与各图实际绘图区一致的边距（见各 draw_* 函数），让缩放锚点 / 拖动平移与指针位置对齐
    let (pad_l, pad_r, pad_b, pad_t) = match mode {
        "mel" | "waterfall" => (40.0 * z, 46.0 * z, 14.0 * z, 10.0 * z),
        "spectrum" => (27.0 * z, 5.0 * z, 14.0 * z, 6.0 * z),
        "constellation" | "lissajous" => (26.0 * z, 8.0 * z, 14.0 * z, 6.0 * z),
        "eye" => (28.0 * z, 6.0 * z, 14.0 * z, 6.0 * z),
        _ => (25.0 * z, 5.0 * z, 14.0 * z, 6.0 * z),
    };
    let zone = plot_rect(inner, pad_l, pad_r, pad_b, pad_t);
    let zone = if zone.width() > 8.0 && zone.height() > 8.0 { zone } else { inner };
    if can_zoom {
        // 滚轮：以指针位置为锚点调节显示范围（滚轮向上放大、向下缩小，范围限制在数据区间内）
        let hovered = resp.hovered() || resp.dragged();
        let scroll = ui.input(|i| if hovered { i.raw_scroll_delta.y } else { 0.0 });
        if scroll.abs() > 0.01 && hovered {
            let ptr = ui.input(|i| i.pointer.hover_pos()).unwrap_or(zone.center());
            let tx = ((ptr.x - zone.left()) / zone.width().max(1.0)).clamp(0.0, 1.0);
            let ty = ((ptr.y - zone.top()) / zone.height().max(1.0)).clamp(0.0, 1.0);
            let new_zoom = (view.zoom * (scroll * 0.006).exp()).clamp(1.0, 64.0);
            if (new_zoom - view.zoom).abs() > 1e-5 {
                let old_s = 1.0 / view.zoom;
                let new_s = 1.0 / new_zoom;
                let ox = (view.cx - old_s * 0.5).clamp(0.0, 1.0 - old_s);
                let ax = ox + tx * old_s;
                let nx = (ax - tx * new_s).clamp(0.0, 1.0 - new_s);
                view.cx = (nx + new_s * 0.5).clamp(new_s * 0.5, 1.0 - new_s * 0.5);
                if two_d {
                    let oy = (view.cy - old_s * 0.5).clamp(0.0, 1.0 - old_s);
                    let ay = oy + ty * old_s;
                    let ny = (ay - ty * new_s).clamp(0.0, 1.0 - new_s);
                    view.cy = (ny + new_s * 0.5).clamp(new_s * 0.5, 1.0 - new_s * 0.5);
                }
                view.zoom = new_zoom;
            }
        }
        if resp.double_clicked() {
            view.reset();
        }
        // 放大后左键拖动平移可见区间
        if resp.dragged_by(egui::PointerButton::Primary) && view.zoom > 1.001 {
            let d = resp.drag_delta();
            let s = 1.0 / view.zoom;
            view.cx = (view.cx - d.x / zone.width().max(1.0) * s).clamp(s * 0.5, 1.0 - s * 0.5);
            if two_d {
                view.cy = (view.cy - d.y / zone.height().max(1.0) * s).clamp(s * 0.5, 1.0 - s * 0.5);
            }
        }
        if view.zoom <= 1.0001 {
            view.reset();
        }
    }
    let (x0, x1) = view.x_range();
    let (y0, y1) = view.y_range();
    let pc = p.with_clip_rect(inner);
    match mode {
        "waveform" => draw_waveform(&pc, inner, data, z, x0, x1),
        "eye" => draw_eye(&pc, inner, data, z, x0, x1),
        "time" => draw_time(&pc, inner, data, z, x0, x1),
        "spectrum" => draw_spectrum(&pc, inner, data, z, x0, x1, view.zoom),
        "mel" => draw_mel(&pc, inner, data, z, x0, x1, y0, y1),
        "waterfall" => draw_waterfall(&pc, inner, data, z, x0, x1, y0, y1),
        "constellation" => draw_constellation(&pc, inner, data, z, view.zoom),
        "lissajous" => draw_lissajous(&pc, inner, data, z, view.zoom),
        "levels" => draw_levels(&pc, inner, data, z),
        _ => draw_waveform(&pc, inner, data, z, x0, x1),
    }
    if can_zoom && (resp.hovered() || view.zoom > 1.001) {
        let msg = if view.zoom > 1.001 {
            format!("×{:.1} · 滚轮调范围 · 拖动平移 · 双击复位", view.zoom)
        } else {
            "滚轮调节显示范围".to_string()
        };
        let tag_x = if two_d {
            rect.right() - 54.0 * z
        } else {
            rect.right() - 6.0
        };
        tag_text(
            &p,
            Pos2::new(tag_x, rect.top() + 12.0),
            true,
            &msg,
            fs(9.0, z),
            alpha(TEXT_DIM, 225),
        );
    }
    resp
}

// ---------------------------------------------------------------------------
// 图表通用：坐标轴、刻度、折线 / 面积填充、强度色标
// ---------------------------------------------------------------------------

pub const AXIS_COL: Color32 = Color32::from_rgb(66, 74, 90);

pub fn fs(base: f32, z: f32) -> f32 {
    (base * z).max(7.0)
}

/// 强度热力色（梅尔 / 瀑布）：深蓝 → 靛紫 → 洋红 → 橙 → 浅黄（magma 风格）。
pub fn intensity_color(t: f32) -> Color32 {
    const STOPS: [(f32, [u8; 3]); 6] = [
        (0.00, [8, 10, 26]),
        (0.20, [32, 32, 96]),
        (0.40, [104, 28, 128]),
        (0.60, [190, 46, 112]),
        (0.80, [244, 118, 48]),
        (1.00, [252, 226, 122]),
    ];
    let t = t.clamp(0.0, 1.0);
    for w in STOPS.windows(2) {
        let (t0, c0) = w[0];
        let (t1, c1) = w[1];
        if t <= t1 {
            let f = ((t - t0) / (t1 - t0).max(1e-6)).clamp(0.0, 1.0);
            let lerp = |a: u8, b: u8| (a as f32 + (b as f32 - a as f32) * f).round() as u8;
            return Color32::from_rgb(lerp(c0[0], c1[0]), lerp(c0[1], c1[1]), lerp(c0[2], c1[2]));
        }
    }
    Color32::from_rgb(252, 226, 122)
}

/// 在图表可用区 `inner` 内按留白切出绘图区：左留给纵轴刻度，右留给色标 / 标注，下留给横轴刻度。
pub fn plot_rect(inner: Rect, left: f32, right: f32, bottom: f32, top: f32) -> Rect {
    Rect::from_min_max(
        Pos2::new(inner.left() + left, inner.top() + top),
        Pos2::new(inner.right() - right, inner.bottom() - bottom),
    )
}

/// 画坐标轴框（左轴 + 下轴）、刻度线与刻度文字，可选网格；数据图与热力图共用。
pub fn draw_axes(
    p: &Painter,
    plot: Rect,
    z: f32,
    xticks: &[(f32, String)],
    yticks: &[(f32, String)],
    grid: bool,
) {
    if grid {
        for (t, _) in xticks {
            if *t > 0.001 && *t < 0.999 {
                let x = plot.left() + plot.width() * *t;
                p.line_segment(
                    [Pos2::new(x, plot.top()), Pos2::new(x, plot.bottom())],
                    Stroke::new(1.0_f32, GRID),
                );
            }
        }
        for (t, _) in yticks {
            if *t > 0.001 && *t < 0.999 {
                let y = plot.bottom() - plot.height() * *t;
                p.line_segment(
                    [Pos2::new(plot.left(), y), Pos2::new(plot.right(), y)],
                    Stroke::new(1.0_f32, GRID),
                );
            }
        }
    }
    p.line_segment(
        [Pos2::new(plot.left(), plot.top()), Pos2::new(plot.left(), plot.bottom())],
        Stroke::new(1.0_f32, AXIS_COL),
    );
    p.line_segment(
        [Pos2::new(plot.left(), plot.bottom()), Pos2::new(plot.right(), plot.bottom())],
        Stroke::new(1.0_f32, AXIS_COL),
    );
    let lsz = fs(8.0, z);
    for (t, label) in yticks {
        let y = plot.bottom() - plot.height() * t.clamp(0.0, 1.0);
        p.line_segment(
            [Pos2::new(plot.left() - 3.0, y), Pos2::new(plot.left(), y)],
            Stroke::new(1.0_f32, AXIS_COL),
        );
        text(
            p,
            Pos2::new(plot.left() - 4.5, y),
            Align2::RIGHT_CENTER,
            label.as_str(),
            lsz,
            alpha(TEXT_DIM, 215),
        );
    }
    for (t, label) in xticks {
        let x = plot.left() + plot.width() * t.clamp(0.0, 1.0);
        p.line_segment(
            [Pos2::new(x, plot.bottom()), Pos2::new(x, plot.bottom() + 3.0)],
            Stroke::new(1.0_f32, AXIS_COL),
        );
        let a = if *t <= 0.02 {
            Align2::LEFT_TOP
        } else if *t >= 0.98 {
            Align2::RIGHT_TOP
        } else {
            Align2::CENTER_TOP
        };
        text(
            p,
            Pos2::new(x, plot.bottom() + 3.5),
            a,
            label.as_str(),
            lsz,
            alpha(TEXT_DIM, 215),
        );
    }
}

/// 图表左上角的内嵌标题（带深色底，避免压在曲线 / 热力图上难辨）。
fn chart_tag(p: &Painter, plot: Rect, z: f32, title: &str) {
    tag_text(
        p,
        Pos2::new(plot.left() + 5.0 * z, plot.top() + 9.0 * z),
        false,
        title,
        fs(8.5, z),
        alpha(TEXT_DIM, 230),
    );
}

/// 折线 + 曲线下方渐变面积填充（Mesh 三角化，天然连续，不会像柱状条一样出现断缝）。
fn area_line(
    p: &Painter,
    pts: &[Pos2],
    top_cols: &[Color32],
    base_y: f32,
    line_col: Color32,
    line_w: f32,
    base_col: Color32,
) {
    if pts.len() >= 2 {
        let mut mesh = egui::Mesh::default();
        for (i, pt) in pts.iter().enumerate() {
            let tc = top_cols.get(i).copied().unwrap_or(line_col);
            mesh.colored_vertex(*pt, tc);
            mesh.colored_vertex(Pos2::new(pt.x, base_y), base_col);
        }
        for i in 0..pts.len() - 1 {
            let a = (i * 2) as u32;
            mesh.add_triangle(a, a + 2, a + 1);
            mesh.add_triangle(a + 1, a + 2, a + 3);
        }
        p.add(Shape::mesh(mesh));
        p.add(Shape::line(pts.to_vec(), Stroke::new(line_w, line_col)));
    } else if let Some(pt) = pts.first() {
        p.circle_filled(*pt, (line_w * 1.2).max(1.4), line_col);
    }
}

/// 对原始样点按像素列线性插值重采样，得到连续折线点（放大时在真实样点间插值，而非柱状条）。
fn trace_points(samples: &[f32], plot: Rect, x0: f32, x1: f32, lo: f32, hi: f32) -> Vec<Pos2> {
    let n = samples.len();
    if n == 0 {
        return Vec::new();
    }
    let cols = (plot.width().ceil() as usize).clamp(2, 1600);
    let y_of = |v: f32| -> f32 {
        let t = ((v.clamp(lo, hi) - lo) / (hi - lo).max(1e-6)).clamp(0.0, 1.0);
        plot.bottom() - t * plot.height()
    };
    let sample_at = |pos: f32| -> f32 {
        if n == 1 {
            return samples[0];
        }
        let q = pos.clamp(0.0, (n - 1) as f32);
        let i = q.floor() as usize;
        let f = q - i as f32;
        let a = samples[i.min(n - 1)];
        let b = samples[(i + 1).min(n - 1)];
        a + (b - a) * f
    };
    let span = (x1 - x0).max(1e-6);
    let mut pts = Vec::with_capacity(cols + 1);
    for k in 0..=cols {
        let fx = k as f32 / cols as f32;
        let t = x0 + span * fx;
        let pos = t * (n - 1) as f32;
        let x = plot.left() + fx * plot.width();
        pts.push(Pos2::new(x, y_of(sample_at(pos))));
    }
    pts
}

/// 时域 / 示波：按真实采样率换算时间刻度（毫秒），范围限制在窗口内。
fn time_ticks(n: usize, sr: f32, x0: f32, x1: f32) -> Vec<(f32, String)> {
    let mut out = Vec::new();
    let span_ms = if sr > 1.0 && n > 1 {
        (x1 - x0) * n as f32 / sr * 1000.0
    } else {
        0.0
    };
    for k in 0..4 {
        let f = k as f32 / 3.0;
        let t = x0 + (x1 - x0) * f;
        let label = if sr > 1.0 && n > 1 {
            let raw = -(1.0 - t) * n as f32 / sr * 1000.0;
            let ms = if raw.abs() < 0.005 { 0.0 } else { raw };
            if span_ms >= 100.0 {
                format!("{ms:.0}ms")
            } else if span_ms >= 10.0 {
                format!("{ms:.1}ms")
            } else {
                format!("{ms:.2}ms")
            }
        } else {
            format!("{:.0}", t * n as f32)
        };
        out.push((f, label));
    }
    out
}

/// 幅度轴刻度（±1 满幅归一化）。
fn amp_ticks() -> Vec<(f32, String)> {
    vec![
        (0.0, "-1".into()),
        (0.25, "-0.5".into()),
        (0.5, "0".into()),
        (0.75, "0.5".into()),
        (1.0, "1".into()),
    ]
}

fn fmt_ms(ms: f32) -> String {
    let a = ms.abs();
    if a >= 1000.0 {
        format!("{:.2}s", ms / 1000.0)
    } else if a >= 100.0 {
        format!("{:.0}ms", ms)
    } else if a >= 10.0 {
        format!("{:.1}ms", ms)
    } else {
        format!("{:.2}ms", ms)
    }
}

/// 第 `t`（0..1 频带列）处的梅尔频带中心频率（Hz），与节点侧 `mel_filterbank` 同一套三角滤波器中心。
fn mel_band_hz(t: f32, ncols: usize, sr: f32) -> f32 {
    let hi = 2595.0 * (1.0 + (sr * 0.5) / 700.0).log10();
    let j = t.clamp(0.0, 1.0) * ncols.saturating_sub(1) as f32;
    let m = hi * (j + 1.0) / (ncols as f32 + 1.0);
    700.0 * (10f32.powf(m / 2595.0) - 1.0)
}

/// 二维热力图（梅尔频谱 / 瀑布图）：按强度色彩渲染可见单元，单元边缘无缝贴合并裁剪在绘图区内。
/// 纵轴沿用归一化坐标 0=旧（上）、1=新（下），与可缩放视图 `y0..y1` 一致。
#[allow(clippy::too_many_arguments)]
pub fn draw_heatmap(
    p: &Painter,
    plot: Rect,
    rows: &[&Vec<f32>],
    x0: f32,
    x1: f32,
    y0: f32,
    y1: f32,
    db_min: f32,
    db_max: f32,
) {
    if rows.is_empty() {
        return;
    }
    let nrows = rows.len();
    let ncols = rows.iter().map(|r| r.len()).max().unwrap_or(0).max(1);
    let spanx = (x1 - x0).max(1e-5);
    let spany = (y1 - y0).max(1e-5);
    let pc = p.with_clip_rect(plot);
    let c0 = ((x0 * ncols as f32).floor() as isize).clamp(0, ncols as isize) as usize;
    let c1 = ((x1 * ncols as f32).ceil() as isize).clamp(0, ncols as isize) as usize;
    let r0 = ((y0 * nrows as f32).floor() as isize).clamp(0, nrows as isize) as usize;
    let r1 = ((y1 * nrows as f32).ceil() as isize).clamp(0, nrows as isize) as usize;
    for r in r0..r1 {
        let ty0 = r as f32 / nrows as f32;
        let ty1 = (r + 1) as f32 / nrows as f32;
        let ya = plot.top() + ((ty0 - y0) / spany) * plot.height();
        let yb = plot.top() + ((ty1 - y0) / spany) * plot.height();
        let y_top = ya.min(yb);
        let y_bot = ya.max(yb);
        if y_bot < plot.top() - 1.0 || y_top > plot.bottom() + 1.0 {
            continue;
        }
        let row = rows[r];
        for (c, &db) in row.iter().enumerate() {
            if c < c0 || c >= c1 {
                continue;
            }
            let tx0 = c as f32 / ncols as f32;
            let tx1 = (c + 1) as f32 / ncols as f32;
            let xa = plot.left() + ((tx0 - x0) / spanx) * plot.width();
            let xb = plot.left() + ((tx1 - x0) / spanx) * plot.width();
            let x_l = xa.min(xb);
            let x_r = xa.max(xb);
            if x_r < plot.left() - 1.0 || x_l > plot.right() + 1.0 {
                continue;
            }
            let t = ((db - db_min) / (db_max - db_min)).clamp(0.0, 1.0);
            let cell = Rect::from_min_max(Pos2::new(x_l, y_top), Pos2::new(x_r, y_bot));
            pc.rect_filled(cell, Rounding::ZERO, intensity_color(t));
        }
    }
}

/// 右侧强度色标：连续渐变色条 + dBFS 刻度（与热力图同一 `intensity_color` 映射）。
pub fn draw_colorbar(p: &Painter, plot: Rect, z: f32, db_min: f32, db_max: f32) {
    let gap = 7.0 * z;
    let bw = (9.0 * z).clamp(6.0, 14.0);
    let bar = Rect::from_min_max(
        Pos2::new(plot.right() + gap, plot.top()),
        Pos2::new(plot.right() + gap + bw, plot.bottom()),
    );
    let slices = 48usize;
    for i in 0..slices {
        let t0 = i as f32 / slices as f32;
        let t1 = (i + 1) as f32 / slices as f32;
        let y0 = bar.bottom() - t1 * bar.height();
        let y1 = bar.bottom() - t0 * bar.height();
        let r = Rect::from_min_max(
            Pos2::new(bar.left(), y0),
            Pos2::new(bar.right(), y1 + 0.6),
        );
        p.rect_filled(r, Rounding::ZERO, intensity_color((t0 + t1) * 0.5));
    }
    p.rect_stroke(bar, Rounding::ZERO, Stroke::new(1.0_f32, BORDER));
    let lsz = fs(7.5, z);
    for (t, db) in [
        (0.0f32, db_min),
        (0.5, (db_min + db_max) * 0.5),
        (1.0, db_max),
    ] {
        let y = bar.bottom() - t * bar.height();
        p.line_segment(
            [Pos2::new(bar.right(), y), Pos2::new(bar.right() + 2.5, y)],
            Stroke::new(1.0_f32, AXIS_COL),
        );
        text(
            p,
            Pos2::new(bar.right() + 4.0, y),
            Align2::LEFT_CENTER,
            format!("{db:.0}"),
            lsz,
            alpha(TEXT_DIM, 220),
        );
    }
    text(
        p,
        Pos2::new(bar.center().x, bar.bottom() + 3.5),
        Align2::CENTER_TOP,
        "dBFS",
        lsz,
        alpha(TEXT_DIM, 200),
    );
    text(
        p,
        Pos2::new(bar.center().x, plot.top() - 1.5),
        Align2::CENTER_BOTTOM,
        "强度",
        lsz,
        alpha(TEXT_DIM, 200),
    );
}

/// 一维波形图（示波 / 时域图）：折线 + 曲线下方渐变面积填充，显示幅度与时间坐标轴。
fn draw_trace_chart(
    p: &Painter,
    inner: Rect,
    data: &AnalyzerData,
    z: f32,
    x0: f32,
    x1: f32,
    samples: &[f32],
    title: &str,
) {
    let plot = plot_rect(inner, 25.0 * z, 5.0 * z, 14.0 * z, 6.0 * z);
    if plot.width() < 12.0 || plot.height() < 12.0 {
        return;
    }
    let xt = time_ticks(samples.len(), data.sample_rate, x0, x1);
    let yt = amp_ticks();
    draw_axes(p, plot, z, &xt, &yt, true);
    if samples.is_empty() {
        text(p, plot.center(), Align2::CENTER_CENTER, "等待实时数据…", fs(11.0, z), MUTED);
    } else {
        let pc = p.with_clip_rect(plot);
        let pts = trace_points(samples, plot, x0, x1, -1.0, 1.0);
        let cols = vec![alpha(ACCENT, 66); pts.len()];
        area_line(
            &pc,
            &pts,
            &cols,
            plot.bottom(),
            ACCENT,
            (1.5 * z).clamp(1.2, 2.2),
            alpha(ACCENT, 5),
        );
        // 高倍放大 / 稀疏样点时标出真实采样点
        let n = samples.len();
        let visible = ((x1 - x0) * n as f32).max(0.0);
        if n <= 160 || visible <= 80.0 {
            let last = n.saturating_sub(1);
            let lo_i = ((x0 * last as f32).floor() as isize).clamp(0, last as isize) as usize;
            let hi_i = ((x1 * last as f32).ceil() as isize).clamp(0, last as isize) as usize;
            let span = (x1 - x0).max(1e-6);
            let dot = (1.5 * z).clamp(1.0, 2.2);
            for i in lo_i..=hi_i {
                let t = if last > 0 { i as f32 / last as f32 } else { 0.5 };
                let x = plot.left() + ((t - x0) / span).clamp(0.0, 1.0) * plot.width();
                let y = plot.bottom() - ((samples[i].clamp(-1.0, 1.0) + 1.0) * 0.5) * plot.height();
                pc.circle_filled(Pos2::new(x, y), dot, mix(ACCENT, Color32::WHITE, 0.25));
            }
        }
    }
    chart_tag(p, plot, z, title);
}

/// 眼图：按符号周期将多段波形折叠叠加，横轴为相对判决时刻的 UI（符号周期），
/// 纵轴为幅度；最新一段以琥珀色高亮，其余为青色余辉。
fn draw_eye(p: &Painter, inner: Rect, data: &AnalyzerData, z: f32, x0: f32, x1: f32) {
    let plot = plot_rect(inner, 28.0 * z, 6.0 * z, 14.0 * z, 6.0 * z);
    if plot.width() < 12.0 || plot.height() < 12.0 {
        return;
    }
    let amp = data
        .eye
        .iter()
        .flatten()
        .map(|q| q[1].abs())
        .fold(0.35f32, f32::max)
        .min(4.0)
        * 1.15;
    let amp = amp.max(0.25);
    let xt: Vec<(f32, String)> = [0.0f32, 0.25, 0.5, 0.75, 1.0]
        .iter()
        .map(|f| {
            let ui = -1.0 + 2.0 * (x0 + (x1 - x0) * *f);
            let label = if ui.abs() < 0.02 {
                "0(判决)".to_string()
            } else {
                format!("{:+.1}UI", ui)
            };
            (*f, label)
        })
        .collect();
    let yt: Vec<(f32, String)> = [0.0f32, 0.25, 0.5, 0.75, 1.0]
        .iter()
        .map(|f| (1.0 - *f, format!("{:+.2}", amp - 2.0 * amp * *f)))
        .collect();
    draw_axes(p, plot, z, &xt, &yt, true);
    let span = (x1 - x0).max(1e-5);
    let to_screen = |q: [f32; 2]| -> Pos2 {
        let tx = ((q[0] + 1.0) * 0.5 - x0) / span;
        Pos2::new(
            plot.left() + tx * plot.width(),
            plot.bottom() - ((q[1] / amp + 1.0) * 0.5).clamp(0.0, 1.0) * plot.height(),
        )
    };
    let pc = p.with_clip_rect(plot);
    if data.eye.is_empty() {
        text(p, plot.center(), Align2::CENTER_CENTER, "等待眼图数据…", fs(11.0, z), MUTED);
    } else {
        // 判决时刻竖虚线
        let dec_x = ((0.5 - x0) / span).clamp(-0.1, 1.1);
        if dec_x >= 0.0 && dec_x <= 1.0 {
            let x = plot.left() + dec_x * plot.width();
            let dash = 5.0 * z;
            let mut y = plot.top();
            while y < plot.bottom() {
                pc.line_segment(
                    [Pos2::new(x, y), Pos2::new(x, (y + dash).min(plot.bottom()))],
                    Stroke::new(1.0_f32, alpha(AMBER, 110)),
                );
                y += dash * 2.0;
            }
        }
        let n = data.eye.len();
        for (i, line) in data.eye.iter().enumerate() {
            let is_last = i + 1 == n;
            let col = if is_last {
                alpha(AMBER, 225)
            } else {
                // 越新的轨迹越亮，形成余辉层次
                let a = 24.0 + 42.0 * (i + 1) as f32 / n as f32;
                alpha(ACCENT, a as u8)
            };
            let pts: Vec<Pos2> = line.iter().map(|&q| to_screen(q)).collect();
            pc.add(Shape::line(
                pts,
                Stroke::new(
                    if is_last { (1.7 * z).clamp(1.2, 2.4) } else { (0.9 * z).clamp(0.7, 1.3) },
                    col,
                ),
            ));
        }
    }
    chart_tag(
        p,
        plot,
        z,
        &format!("眼图 · {:.0} Bd · {} 段叠加", data.eye_symbol_rate, data.eye.len()),
    );
}

/// 示波：最近 2048 个原始样点按折线 / 渐变面积绘制（不再画竖条柱状图）。
fn draw_waveform(p: &Painter, inner: Rect, data: &AnalyzerData, z: f32, x0: f32, x1: f32) {
    let samples: &[f32] = if !data.scope.is_empty() {
        &data.scope
    } else {
        &data.time
    };
    draw_trace_chart(p, inner, data, z, x0, x1, samples, "示波 · 幅度 / 时间");
}

/// 时域图：最近 1024 个原始样点按折线 / 渐变面积绘制（放大后仍是连续折线，不是柱状图）。
fn draw_time(p: &Painter, inner: Rect, data: &AnalyzerData, z: f32, x0: f32, x1: f32) {
    draw_trace_chart(p, inner, data, z, x0, x1, &data.time, "时域图 · 幅度 / 时间");
}

/// 频谱：1024 个精细频点的折线 + 按幅度着色的渐变面积，显示频率 / 幅度坐标轴。
fn draw_spectrum(
    p: &Painter,
    inner: Rect,
    data: &AnalyzerData,
    z: f32,
    x0: f32,
    x1: f32,
    zoom: f32,
) {
    let plot = plot_rect(inner, 27.0 * z, 5.0 * z, 14.0 * z, 6.0 * z);
    if plot.width() < 12.0 || plot.height() < 12.0 {
        return;
    }
    const DB_MIN: f32 = -100.0;
    const DB_MAX: f32 = 0.0;
    let yt = vec![
        (0.0, "-100".to_string()),
        (0.2, "-80".to_string()),
        (0.4, "-60".to_string()),
        (0.6, "-40".to_string()),
        (0.8, "-20".to_string()),
        (1.0, "0".to_string()),
    ];
    let bins: &[f32] = if data.spectrum_fine.len() >= 2 {
        &data.spectrum_fine
    } else {
        &data.spectrum
    };
    let full_hz = if data.sample_rate > 1.0 {
        data.sample_rate * 0.5
    } else {
        0.0
    };
    let mut xt = Vec::new();
    let fracs = [0.0f32, 0.25, 0.5, 0.75, 1.0];
    for (k, f) in fracs.iter().enumerate() {
        let t = x0 + (x1 - x0) * *f;
        let label = if full_hz > 0.0 {
            fmt_freq(t * full_hz)
        } else if zoom <= 1.001 {
            match k {
                0 => "0".to_string(),
                1 => "fs/8".to_string(),
                2 => "fs/4".to_string(),
                3 => "3fs/8".to_string(),
                _ => "fs/2".to_string(),
            }
        } else if t <= 0.002 {
            "0".to_string()
        } else if (t - 1.0).abs() < 0.002 {
            "fs/2".to_string()
        } else {
            format!("{:.3}fs", t * 0.5)
        };
        xt.push((*f, label));
    }
    draw_axes(p, plot, z, &xt, &yt, true);
    if bins.is_empty() {
        text(p, plot.center(), Align2::CENTER_CENTER, "等待实时频谱…", fs(11.0, z), MUTED);
    } else {
        let nb = bins.len();
        let cols = (plot.width().ceil() as usize).clamp(2, 1600);
        let span = (x1 - x0).max(1e-5);
        let at_db = |t: f32| -> f32 {
            let q = t.clamp(0.0, 1.0) * (nb - 1) as f32;
            let i = q.floor() as usize;
            let f = q - i as f32;
            let a = bins[i.min(nb - 1)];
            let b = bins[(i + 1).min(nb - 1)];
            a + (b - a) * f
        };
        let y_of = |db: f32| -> f32 {
            plot.bottom()
                - ((db.clamp(DB_MIN, DB_MAX) - DB_MIN) / (DB_MAX - DB_MIN)) * plot.height()
        };
        let pc = p.with_clip_rect(plot);
        let mut pts = Vec::with_capacity(cols + 1);
        let mut cols_v = Vec::with_capacity(cols + 1);
        for k in 0..=cols {
            let fx = k as f32 / cols as f32;
            let t = x0 + span * fx;
            let db = at_db(t);
            let x = plot.left() + fx * plot.width();
            pts.push(Pos2::new(x, y_of(db)));
            let nrm = ((db - DB_MIN) / (DB_MAX - DB_MIN)).clamp(0.0, 1.0);
            cols_v.push(alpha(db_color(nrm), 105));
        }
        area_line(
            &pc,
            &pts,
            &cols_v,
            plot.bottom(),
            mix(ACCENT, Color32::WHITE, 0.2),
            (1.4 * z).clamp(1.1, 2.1),
            alpha(ACCENT, 8),
        );
    }
    chart_tag(p, plot, z, "频谱 · 幅度 dBFS / 频率");
}

/// 梅尔频谱：48 个梅尔频带 × 32 行时间历史的强度热力图（magma 色阶 + 右侧 dBFS 色标），
/// 横轴为梅尔频带中心频率，纵轴为相对当前的时间。
fn draw_mel(
    p: &Painter,
    inner: Rect,
    data: &AnalyzerData,
    z: f32,
    x0: f32,
    x1: f32,
    y0: f32,
    y1: f32,
) {
    let plot = plot_rect(inner, 40.0 * z, 46.0 * z, 14.0 * z, 10.0 * z);
    if plot.width() < 16.0 || plot.height() < 16.0 {
        return;
    }
    let rows: Vec<&Vec<f32>> = if !data.mel_rows.is_empty() {
        data.mel_rows.iter().collect()
    } else if !data.mel.is_empty() {
        vec![&data.mel]
    } else {
        Vec::new()
    };
    let nrows = rows.len();
    let ncols = rows.iter().map(|r| r.len()).max().unwrap_or(0).max(1);
    let db_min = -100.0f32;
    let db_max = -10.0f32;
    let sr = data.sample_rate;
    let mut xt = Vec::new();
    for k in 0..4 {
        let f = k as f32 / 3.0;
        let t = x0 + (x1 - x0) * f;
        let label = if sr > 1.0 {
            fmt_freq(mel_band_hz(t, ncols, sr))
        } else {
            format!("{:.0}", t * ncols as f32)
        };
        xt.push((f, label));
    }
    let total_ms = nrows as f32 * data.history_hop_ms;
    let mut yt = Vec::new();
    if data.history_hop_ms > 0.0 && nrows > 0 {
        yt.push((0.0, fmt_ms(0.0)));
        yt.push((0.5, fmt_ms(-total_ms * 0.5)));
        yt.push((1.0, fmt_ms(-total_ms)));
    } else {
        yt.push((0.0, "新".to_string()));
        yt.push((1.0, "旧".to_string()));
    }
    if rows.is_empty() {
        draw_axes(p, plot, z, &xt, &yt, false);
        text(p, plot.center(), Align2::CENTER_CENTER, "等待实时梅尔频谱…", fs(11.0, z), MUTED);
        return;
    }
    draw_heatmap(p, plot, &rows, x0, x1, y0, y1, db_min, db_max);
    draw_axes(p, plot, z, &xt, &yt, false);
    draw_colorbar(p, plot, z, db_min, db_max);
    chart_tag(p, plot, z, "梅尔频谱 · 强度");
}

/// 瀑布图：128 个频点 × 32 行时间历史的强度热力图（magma 色阶 + 右侧 dBFS 色标），
/// 横轴为频率，纵轴为相对当前的时间。
fn draw_waterfall(
    p: &Painter,
    inner: Rect,
    data: &AnalyzerData,
    z: f32,
    x0: f32,
    x1: f32,
    y0: f32,
    y1: f32,
) {
    let plot = plot_rect(inner, 40.0 * z, 46.0 * z, 14.0 * z, 10.0 * z);
    if plot.width() < 16.0 || plot.height() < 16.0 {
        return;
    }
    let rows_n = data.waterfall.len();
    let db_min = -110.0f32;
    let db_max = -10.0f32;
    let sr = data.sample_rate;
    let mut xt = Vec::new();
    for k in 0..4 {
        let f = k as f32 / 3.0;
        let t = x0 + (x1 - x0) * f;
        let label = if sr > 1.0 {
            fmt_freq(t * sr * 0.5)
        } else {
            format!("{:.2}fs", t * 0.5)
        };
        xt.push((f, label));
    }
    let total_ms = rows_n as f32 * data.history_hop_ms;
    let mut yt = Vec::new();
    if data.history_hop_ms > 0.0 && rows_n > 0 {
        yt.push((0.0, fmt_ms(0.0)));
        yt.push((0.5, fmt_ms(-total_ms * 0.5)));
        yt.push((1.0, fmt_ms(-total_ms)));
    } else {
        yt.push((0.0, "新".to_string()));
        yt.push((1.0, "旧".to_string()));
    }
    if rows_n == 0 {
        draw_axes(p, plot, z, &xt, &yt, false);
        text(p, plot.center(), Align2::CENTER_CENTER, "等待实时瀑布…", fs(11.0, z), MUTED);
        return;
    }
    let rows: Vec<&Vec<f32>> = data.waterfall.iter().collect();
    draw_heatmap(p, plot, &rows, x0, x1, y0, y1, db_min, db_max);
    draw_axes(p, plot, z, &xt, &yt, false);
    draw_colorbar(p, plot, z, db_min, db_max);
    chart_tag(p, plot, z, "瀑布图 · 频率 / 时间");
}

/// 星座图：I / Q 平面散点，显示 I、Q 坐标轴刻度与可见幅度范围。
fn draw_constellation(p: &Painter, inner: Rect, data: &AnalyzerData, z: f32, zoom: f32) {
    let plot = plot_rect(inner, 26.0 * z, 8.0 * z, 14.0 * z, 6.0 * z);
    if plot.width() < 20.0 || plot.height() < 20.0 {
        return;
    }
    let amp = 1.6 / zoom.max(1.0);
    let xt = vec![
        (0.0, format!("{:.1}", -amp)),
        (0.5, "0".to_string()),
        (1.0, format!("{:.1}", amp)),
    ];
    let yt = vec![
        (0.0, format!("{:.1}", -amp)),
        (0.5, "0".to_string()),
        (1.0, format!("{:.1}", amp)),
    ];
    draw_axes(p, plot, z, &xt, &yt, true);
    let c = plot.center();
    let rad = (plot.width().min(plot.height()) * 0.5 - 2.0 * z).max(4.0);
    let scale = rad / amp.max(1e-4);
    let dim = Color32::from_rgb(40, 47, 61);
    for m in [0.5f32, 1.0] {
        let r = m * amp * scale;
        if r > 2.0 && r < rad + 1.0 {
            p.circle_stroke(c, r, Stroke::new(1.0_f32, Color32::from_rgb(36, 43, 56)));
        }
    }
    p.line_segment(
        [Pos2::new(plot.left(), c.y), Pos2::new(plot.right(), c.y)],
        Stroke::new(1.0_f32, dim),
    );
    p.line_segment(
        [Pos2::new(c.x, plot.top()), Pos2::new(c.x, plot.bottom())],
        Stroke::new(1.0_f32, dim),
    );
    if data.constellation.is_empty() {
        text(p, c, Align2::CENTER_CENTER, "等待 I/Q 采样…", fs(11.0, z), MUTED);
    } else {
        let pc = p.with_clip_rect(plot);
        let dot = (1.4 * z).clamp(1.0, 2.2);
        // 按局部网格密度分层着色：簇心明亮偏白、稀疏过渡与噪声点偏暗，星座点云更有层次
        let cell = (4.0 * z).max(3.0);
        let cols = (plot.width() / cell).ceil() as usize + 1;
        let rows = (plot.height() / cell).ceil() as usize + 1;
        let mut density = vec![0u16; cols * rows];
        let mut pts: Vec<(Pos2, usize)> = Vec::with_capacity(data.constellation.len());
        for pt in &data.constellation {
            let x = c.x + pt[0] * scale;
            let y = c.y - pt[1] * scale;
            if !plot.contains(Pos2::new(x, y)) {
                continue;
            }
            let gx = ((x - plot.left()) / cell) as usize;
            let gy = ((y - plot.top()) / cell) as usize;
            let idx = gy * cols + gx.min(cols - 1);
            density[idx] = density[idx].saturating_add(1);
            pts.push((Pos2::new(x, y), idx));
        }
        for (pos, idx) in pts {
            let t = (density[idx] as f32 / 12.0).clamp(0.0, 1.0).sqrt();
            let col = Color32::from_rgb(
                (ACCENT.r() as f32 + (236.0 - ACCENT.r() as f32) * t) as u8,
                (ACCENT.g() as f32 + (250.0 - ACCENT.g() as f32) * t) as u8,
                (ACCENT.b() as f32 + (255.0 - ACCENT.b() as f32) * t) as u8,
            );
            pc.circle_filled(pos, dot * (0.85 + 0.55 * t), alpha(col, (115.0 + 130.0 * t) as u8));
        }
    }
    chart_tag(p, plot, z, "星座图 · I / Q");
}

/// 李萨如图形：按时间顺序连接最近 X/Y 采样对，尾迹渐暗、最新轨迹高亮。
/// 立体声输入取左/右声道，复信号取 I/Q，单声道取当前样点与延迟样点。
fn draw_lissajous(p: &Painter, inner: Rect, data: &AnalyzerData, z: f32, zoom: f32) {
    let plot = plot_rect(inner, 26.0 * z, 8.0 * z, 14.0 * z, 6.0 * z);
    if plot.width() < 20.0 || plot.height() < 20.0 {
        return;
    }
    let pts = &data.lissajous;
    // 按信号幅度自适应量程，滚轮 zoom 放大局部轨迹细节
    let peak = pts.iter().fold(0.0f32, |m, q| m.max(q[0].abs()).max(q[1].abs()));
    let amp = (peak.max(0.05) * 1.12 / zoom.max(1.0)).clamp(0.02, 4.0);
    let xt = vec![
        (0.0, format!("{:.2}", -amp).replace('-', "−")),
        (0.5, "0".to_string()),
        (1.0, format!("{amp:.2}")),
    ];
    let yt = vec![
        (0.0, format!("{:.2}", -amp).replace('-', "−")),
        (0.5, "0".to_string()),
        (1.0, format!("{amp:.2}")),
    ];
    draw_axes(p, plot, z, &xt, &yt, true);
    let c = plot.center();
    let rad = (plot.width().min(plot.height()) * 0.5 - 2.0 * z).max(4.0);
    let scale = rad / amp.max(1e-4);
    let dim = Color32::from_rgb(40, 47, 61);
    // 参考圆与中心十字，便于观察相位差与频率比（1:1 椭圆、2:1 8 字等）
    for m in [0.5f32, 1.0] {
        let r = m * amp * scale;
        if r > 2.0 && r <= rad + 1.0 {
            p.circle_stroke(c, r, Stroke::new(1.0_f32, Color32::from_rgb(36, 43, 56)));
        }
    }
    p.line_segment(
        [Pos2::new(plot.left(), c.y), Pos2::new(plot.right(), c.y)],
        Stroke::new(1.0_f32, dim),
    );
    p.line_segment(
        [Pos2::new(c.x, plot.top()), Pos2::new(c.x, plot.bottom())],
        Stroke::new(1.0_f32, dim),
    );
    if pts.len() < 2 {
        text(p, c, Align2::CENTER_CENTER, "等待 X/Y 采样…", fs(11.0, z), MUTED);
    } else {
        let pc = p.with_clip_rect(plot);
        let n = pts.len().min(4096);
        let start = pts.len() - n;
        let bands = 16usize;
        let per = (n / bands).max(1);
        let lw = (1.15 * z).clamp(0.8, 2.0);
        // 分 16 段余辉渐变折线：早期轨迹暗，最新轨迹明亮
        for b in 0..bands {
            let i0 = start + b * per;
            if i0 >= start + n {
                break;
            }
            let i1 = if b + 1 == bands {
                start + n
            } else {
                (i0 + per + 1).min(start + n)
            };
            if i1 - i0 < 2 {
                continue;
            }
            let t = (b + 1) as f32 / bands as f32;
            let a = (28.0 + 205.0 * t * t) as u8;
            let col = Color32::from_rgb(
                (ACCENT.r() as f32 + (240.0 - ACCENT.r() as f32) * t) as u8,
                (ACCENT.g() as f32 + (248.0 - ACCENT.g() as f32) * t) as u8,
                (ACCENT.b() as f32 + (255.0 - ACCENT.b() as f32) * t) as u8,
            );
            let line: Vec<Pos2> = pts[i0..i1]
                .iter()
                .map(|q| Pos2::new(c.x + q[0] * scale, c.y - q[1] * scale))
                .collect();
            pc.add(Shape::line(line, Stroke::new(lw * (0.7 + 0.5 * t), alpha(col, a))));
        }
        let head = pts[start + n - 1];
        let hp = Pos2::new(c.x + head[0] * scale, c.y - head[1] * scale);
        pc.circle_filled(hp, (2.3 * z).clamp(1.6, 3.4), alpha(Color32::from_rgb(245, 252, 255), 235));
    }
    chart_tag(p, plot, z, "李萨如图形 · X / Y");
}

/// 电平：RMS / 峰值条 + 底部 dBFS 坐标轴（-60..0 dB，与条形的映射一致）。
fn draw_levels(p: &Painter, inner: Rect, data: &AnalyzerData, z: f32) {
    let rms = data.levels.first().copied().unwrap_or(-120.0);
    let peak = data.levels.get(1).copied().unwrap_or(-120.0);
    let row = 26.0 * z;
    let mut y = inner.top() + row * 0.65;
    let lsz = fs(11.0, z);
    let val_w = 58.0 * z;
    let bar_x0 = inner.left() + 44.0 * z;
    let bar_x1 = inner.right() - val_w;
    if bar_x1 - bar_x0 < 24.0 {
        return;
    }
    let hbar = 6.0 * z;
    for (label, v) in [("RMS", rms), ("峰值", peak)] {
        text(p, Pos2::new(inner.left(), y), Align2::LEFT_CENTER, label, lsz, TEXT_DIM);
        let bar = Rect::from_min_max(Pos2::new(bar_x0, y - hbar), Pos2::new(bar_x1, y + hbar));
        meter_bar(p, bar, v, None);
        text_mono(
            p,
            Pos2::new(inner.right(), y),
            Align2::RIGHT_CENTER,
            format!("{v:.1} dB"),
            fs(10.5, z),
            TEXT,
        );
        y += row;
    }
    let axis_y = (inner.top() + row * 2.0 + 8.0 * z).min(inner.bottom() - 2.0 * z);
    p.line_segment(
        [Pos2::new(bar_x0, axis_y), Pos2::new(bar_x1, axis_y)],
        Stroke::new(1.0_f32, AXIS_COL),
    );
    let tsz = fs(7.5, z);
    for db in [-60.0f32, -48.0, -36.0, -24.0, -12.0, 0.0] {
        let t = ((db + 60.0) / 60.0).clamp(0.0, 1.0);
        let x = bar_x0 + (bar_x1 - bar_x0) * t;
        p.line_segment(
            [Pos2::new(x, axis_y), Pos2::new(x, axis_y + 3.0)],
            Stroke::new(1.0_f32, AXIS_COL),
        );
        let a = if db <= -60.0 {
            Align2::LEFT_TOP
        } else if db >= 0.0 {
            Align2::RIGHT_TOP
        } else {
            Align2::CENTER_TOP
        };
        text(
            p,
            Pos2::new(x, axis_y + 3.5),
            a,
            format!("{db:.0}"),
            tsz,
            alpha(TEXT_DIM, 215),
        );
    }
    text(
        p,
        Pos2::new(bar_x0 - 4.0, axis_y),
        Align2::RIGHT_CENTER,
        "dBFS",
        tsz,
        alpha(TEXT_DIM, 200),
    );
    if data.frames_seen == 0 {
        text(
            p,
            Pos2::new(inner.left(), axis_y + 7.0 * z),
            Align2::LEFT_TOP,
            "等待实时数据…",
            fs(10.0, z),
            MUTED,
        );
    }
}


/// 目录中的节点卡片按钮：左侧类别色条 + 标题 + 副标题。
pub fn catalog_card(ui: &mut Ui, title: &str, sub: &str, accent: Color32, height: f32) -> Response {
    let w = ui.available_width();
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, height), Sense::click());
    let hovered = resp.hovered();
    let p = ui.painter_at(rect);
    let bg = if hovered { Color32::from_rgb(38, 43, 53) } else { Color32::from_rgb(28, 32, 40) };
    p.rect_filled(rect, Rounding::same(6.0), bg);
    p.rect_stroke(
        rect,
        Rounding::same(6.0),
        Stroke::new(1.0_f32, if hovered { mix(BORDER, accent, 0.45) } else { BORDER }),
    );
    let bar = Rect::from_min_size(rect.min, Vec2::new(3.0, rect.height()));
    p.rect_filled(bar, Rounding::same(2.0), accent);
    let clip = p.with_clip_rect(rect.shrink2(Vec2::new(10.0, 2.0)));
    text(&clip, Pos2::new(rect.left() + 12.0, rect.top() + height * 0.34), Align2::LEFT_CENTER, title, 12.5, TEXT);
    text(&clip, Pos2::new(rect.left() + 12.0, rect.top() + height * 0.72), Align2::LEFT_CENTER, sub, 10.0, MUTED);
    resp
}

/// 无边框扁平按钮（底栏窗口开关 / 工具窗口内切换 / 菜单分类）：
/// 不画描边，仅选中时显示淡强调底色、悬停时显示淡底色。
pub fn chip_button(ui: &mut Ui, label: &str, active: bool, accent: Color32) -> Response {
    let g0 = ui
        .painter()
        .layout_no_wrap(label.to_string(), FontId::proportional(12.0), TEXT);
    let size = g0.size() + Vec2::new(16.0, 8.0);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    let col = if active {
        accent
    } else if resp.hovered() {
        TEXT
    } else {
        TEXT_DIM
    };
    let p = ui.painter_at(rect);
    if active {
        p.rect_filled(rect, Rounding::same(4.0), alpha(accent, 36));
    } else if resp.hovered() {
        p.rect_filled(rect, Rounding::same(4.0), Color32::from_rgb(30, 36, 46));
    }
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_string(), FontId::proportional(12.0), col);
    p.galley(rect.center() - galley.size() / 2.0, galley, col);
    resp
}

/// 顶栏作用域样式：按钮去掉描边与默认底色，悬停 / 展开时只显示淡底色（弹出菜单不受影响）。
pub fn flat_bar_style(ui: &mut Ui) {
    let w = &mut ui.style_mut().visuals.widgets;
    for s in [&mut w.inactive, &mut w.hovered, &mut w.open, &mut w.active] {
        s.bg_stroke = Stroke::NONE;
        s.rounding = Rounding::same(4.0);
    }
    w.inactive.weak_bg_fill = Color32::TRANSPARENT;
    w.inactive.bg_fill = Color32::TRANSPARENT;
    w.hovered.weak_bg_fill = Color32::from_rgb(30, 36, 46);
    w.hovered.bg_fill = Color32::from_rgb(30, 36, 46);
    w.open.weak_bg_fill = Color32::from_rgb(34, 40, 51);
    w.open.bg_fill = Color32::from_rgb(34, 40, 51);
    w.active.weak_bg_fill = Color32::from_rgb(34, 40, 51);
    w.active.bg_fill = Color32::from_rgb(34, 40, 51);
}

/// 顶栏操作按钮（▶ 开始 / ⏸ 暂停 / ↺ 复位）：无描边，仅淡色底 + 悬停提亮。
pub fn flat_action_button(ui: &mut Ui, label: &str, text_color: Color32, bg: Color32) -> Response {
    let g0 = ui
        .painter()
        .layout_no_wrap(label.to_string(), FontId::proportional(12.5), text_color);
    let size = Vec2::new((g0.size().x + 24.0).max(70.0), 26.0);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    let fill = if resp.is_pointer_button_down_on() {
        mix(bg, Color32::WHITE, 0.10)
    } else if resp.hovered() {
        mix(bg, Color32::WHITE, 0.06)
    } else {
        bg
    };
    let p = ui.painter_at(rect);
    p.rect_filled(rect, Rounding::same(4.0), fill);
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_string(), FontId::proportional(12.5), text_color);
    p.galley(rect.center() - galley.size() / 2.0, galley, text_color);
    resp
}

// ---------------------------------------------------------------------------
// 频谱放大窗：更精细的频谱绘制（512 频点、频率/幅度刻度、峰值标记、峰值保持、缩放平移）
// ---------------------------------------------------------------------------

pub fn fmt_freq(f: f32) -> String {
    if f.abs() < 0.05 {
        return "0 Hz".to_string();
    }
    if f >= 1000.0 {
        let k = f / 1000.0;
        if (k - k.round()).abs() < 0.005 {
            format!("{:.0} kHz", k)
        } else if k >= 10.0 {
            format!("{:.1} kHz", k)
        } else {
            format!("{:.2} kHz", k)
        }
    } else if f >= 10.0 {
        format!("{:.0} Hz", f)
    } else {
        format!("{:.1} Hz", f)
    }
}

/// 频谱主峰（频率 Hz，幅度 dBFS）。
pub fn spectrum_peak(data: &AnalyzerData, fs: f32) -> Option<(f32, f32)> {
    let bins = if data.spectrum_fine.len() >= 2 {
        &data.spectrum_fine
    } else {
        &data.spectrum
    };
    if bins.is_empty() {
        return None;
    }
    let mut bi = 0usize;
    let mut bv = f32::NEG_INFINITY;
    for (i, &v) in bins.iter().enumerate() {
        if v > bv {
            bv = v;
            bi = i;
        }
    }
    let freq = peak_freq_at(bins, bi, fs);
    Some((freq, bv))
}

/// 主峰频率：在最大频点与其相邻频点之间做抛物线插值，减小 FFT 频点间隔带来的读数误差。
fn peak_freq_at(bins: &[f32], i: usize, fs: f32) -> f32 {
    let n = bins.len();
    let full = fs * 0.5;
    let delta = if n >= 3 && i > 0 && i + 1 < n {
        let a = bins[i - 1];
        let b = bins[i];
        let c = bins[i + 1];
        let denom = a - 2.0 * b + c;
        if denom.abs() > 1e-9 {
            (0.5 * (a - c) / denom).clamp(-0.5, 0.5)
        } else {
            0.0
        }
    } else {
        0.0
    };
    ((i as f32 + delta) / n.saturating_sub(1).max(1) as f32 * full).clamp(0.0, full)
}

fn nice_step(span: f32) -> f32 {
    if span <= 0.0 || !span.is_finite() {
        return 1.0;
    }
    let raw = span / 6.0;
    let mag = 10f32.powf(raw.log10().floor());
    let n = raw / mag;
    let m = if n < 1.5 {
        1.0
    } else if n < 3.5 {
        2.0
    } else if n < 7.5 {
        5.0
    } else {
        10.0
    };
    m * mag
}

fn tag_text(p: &Painter, pos: Pos2, right_align: bool, s: &str, size: f32, color: Color32) {
    let galley = p.layout_no_wrap(s.to_string(), FontId::proportional(size), color);
    let sz = galley.size() + Vec2::new(8.0, 3.0);
    let x0 = if right_align { pos.x - sz.x } else { pos.x };
    let r = Rect::from_min_size(Pos2::new(x0, pos.y - sz.y * 0.5), sz);
    p.rect_filled(r, Rounding::same(3.0), Color32::from_rgba_unmultiplied(10, 12, 16, 205));
    p.galley(r.min + Vec2::new(4.0, 1.5), galley, color);
}

/// 绘制放大频谱图：512 个精细频点、频率刻度（Hz/kHz）、dBFS 刻度、峰值标记、
/// 峰值保持包络与悬停读数；支持滚轮缩放频率轴（以指针为锚点）、左键拖动平移、双击复位。
pub fn draw_spectrum_zoom(
    ui: &mut Ui,
    data: &AnalyzerData,
    fs: f32,
    state: &mut super::tools::SpectrumZoomState,
    height: f32,
) {
    use super::tools::SpectrumZoomState;
    let w = ui.available_width().max(180.0);
    let h = height.max(120.0);
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, h), Sense::click_and_drag());
    let p = ui.painter_at(rect);
    let rr = Rounding::same(5.0);
    p.rect_filled(rect, rr, Color32::from_rgb(11, 13, 17));
    p.rect_stroke(rect, rr, Stroke::new(1.0_f32, BORDER));
    let plot = Rect::from_min_max(
        Pos2::new(rect.left() + 46.0, rect.top() + 10.0),
        Pos2::new(rect.right() - 12.0, rect.bottom() - 24.0),
    );
    if plot.width() < 40.0 || plot.height() < 30.0 {
        return;
    }

    // ---- 交互：滚轮缩放频率轴（以指针为锚点）、拖动平移、双击复位 ----
    let hovered = resp.hovered();
    let scroll = ui.input(|i| if hovered { i.raw_scroll_delta.y } else { 0.0 });
    if scroll.abs() > 0.01 && hovered {
        let px = ui.input(|i| i.pointer.hover_pos()).unwrap_or(plot.center());
        let t = ((px.x - plot.left()) / plot.width()).clamp(0.0, 1.0);
        let span = 1.0 / state.zoom.max(1.0);
        let start = (state.center - span * 0.5).clamp(0.0, 1.0 - span);
        let anchor = start + t * span;
        let new_zoom = (state.zoom * (scroll * 0.0025).exp()).clamp(1.0, 64.0);
        let new_span = 1.0 / new_zoom;
        let new_start = (anchor - t * new_span).clamp(0.0, 1.0 - new_span);
        state.zoom = new_zoom;
        state.center = new_start + new_span * 0.5;
    }
    if resp.dragged_by(egui::PointerButton::Primary) && state.zoom > 1.001 {
        let span = 1.0 / state.zoom.max(1.0);
        let dx = resp.drag_delta().x;
        let shift = -dx / plot.width() * span;
        let start = ((state.center - span * 0.5) + shift).clamp(0.0, 1.0 - span);
        state.center = start + span * 0.5;
    }
    if resp.double_clicked() {
        state.zoom = 1.0;
        state.center = 0.5;
    }
    if state.zoom <= 1.0001 {
        state.zoom = 1.0;
        state.center = 0.5;
    }

    let bins: &[f32] = SpectrumZoomState::bins(data);
    if bins.is_empty() {
        text(&p, plot.center(), Align2::CENTER_CENTER, "等待实时频谱数据…", 12.0, MUTED);
        return;
    }
    let nb = bins.len();
    let span = 1.0 / state.zoom.max(1.0);
    let start = (state.center - span * 0.5).clamp(0.0, 1.0 - span);
    let f_full = (fs * 0.5).max(1.0);
    let f_lo = start * f_full;
    let f_hi = (start + span) * f_full;
    let log_mode = state.log_freq;

    let freq_at = |t: f32| -> f32 {
        let t = t.clamp(0.0, 1.0);
        if log_mode {
            let a = (f_lo + 1.0).ln();
            let b = (f_hi + 1.0).ln();
            ((a + (b - a) * t).exp() - 1.0).clamp(0.0, f_full)
        } else {
            f_lo + (f_hi - f_lo) * t
        }
    };
    let t_at_freq = |f: f32| -> f32 {
        if log_mode {
            let a = (f_lo + 1.0).ln();
            let b = (f_hi + 1.0).ln();
            if b - a < 1e-6 {
                0.0
            } else {
                (((f + 1.0).ln() - a) / (b - a)).clamp(0.0, 1.0)
            }
        } else if f_hi - f_lo < 1e-6 {
            0.0
        } else {
            ((f - f_lo) / (f_hi - f_lo)).clamp(0.0, 1.0)
        }
    };
    let val_at = |f: f32| -> f32 {
        let pos = (f / f_full).clamp(0.0, 1.0) * (nb - 1) as f32;
        let i = pos.floor() as usize;
        let frac = pos - i as f32;
        let a = bins.get(i).copied().unwrap_or(-180.0);
        let b = bins.get((i + 1).min(nb - 1)).copied().unwrap_or(a);
        a + (b - a) * frac
    };
    const DB_MIN: f32 = -110.0;
    const DB_MAX: f32 = 0.0;
    let y_of = |db: f32| -> f32 {
        plot.bottom() - ((db.clamp(DB_MIN, DB_MAX) - DB_MIN) / (DB_MAX - DB_MIN)) * plot.height()
    };

    // ---- 网格与坐标轴 ----
    for db in [-100.0f32, -80.0, -60.0, -40.0, -20.0, 0.0] {
        let y = y_of(db);
        p.line_segment(
            [Pos2::new(plot.left(), y), Pos2::new(plot.right(), y)],
            Stroke::new(1.0_f32, if db == 0.0 { Color32::from_rgb(44, 50, 61) } else { GRID }),
        );
        let align = Align2::RIGHT_CENTER;
        text(&p, Pos2::new(plot.left() - 5.0, y), align, format!("{db:.0}"), 10.0, MUTED);
    }
    text(&p, Pos2::new(plot.left() - 5.0, plot.top() - 4.0), Align2::RIGHT_BOTTOM, "dBFS", 9.5, MUTED);
    let step = nice_step(f_hi - f_lo);
    if step > 0.0 {
        let mut f = (f_lo / step).ceil() * step;
        let mut guard = 0;
        while f <= f_hi + step * 0.01 && guard < 48 {
            let x = plot.left() + t_at_freq(f) * plot.width();
            p.line_segment(
                [Pos2::new(x, plot.top()), Pos2::new(x, plot.bottom())],
                Stroke::new(1.0_f32, GRID),
            );
            let align = if x < plot.left() + 8.0 {
                Align2::LEFT_TOP
            } else if x > plot.right() - 8.0 {
                Align2::RIGHT_TOP
            } else {
                Align2::CENTER_TOP
            };
            text(&p, Pos2::new(x, plot.bottom() + 4.0), align, fmt_freq(f), 10.0, TEXT_DIM);
            f += step;
            guard += 1;
        }
    }
    if state.zoom > 1.001 {
        text(
            &p,
            Pos2::new(plot.right() - 4.0, plot.top() + 2.0),
            Align2::RIGHT_TOP,
            format!("{:.2}–{:.2} kHz · {:.1}×", f_lo / 1000.0, f_hi / 1000.0, state.zoom),
            10.0,
            MUTED,
        );
    }

    // ---- 频谱曲线（逐列重采样 + 按幅度着色的渐变面积 + 平滑折线）与峰值保持包络 ----
    let cols = (plot.width().ceil() as usize).clamp(2, 1400);
    let hold_on = state.show_hold && state.hold.len() == nb;
    let hold = &state.hold;
    let hold_at = |f: f32| -> f32 {
        let pos = (f / f_full).clamp(0.0, 1.0) * (nb - 1) as f32;
        let i = pos.floor() as usize;
        let frac = pos - i as f32;
        let a = hold.get(i).copied().unwrap_or(-180.0);
        let b = hold.get((i + 1).min(nb - 1)).copied().unwrap_or(a);
        a + (b - a) * frac
    };
    let mut pts: Vec<Pos2> = Vec::with_capacity(cols);
    let mut fill_cols: Vec<Color32> = Vec::with_capacity(cols);
    let mut hpts: Vec<Pos2> = Vec::with_capacity(if hold_on { cols } else { 0 });
    for j in 0..cols {
        let t = j as f32 / (cols - 1) as f32;
        let f = freq_at(t);
        let db = val_at(f);
        let x = plot.left() + t * plot.width();
        let y = y_of(db);
        pts.push(Pos2::new(x, y));
        let nrm = ((db + 100.0) / 100.0).clamp(0.0, 1.0);
        fill_cols.push(alpha(db_color(nrm), 115));
        if hold_on {
            hpts.push(Pos2::new(x, y_of(hold_at(f))));
        }
    }
    area_line(
        &p,
        &pts,
        &fill_cols,
        plot.bottom(),
        mix(ACCENT, Color32::WHITE, 0.22),
        1.6,
        alpha(ACCENT, 8),
    );
    if hold_on {
        p.add(Shape::line(hpts, Stroke::new(1.0_f32, alpha(AMBER, 170))));
    }

    // ---- 峰值标记（局部极大值中取前 6 个） ----
    let mut peaks: Vec<(f32, f32)> = Vec::new();
    if nb >= 5 {
        for i in 2..nb - 2 {
            let v = bins[i];
            if v < -92.0 {
                continue;
            }
            if v >= bins[i - 1] && v >= bins[i - 2] && v >= bins[i + 1] && v >= bins[i + 2] {
                // 抛物线插值后的峰值频率，读数比整频点更精细
                let f = peak_freq_at(bins, i, fs);
                if f >= f_lo && f <= f_hi {
                    peaks.push((f, v));
                }
            }
        }
    }
    peaks.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
    peaks.truncate(6);
    for (k, &(f, db)) in peaks.iter().enumerate() {
        let x = plot.left() + t_at_freq(f) * plot.width();
        let y = y_of(db).clamp(plot.top() + 2.0, plot.bottom() - 2.0);
        p.circle_stroke(Pos2::new(x, y), 3.4, Stroke::new(1.2_f32, AMBER));
        p.circle_filled(Pos2::new(x, y), 1.4, AMBER);
        let right_side = x < plot.right() - 130.0;
        let lx = if right_side { x + 7.0 } else { x - 7.0 };
        let ly = (y - 12.0 - (k % 2) as f32 * 15.0).clamp(plot.top() + 9.0, plot.bottom() - 8.0);
        let label = format!("{} · {:.1} dB", fmt_freq(f), db);
        tag_text(&p, Pos2::new(lx, ly), !right_side, &label, 10.0, Color32::from_rgb(236, 200, 134));
    }

    // ---- 悬停读数：十字线 + 数值 ----
    if let Some(q) = ui.input(|i| i.pointer.hover_pos()).filter(|q| plot.contains(*q)) {
        let t = ((q.x - plot.left()) / plot.width()).clamp(0.0, 1.0);
        let f = freq_at(t);
        let db = val_at(f);
        let x = plot.left() + t * plot.width();
        let y = y_of(db).clamp(plot.top(), plot.bottom());
        p.line_segment(
            [Pos2::new(x, plot.top()), Pos2::new(x, plot.bottom())],
            Stroke::new(1.0_f32, alpha(TEXT_DIM, 80)),
        );
        p.circle_stroke(Pos2::new(x, y), 4.2, Stroke::new(1.5_f32, Color32::WHITE));
        p.circle_filled(Pos2::new(x, y), 1.8, ACCENT);
        let label = format!("{}  {:.1} dB", fmt_freq(f), db);
        tag_text(&p, Pos2::new(plot.left() + 7.0, plot.top() + 12.0), false, &label, 11.0, TEXT);
    }
}
