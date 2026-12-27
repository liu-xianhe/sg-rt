//! 「3D 时域频谱图」窗口内容：时间（纵深）× 频率（横轴）× 幅度（高度）的伪 3D 透视曲面。
//! 采用画家算法（按投影深度从远到近排序）逐格绘制强度色填充 + 网格线，支持视角、俯仰、高度与行数调节。

use super::theme::*;
use super::widgets;
use crate::engine::RecorderData;
use egui::{Align2, Color32, Pos2, Rect, RichText, Rounding, Shape, Stroke, Ui, Vec2};

#[derive(Clone, Debug)]
pub struct Spec3DView {
    pub yaw: f32,
    pub pitch: f32,
    pub height: f32,
    pub rows: usize,
    pub wire: bool,
}

impl Default for Spec3DView {
    fn default() -> Self {
        Self {
            yaw: -24.0,
            pitch: 36.0,
            height: 1.0,
            rows: 48,
            wire: true,
        }
    }
}

struct Projector {
    cx: f32,
    cy: f32,
    sx: f32,
    sy: f32,
    sz: f32,
    cyaw: f32,
    syaw: f32,
    sp: f32,
    cp: f32,
}

impl Projector {
    fn new(rect: Rect, yaw_deg: f32, pitch_deg: f32) -> Self {
        let yaw = yaw_deg.to_radians();
        let pitch = pitch_deg.to_radians();
        let w = rect.width();
        let h = rect.height();
        Self {
            cx: rect.center().x,
            cy: rect.center().y + h * 0.04,
            sx: w * 0.40,
            sy: h * 0.42,
            sz: w * 0.34,
            cyaw: yaw.cos(),
            syaw: yaw.sin(),
            sp: pitch.sin(),
            cp: pitch.cos(),
        }
    }

    /// x∈[-0.5,0.5] 频率，y∈[0,1] 幅度，z∈[-0.5,0.5] 时间（旧 → 新）
    fn at(&self, x: f32, y: f32, z: f32) -> Pos2 {
        let px = (x * self.cyaw + z * self.syaw) * self.sx;
        let pz = -x * self.syaw + z * self.cyaw;
        let py = pz * self.sz * self.sp - (y - 0.5) * self.sy * self.cp;
        Pos2::new(self.cx + px, self.cy + py)
    }

    fn depth(&self, x: f32, z: f32) -> f32 {
        -x * self.syaw + z * self.cyaw
    }
}

/// 右键拖动旋转 3D 视角：水平调整偏航、垂直调整俯仰，并限制在可读范围内
pub fn rotate_by_drag(view: &mut Spec3DView, delta: Vec2) {
    view.yaw = (view.yaw + delta.x * 0.45).clamp(-85.0, 85.0);
    view.pitch = (view.pitch - delta.y * 0.35).clamp(8.0, 85.0);
}

impl super::app::App {
    pub fn spec3d_content(&mut self, ui: &mut Ui, id: &str) {
        let Some(data) = self.tel.recordings.get(id).cloned() else {
            ui.centered_and_justified(|ui| {
                ui.label(RichText::new("等待 3D 时域频谱数据…（点击「▶ 开始」运行）").size(12.0).color(MUTED));
            });
            return;
        };
        let view = self.spec3d_views.entry(id.to_string()).or_default();
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            ui.label(RichText::new(format!("已录 {:.2} s", data.duration_s)).size(11.5).strong().color(TEXT));
            ui.label(RichText::new("视角").size(10.5).color(TEXT_DIM));
            ui.add_sized([72.0, 18.0], egui::Slider::new(&mut view.yaw, -85.0..=85.0).show_value(false));
            ui.label(RichText::new("俯仰").size(10.5).color(TEXT_DIM));
            ui.add_sized([72.0, 18.0], egui::Slider::new(&mut view.pitch, 8.0..=85.0).show_value(false));
            ui.label(RichText::new("高度").size(10.5).color(TEXT_DIM));
            ui.add_sized([64.0, 18.0], egui::Slider::new(&mut view.height, 0.3..=2.0).show_value(false));
            ui.label(RichText::new("行数").size(10.5).color(TEXT_DIM));
            ui.add_sized([64.0, 18.0], egui::Slider::new(&mut view.rows, 12..=96).step_by(4.0).show_value(false));
            if widgets::chip_button(ui, "网格线", view.wire, ACCENT).clicked() {
                view.wire = !view.wire;
            }
        });
        ui.add_space(4.0);
        // 归零垂直项间距，精确填满 available_size，窗口尺寸保持稳定
        ui.spacing_mut().item_spacing.y = 0.0;
        let avail = ui.available_height().max(120.0);
        let w = ui.available_width().max(220.0);
        let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, avail), egui::Sense::drag());
        // 右键拖动旋转 3D 视角（水平偏航 + 垂直俯仰）
        if resp.dragged_by(egui::PointerButton::Secondary) {
            rotate_by_drag(view, resp.drag_delta());
        }
        resp.on_hover_cursor(egui::CursorIcon::Grab);
        let p = ui.painter_at(rect);
        p.rect_filled(rect, Rounding::same(5.0), Color32::from_rgb(11, 13, 17));
        p.rect_stroke(rect, Rounding::same(5.0), Stroke::new(1.0_f32, BORDER));
        let inner = rect.shrink(14.0);
        let proj = Projector::new(inner, view.yaw, view.pitch);
        let pc = p.with_clip_rect(inner);
        draw_3d_base(&pc, &proj, &data);
        draw_3d_surface(&pc, &proj, &data, view);
        widgets::text(
            &p,
            Pos2::new(rect.left() + 10.0, rect.top() + 8.0),
            Align2::LEFT_TOP,
            "3D 时域频谱图 · 频率 / 时间 / 幅度(dBFS) · 右键拖动旋转视角",
            10.5,
            TEXT_DIM,
        );
    }
}

fn draw_3d_base(p: &egui::Painter, proj: &Projector, data: &RecorderData) {
    let grid_col = Color32::from_rgb(42, 49, 63);
    let axis_col = widgets::AXIS_COL;
    // 底面网格：频率方向 + 时间方向
    for i in 0..=4 {
        let t = i as f32 / 4.0;
        let a = proj.at(t - 0.5, 0.0, -0.5);
        let b = proj.at(t - 0.5, 0.0, 0.5);
        p.line_segment([a, b], Stroke::new(1.0_f32, grid_col));
        let c = proj.at(-0.5, 0.0, t - 0.5);
        let d = proj.at(0.5, 0.0, t - 0.5);
        p.line_segment([c, d], Stroke::new(1.0_f32, grid_col));
    }
    // 三条主轴
    p.line_segment([proj.at(-0.5, 0.0, 0.5), proj.at(0.5, 0.0, 0.5)], Stroke::new(1.2_f32, axis_col));
    p.line_segment([proj.at(-0.5, 0.0, -0.5), proj.at(-0.5, 0.0, 0.5)], Stroke::new(1.2_f32, axis_col));
    p.line_segment([proj.at(-0.5, 0.0, -0.5), proj.at(-0.5, 1.0, -0.5)], Stroke::new(1.2_f32, axis_col));

    let fs = data.sample_rate;
    for i in 0..=2 {
        let x = -0.5 + i as f32 / 2.0;
        let pos = proj.at(x, 0.0, 0.5);
        widgets::text(p, Pos2::new(pos.x, pos.y + 5.0), Align2::CENTER_TOP, &widgets::fmt_freq(fs * 0.5 * i as f32 / 2.0), 9.0, TEXT_DIM);
    }
    for (i, lbl) in [(0, "最早"), (2, "中间"), (4, "最新")] {
        let z = -0.5 + i as f32 / 4.0;
        let pos = proj.at(-0.5, 0.0, z);
        widgets::text(p, Pos2::new(pos.x - 5.0, pos.y + 5.0), Align2::RIGHT_TOP, lbl, 9.0, TEXT_DIM);
    }
    for i in 0..=2 {
        let db = data.db_min + (data.db_max - data.db_min) * i as f32 / 2.0;
        let pos = proj.at(-0.5, i as f32 / 2.0, -0.5);
        widgets::text(p, Pos2::new(pos.x - 5.0, pos.y), Align2::RIGHT_CENTER, format!("{db:.0} dB"), 9.0, TEXT_DIM);
    }
}

fn draw_3d_surface(p: &egui::Painter, proj: &Projector, data: &RecorderData, view: &Spec3DView) {
    let n = data.waterfall_len();
    if n < 2 {
        widgets::text(p, proj.at(0.0, 0.5, 0.0), Align2::CENTER_CENTER, "等待时域频谱数据…", 11.0, MUTED);
        return;
    }
    let take = view.rows.min(n);
    let row_step = (n / take).max(1);
    let mut rows: Vec<(f32, &[f32])> = Vec::with_capacity(take);
    for k in 0..take {
        let idx = n - 1 - (take - 1 - k) * row_step;
        if let Some(row) = data.waterfall_row(idx) {
            rows.push((k as f32 / (take - 1).max(1) as f32 - 0.5, row));
        }
    }
    if rows.len() < 2 {
        return;
    }
    let take = rows.len();
    let cols = rows[0].1.len().max(2);
    let col_step = (cols / 64).max(1);
    let nq = (cols + col_step - 1) / col_step;
    let db_span = (data.db_max - data.db_min).max(1e-6);
    let hscale = view.height.clamp(0.3, 2.0);

    let height_at = |db: f32| (((db - data.db_min) / db_span).clamp(0.0, 1.0) * hscale).max(0.002);
    let x_at = |j: usize| j as f32 / nq.max(1) as f32 - 0.5;

    // 收集每个网格四边形并按投影深度排序（远 → 近），保证旋转视角下遮挡正确
    let mut quads: Vec<(f32, Vec<Pos2>, Color32)> = Vec::with_capacity(take.saturating_sub(1) * nq);
    for r in 0..take.saturating_sub(1) {
        let (z0, row0) = rows[r];
        let (z1, row1) = rows[r + 1];
        for j in 0..nq {
            let ci = (j * col_step).min(cols - 1);
            let x0 = x_at(j);
            let x1 = x_at(j + 1);
            let y00 = height_at(row0[ci]);
            let y01 = height_at(row1[ci]);
            let q = vec![
                proj.at(x0, y00, z0),
                proj.at(x1, y00, z0),
                proj.at(x1, y01, z1),
                proj.at(x0, y01, z1),
            ];
            let t = ((row1[ci] - data.db_min) / db_span).clamp(0.0, 1.0);
            let col = widgets::intensity_color(t);
            let depth = proj.depth((x0 + x1) * 0.5, (z0 + z1) * 0.5);
            quads.push((depth, q, col));
        }
    }
    quads.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mesh_stroke = if view.wire {
        Stroke::new(0.6_f32, Color32::from_rgb(90, 104, 128))
    } else {
        Stroke::NONE
    };
    for (_, q, col) in quads {
        p.add(Shape::convex_polygon(q, alpha(col, 215), mesh_stroke));
    }
    // 每行频率脊线，突出时域演化轮廓
    if view.wire {
        for (z, row) in &rows {
            let pts: Vec<Pos2> = (0..=nq)
                .map(|j| {
                    let ci = (j.saturating_sub(1) * col_step).min(cols - 1);
                    proj.at(x_at(j), height_at(row[ci]), *z)
                })
                .collect();
            p.add(Shape::line(pts, Stroke::new(0.9_f32, Color32::from_rgb(150, 175, 205))));
        }
    }
}
