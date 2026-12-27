//! 「3D 时域频谱图」窗口内容：时间（纵深）× 频率（横轴）× 幅度（高度）的伪 3D 透视曲面。
//!
//! - 数据与 2D 瀑布同源：纵深采用固定时间比例（整段纵深恒为 `depth_s` 秒，最新一行在前缘
//!   z=+0.5，逐渐后退滑出后缘），显示网格锚定在绝对录制时间（`depth_s/(行数-1)` 的整数倍）上、
//!   按相邻两行频率谱线性插值采样：已录波形只沿纵深匀速平移，不会被重新拉伸或跳变重采样；
//!   记录不足 `depth_s` 时，后段留空、曲面只占据前缘部分，而非把历史拉伸铺满整个纵深。
//! - 时间轴刻度按窗口内的真实录制秒标注（nice 步长，随新行平滑后退）。
//! - 曲面由网格顶点构成（行 × 频率列），以单个 `Mesh` 按到相机的真实深度从远到近逐四边形填充，
//!   避免 `convex_polygon` 在极扁四边形上的斜接尖刺（旧版画面中跨屏的长斜线即由此产生）。
//! - 右键拖动旋转（偏航 ±180°、俯仰 0–90°），滚轮缩放，双击复位。

use super::theme::*;
use super::widgets;
use crate::engine::RecorderData;
use egui::{Align2, Color32, Mesh, Pos2, Rect, RichText, Rounding, Shape, Stroke, Ui, Vec2};

pub const YAW_LIMIT: f32 = 180.0;
pub const PITCH_MIN: f32 = 0.0;
pub const PITCH_MAX: f32 = 90.0;
pub const ZOOM_MIN: f32 = 0.35;
pub const ZOOM_MAX: f32 = 3.2;
pub const DEFAULT_YAW: f32 = -24.0;
pub const DEFAULT_PITCH: f32 = 36.0;
const DEFAULT_ZOOM: f32 = 1.0;
/// 记录深度（秒）下限 / 上限 / 默认值：纵深恒表示最近这么长时间的录制
pub const DEPTH_MIN_S: f32 = 1.0;
pub const DEPTH_MAX_S: f32 = 300.0;
pub const DEFAULT_DEPTH_S: f32 = 3.0;

#[derive(Clone, Debug)]
pub struct Spec3DView {
    /// 偏航角（度），-180..=180
    pub yaw: f32,
    /// 俯仰角（度），0..=90
    pub pitch: f32,
    /// 滚轮缩放倍率
    pub zoom: f32,
    /// 高度倍率
    pub height: f32,
    /// 记录深度（秒）：只显示最近这么长时间的瀑布历史，不足时显示全部
    pub depth_s: f32,
    /// 显示的历史行数（在深度窗口内等距抽样）
    pub rows: usize,
    /// 网格线开关
    pub wire: bool,
}

impl Default for Spec3DView {
    fn default() -> Self {
        Self {
            yaw: DEFAULT_YAW,
            pitch: DEFAULT_PITCH,
            zoom: DEFAULT_ZOOM,
            height: 1.0,
            depth_s: DEFAULT_DEPTH_S,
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
    fn new(rect: Rect, yaw_deg: f32, pitch_deg: f32, zoom: f32) -> Self {
        let yaw = yaw_deg.to_radians();
        let pitch = pitch_deg.to_radians();
        let w = rect.width();
        let h = rect.height();
        let z = zoom.clamp(ZOOM_MIN, ZOOM_MAX);
        Self {
            cx: rect.center().x,
            cy: rect.center().y + h * 0.05,
            sx: w * 0.40 * z,
            sy: h * 0.42 * z,
            sz: w * 0.34 * z,
            cyaw: yaw.cos(),
            syaw: yaw.sin(),
            sp: pitch.sin(),
            cp: pitch.cos(),
        }
    }

    /// x∈[-0.5,0.5] 频率，y∈[0,hscale] 幅度，z∈[-0.5,0.5] 时间（-0.5 最早 → +0.5 最新）
    fn at(&self, x: f32, y: f32, z: f32) -> Pos2 {
        let px = (x * self.cyaw + z * self.syaw) * self.sx;
        let pz = -x * self.syaw + z * self.cyaw;
        let py = pz * self.sz * self.sp - (y - 0.5) * self.sy * self.cp;
        Pos2::new(self.cx + px, self.cy + py)
    }

    /// 到相机方向的距离分量（越大越靠近观察者），用于画家算法排序。
    /// 俯视时高度越高越靠前，平视时纵深越大越靠前。
    fn depth(&self, x: f32, y: f32, z: f32) -> f32 {
        let pz = -x * self.syaw + z * self.cyaw;
        pz * self.cp + (y - 0.5) * self.sp
    }
}

/// 右键拖动旋转 3D 视角：水平调整偏航（±180°）、垂直调整俯仰（0–90°）
pub fn rotate_by_drag(view: &mut Spec3DView, delta: Vec2) {
    view.yaw = (view.yaw + delta.x * 0.45).clamp(-YAW_LIMIT, YAW_LIMIT);
    view.pitch = (view.pitch - delta.y * 0.35).clamp(PITCH_MIN, PITCH_MAX);
}

/// 滚轮缩放：向上滚放大、向下滚缩小（按比例缩放，带指数平滑手感）
pub fn zoom_by_scroll(view: &mut Spec3DView, scroll_y: f32) {
    if !scroll_y.is_finite() || scroll_y.abs() < 1e-4 {
        return;
    }
    view.zoom = (view.zoom * (scroll_y * 0.0018).exp()).clamp(ZOOM_MIN, ZOOM_MAX);
}

/// 双击复位默认视角与缩放
pub fn reset_view(view: &mut Spec3DView) {
    view.yaw = DEFAULT_YAW;
    view.pitch = DEFAULT_PITCH;
    view.zoom = DEFAULT_ZOOM;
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
        let axis = DepthAxis::new(&data, view.depth_s);
        let win_from = (axis.t_new - axis.depth_s).max(0.0);
        let win_to = axis.t_new;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            ui.label(RichText::new(format!("已录 {:.2} s", data.duration_s)).size(11.5).strong().color(TEXT));
            ui.label(RichText::new("视角").size(10.5).color(TEXT_DIM));
            ui.add_sized([70.0, 18.0], egui::Slider::new(&mut view.yaw, -YAW_LIMIT..=YAW_LIMIT).show_value(false))
                .on_hover_text(format!("偏航 {:.0}°（-180°…180°）", view.yaw));
            ui.label(RichText::new("俯仰").size(10.5).color(TEXT_DIM));
            ui.add_sized([70.0, 18.0], egui::Slider::new(&mut view.pitch, PITCH_MIN..=PITCH_MAX).show_value(false))
                .on_hover_text(format!("俯仰 {:.0}°（0°…90°）", view.pitch));
            ui.label(RichText::new("高度").size(10.5).color(TEXT_DIM));
            ui.add_sized([56.0, 18.0], egui::Slider::new(&mut view.height, 0.3..=2.0).show_value(false));
            ui.label(RichText::new("行数").size(10.5).color(TEXT_DIM));
            ui.add_sized([56.0, 18.0], egui::Slider::new(&mut view.rows, 12..=96).step_by(4.0).show_value(false));
            ui.label(RichText::new(format!("深度 {:.0}s", view.depth_s)).size(10.5).color(TEXT_DIM));
            ui.add_sized(
                [76.0, 18.0],
                egui::Slider::new(&mut view.depth_s, DEPTH_MIN_S..=DEPTH_MAX_S).logarithmic(true).show_value(false),
            )
            .on_hover_text(format!(
                "记录深度：纵深固定为最近 {:.0} s 的时间比例，已录波形只后退不平移变形\n当前窗口 {:.2}–{:.2} s（共 {:.2} s）",
                view.depth_s, win_from, win_to, data.duration_s
            ));
            if widgets::chip_button(ui, "网格线", view.wire, ACCENT).clicked() {
                view.wire = !view.wire;
            }
        });
        ui.add_space(4.0);
        // 归零垂直项间距，精确填满 available_size，窗口尺寸保持稳定
        ui.spacing_mut().item_spacing.y = 0.0;
        let avail = ui.available_height().max(120.0);
        let w = ui.available_width().max(220.0);
        let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, avail), egui::Sense::click_and_drag());
        // 右键拖动旋转 3D 视角（水平偏航 + 垂直俯仰）
        if resp.dragged_by(egui::PointerButton::Secondary) {
            rotate_by_drag(view, resp.drag_delta());
        }
        // 滚轮 / 触控板捏合缩放（仅指针悬停在 3D 视图上时生效）
        if resp.hovered() {
            let (scroll, pinch) = ui.input(|i| (i.smooth_scroll_delta.y, i.zoom_delta()));
            zoom_by_scroll(view, scroll);
            if (pinch - 1.0).abs() > 1e-3 {
                view.zoom = (view.zoom * pinch).clamp(ZOOM_MIN, ZOOM_MAX);
            }
        }
        // 双击复位视角与缩放
        if resp.double_clicked() {
            reset_view(view);
        }
        let resp = resp
            .on_hover_cursor(egui::CursorIcon::Grab)
            .on_hover_text("右键拖动旋转 · 滚轮缩放 · 双击复位视角");

        let p = ui.painter_at(rect);
        p.rect_filled(rect, Rounding::same(5.0), Color32::from_rgb(11, 13, 17));
        p.rect_stroke(rect, Rounding::same(5.0), Stroke::new(1.0_f32, BORDER));

        let inner = rect.shrink(18.0);
        let proj = Projector::new(inner, view.yaw, view.pitch, view.zoom);
        let hscale = view.height.clamp(0.3, 2.0);
        let pc = p.with_clip_rect(inner);
        draw_3d_floor(&pc, &proj, hscale);
        let surface = build_surface(&data, view.rows, hscale, view.depth_s);
        match &surface {
            Some(s) => draw_3d_surface(&pc, &proj, s, view.wire),
            None => {
                widgets::text(
                    &pc,
                    proj.at(0.0, hscale * 0.5, 0.0),
                    Align2::CENTER_CENTER,
                    "等待时域频谱数据…",
                    11.0,
                    MUTED,
                );
            }
        }
        // 坐标标签在曲面之后绘制，避免被曲面遮挡
        let lp = p.with_clip_rect(rect.shrink(3.0));
        draw_3d_labels(&lp, &proj, &data, view.depth_s, hscale);

        widgets::text(
            &p,
            Pos2::new(rect.left() + 10.0, rect.top() + 8.0),
            Align2::LEFT_TOP,
            format!(
                "3D 时域频谱图 · 频率 / 时间(s) / 幅度(dBFS) · 固定深度 {:.0} s（{:.2}–{:.2} s）· 右键拖动旋转 · 滚轮缩放 · 双击复位",
                view.depth_s, win_from, win_to
            ),
            10.5,
            TEXT_DIM,
        );
        widgets::text(
            &p,
            Pos2::new(rect.right() - 10.0, rect.top() + 8.0),
            Align2::RIGHT_TOP,
            format!("缩放 {:.0}%", view.zoom * 100.0),
            9.5,
            TEXT_DIM,
        );
        let _ = resp;
    }
}

/// 3D 视图的固定深度时间轴：纵深恒表示最近 `depth_s` 秒（最新一行在前缘 z=+0.5，旧行匀速后退），
/// 时间比例固定，不随录制增长而缩放拉伸；已录部分只沿纵深整体平移。
#[derive(Clone, Debug)]
pub struct DepthAxis {
    /// 最新一行的录制时间（秒） = (n-1) × hop
    pub t_new: f64,
    /// 相邻瀑布行时间间隔（秒）
    pub hop: f64,
    /// 时间轴深度（秒，固定不缩放）
    pub depth_s: f64,
}

impl DepthAxis {
    pub fn new(data: &RecorderData, depth_s: f32) -> Self {
        let n = data.waterfall_len();
        let hop = if data.wf_hop_s > 0.0 {
            data.wf_hop_s
        } else if data.duration_s > 0.0 && n > 0 {
            data.duration_s / n as f64
        } else {
            0.0
        };
        let t_new = if n > 0 { (n - 1) as f64 * hop } else { 0.0 };
        Self { t_new, hop, depth_s: depth_s.max(0.0) as f64 }
    }

    /// 录制时间（秒）→ 纵深位置 z∈[-0.5, +0.5]（越旧越靠后，最新为 +0.5）
    pub fn z_at(&self, t: f64) -> f32 {
        if self.depth_s <= 0.0 {
            return 0.5;
        }
        (((t - self.t_new) / self.depth_s) + 0.5).clamp(-0.5, 0.5) as f32
    }

    /// 纵深位置 z → 对应的录制时间（秒）
    pub fn time_at(&self, z: f32) -> f64 {
        self.t_new + (z as f64 - 0.5) * self.depth_s
    }

    /// 纵深位置 z → 对应的源行号（浮点，负值表示录制尚未开始）
    pub fn row_at(&self, z: f32) -> f64 {
        if self.hop <= 0.0 {
            return 0.0;
        }
        self.time_at(z) / self.hop
    }

    /// 有数据的最早深度位置：录制不足 depth_s 时 > -0.5（后段留空，不拉伸旧数据）
    pub fn data_z_start(&self) -> f32 {
        if self.depth_s <= 0.0 {
            return 0.5;
        }
        (0.5 - self.t_new.min(self.depth_s) / self.depth_s) as f32
    }
}

/// 固定深度轴的显示采样时刻（绝对录制秒）：锚定为 `depth_s/(rows-1)` 的整数倍，
/// 不随最新时刻漂移；末尾补上精确的最新行时刻 t_new，避免前缘留下不足一格的空隙。
pub fn depth_grid_times(axis: &DepthAxis, rows: usize) -> Vec<f64> {
    if axis.depth_s <= 0.0 || axis.t_new <= 0.0 || axis.hop <= 0.0 {
        return Vec::new();
    }
    let intervals = rows.clamp(2, 96) - 1;
    let dt = axis.depth_s / intervals as f64;
    if dt <= 0.0 {
        return Vec::new();
    }
    let tol = dt * 1e-6;
    let t_start = (axis.t_new - axis.depth_s).max(0.0);
    let j0 = ((t_start - tol) / dt).ceil().max(0.0) as i64;
    let j1 = ((axis.t_new + tol) / dt).floor() as i64;
    let mut times: Vec<f64> = (j0..=j1)
        .map(|j| j as f64 * dt)
        .filter(|&t| t <= axis.t_new + tol)
        .collect();
    if times.last().map(|&t| axis.t_new - t > tol).unwrap_or(true) {
        times.push(axis.t_new);
    }
    times
}

struct Surface {
    /// 频率轴位置（-0.5…0.5）
    x: Vec<f32>,
    /// 每行的时间纵深位置（-0.5…0.5）
    z: Vec<f32>,
    /// 归一化幅度 0…1（决定颜色）
    amp: Vec<Vec<f32>>,
    /// 高度（已乘高度倍率）
    y: Vec<Vec<f32>>,
}

/// 频率列按区间取最大值合并并归一化为 0…1（超过 128 列时保留峰值）
fn pool_amp(row: &[f32], nd: usize, cols: usize, db_min: f32, db_span: f32) -> Vec<f32> {
    let mut out = Vec::with_capacity(nd);
    for j in 0..nd {
        let lo = j * cols / nd;
        let hi = (((j + 1) * cols / nd).max(lo + 1)).min(cols).min(row.len());
        let mut m = f32::NEG_INFINITY;
        if lo < hi {
            for &v in &row[lo..hi] {
                if v.is_finite() && v > m {
                    m = v;
                }
            }
        }
        let db = if m.is_finite() { m } else { db_min };
        out.push(((db - db_min) / db_span).clamp(0.0, 1.0));
    }
    out
}

/// 从瀑布历史构建显示曲面：
/// - 行：采样时刻取固定绝对时间网格（`depth_grid_times`），不随最新时刻漂移；每个格点的
///   频谱值由相邻两行频率谱按时域线性插值得到，已录格点的值在后续帧中保持不变，避免重采样跳变；
/// - 纵深：`z = (t - t_new)/depth_s + 0.5`，最新行在 +0.5 前缘，旧行随录制匀速后退，时间比例恒定；
/// - 列：全部频率列（超过 128 列时按区间取最大值合并，保留峰值）。
fn build_surface(data: &RecorderData, rows: usize, hscale: f32, depth_s: f32) -> Option<Surface> {
    let n = data.waterfall_len();
    if n < 2 {
        return None;
    }
    let axis = DepthAxis::new(data, depth_s);
    if axis.hop <= 0.0 || axis.depth_s <= 0.0 {
        return None;
    }
    let cols = data.waterfall_row(n - 1)?.len();
    if cols < 2 {
        return None;
    }
    let nd = cols.min(128);
    let db_span = (data.db_max - data.db_min).max(1e-6);
    let x: Vec<f32> = (0..nd).map(|j| (j as f32 + 0.5) / nd as f32 - 0.5).collect();
    let times = depth_grid_times(&axis, rows);
    if times.len() < 2 {
        return None;
    }
    let mut z = Vec::with_capacity(times.len());
    let mut amp = Vec::with_capacity(times.len());
    let mut y = Vec::with_capacity(times.len());
    for &t in &times {
        let f = (t / axis.hop).clamp(0.0, (n - 1) as f64);
        let i0 = f.floor() as usize;
        let frac = (f - i0 as f64) as f32;
        let a0 = pool_amp(data.waterfall_row(i0)?, nd, cols, data.db_min, db_span);
        let arow: Vec<f32> = if frac > 1e-4 && i0 + 1 < n {
            let a1 = pool_amp(data.waterfall_row(i0 + 1)?, nd, cols, data.db_min, db_span);
            a0.iter().zip(&a1).map(|(&p, &q)| p + (q - p) * frac).collect()
        } else {
            a0
        };
        let yrow: Vec<f32> = arow.iter().map(|&a| (a * hscale).max(0.003)).collect();
        z.push(axis.z_at(t));
        amp.push(arow);
        y.push(yrow);
    }
    Some(Surface { x, z, amp, y })
}

fn draw_3d_floor(p: &egui::Painter, proj: &Projector, hscale: f32) {
    let grid_col = Color32::from_rgb(42, 49, 63);
    let axis_col = widgets::AXIS_COL;
    // 底面网格：频率方向 + 时间方向
    for i in 0..=4 {
        let t = i as f32 / 4.0 - 0.5;
        p.line_segment([proj.at(t, 0.0, -0.5), proj.at(t, 0.0, 0.5)], Stroke::new(1.0_f32, grid_col));
        p.line_segment([proj.at(-0.5, 0.0, t), proj.at(0.5, 0.0, t)], Stroke::new(1.0_f32, grid_col));
    }
    // 三条主轴：频率（前缘）、时间（左缘）、幅度（右后竖轴）
    p.line_segment([proj.at(-0.5, 0.0, 0.5), proj.at(0.5, 0.0, 0.5)], Stroke::new(1.2_f32, axis_col));
    p.line_segment([proj.at(-0.5, 0.0, -0.5), proj.at(-0.5, 0.0, 0.5)], Stroke::new(1.2_f32, axis_col));
    p.line_segment([proj.at(0.5, 0.0, -0.5), proj.at(0.5, hscale, -0.5)], Stroke::new(1.2_f32, axis_col));
}

fn draw_3d_surface(p: &egui::Painter, proj: &Projector, s: &Surface, wire: bool) {
    let take = s.z.len();
    let nd = s.x.len();
    if take < 2 || nd < 2 {
        return;
    }
    // 预投影全部顶点
    let mut pts: Vec<Vec<Pos2>> = Vec::with_capacity(take);
    for k in 0..take {
        let mut prow = Vec::with_capacity(nd);
        for j in 0..nd {
            prow.push(proj.at(s.x[j], s.y[k][j], s.z[k]));
        }
        pts.push(prow);
    }

    // 按四边形中心到相机的真实深度排序（远 → 近），保证旋转 / 俯视下遮挡正确
    let mut quads: Vec<(f32, u32, u32)> = Vec::with_capacity((take - 1) * (nd - 1));
    for k in 0..take - 1 {
        for j in 0..nd - 1 {
            let xc = (s.x[j] + s.x[j + 1]) * 0.5;
            let zc = (s.z[k] + s.z[k + 1]) * 0.5;
            let yc = (s.y[k][j] + s.y[k][j + 1] + s.y[k + 1][j] + s.y[k + 1][j + 1]) * 0.25;
            quads.push((proj.depth(xc, yc, zc), k as u32, j as u32));
        }
    }
    quads.sort_by(|a, b| a.0.total_cmp(&b.0));

    // 单 Mesh 顺序提交三角形：不使用带斜接抗锯齿边的凸多边形描边，
    // 杜绝极扁投影四边形产生的长斜线伪影
    let mut mesh = Mesh::default();
    mesh.reserve_vertices(quads.len() * 4);
    mesh.reserve_triangles(quads.len() * 2);
    for &(_, k, j) in &quads {
        let k = k as usize;
        let j = j as usize;
        // 每个四边形用四角最大幅度取强度色：窄峰不会被相邻低幅顶点的渐变冲淡
        let amp = s.amp[k][j]
            .max(s.amp[k][j + 1])
            .max(s.amp[k + 1][j + 1])
            .max(s.amp[k + 1][j]);
        let col = alpha(widgets::intensity_color(amp), 246);
        let i0 = mesh.vertices.len() as u32;
        mesh.colored_vertex(pts[k][j], col);
        mesh.colored_vertex(pts[k][j + 1], col);
        mesh.colored_vertex(pts[k + 1][j + 1], col);
        mesh.colored_vertex(pts[k + 1][j], col);
        mesh.add_triangle(i0, i0 + 1, i0 + 2);
        mesh.add_triangle(i0, i0 + 2, i0 + 3);
    }
    p.add(Shape::mesh(mesh));

    if wire {
        // 每行频率脊线（沿频率方向），突出时域演化轮廓
        let row_stroke = Stroke::new(0.65_f32, Color32::from_rgba_unmultiplied(170, 196, 228, 105));
        for k in 0..take {
            p.add(Shape::line(pts[k].clone(), row_stroke));
        }
        // 稀疏的时间方向线（沿纵深），勾勒网格
        let cstep = (nd / 12).max(1);
        let col_stroke = Stroke::new(0.55_f32, Color32::from_rgba_unmultiplied(150, 172, 204, 48));
        for j in (0..nd).step_by(cstep) {
            let line: Vec<Pos2> = (0..take).map(|k| pts[k][j]).collect();
            p.add(Shape::line(line, col_stroke));
        }
    }
}

/// 时间轴 nice 刻度步长：约 `target` 个刻度覆盖 `span` 秒
fn nice_step(span: f64, target: usize) -> f64 {
    let raw = (span / target.max(1) as f64).max(1e-6);
    let mag = 10f64.powf(raw.log10().floor());
    let n = raw / mag;
    let m = if n <= 1.0 {
        1.0
    } else if n <= 2.0 {
        2.0
    } else if n <= 5.0 {
        5.0
    } else {
        10.0
    };
    m * mag
}

/// 格式化时间轴刻度（秒）
fn fmt_time_s(t: f64) -> String {
    let t = t.max(0.0);
    if t < 10.0 {
        format!("{t:.2} s")
    } else if t < 100.0 {
        format!("{t:.1} s")
    } else {
        format!("{t:.0} s")
    }
}

/// 根据轴向外的屏幕方向选择文字对齐方式
fn edge_align(dir: Vec2) -> Align2 {
    if dir.x.abs() > dir.y.abs() * 1.15 {
        if dir.x > 0.0 {
            Align2::LEFT_CENTER
        } else {
            Align2::RIGHT_CENTER
        }
    } else if dir.y >= 0.0 {
        Align2::CENTER_TOP
    } else {
        Align2::CENTER_BOTTOM
    }
}

/// 坐标轴刻度文字：带暗色描边光晕，压在明亮的曲面上时仍清晰可读
fn axis_text(p: &egui::Painter, pos: Pos2, align: Align2, s: &str, size: f32, color: Color32) {
    let shadow = Color32::from_rgba_unmultiplied(6, 8, 12, 210);
    for &(dx, dy) in &[(1.0_f32, 0.0_f32), (-1.0, 0.0), (0.0, 1.0), (0.0, -1.0)] {
        widgets::text(p, Pos2::new(pos.x + dx, pos.y + dy), align, s, size, shadow);
    }
    widgets::text(p, pos, align, s, size, color);
}

fn draw_3d_labels(p: &egui::Painter, proj: &Projector, data: &RecorderData, depth_s: f32, hscale: f32) {
    // 频率刻度：沿前缘（z=+0.5）向外偏移
    let fs = data.sample_rate;
    for i in 0..=2 {
        let x = -0.5 + i as f32 * 0.5;
        let pos = proj.at(x, 0.0, 0.64);
        let dir = pos - proj.at(x, 0.0, 0.5);
        axis_text(
            p,
            pos,
            edge_align(dir),
            &widgets::fmt_freq(fs * 0.5 * i as f32 / 2.0),
            9.0,
            TEXT_DIM,
        );
    }
    // 时间刻度：沿左缘（x=-0.5）按固定深度轴上的真实录制秒标注，刻度随新行平滑后退
    let axis = DepthAxis::new(data, depth_s);
    let t_from = (axis.t_new - axis.depth_s).max(0.0);
    let span = (axis.t_new - t_from).max(0.0);
    if span > 1e-9 {
        let step = nice_step(span, 4);
        let mut t = (t_from / step - 1e-9).ceil().max(0.0) * step;
        let mut guard = 0;
        while t <= axis.t_new + step * 1e-6 && guard < 24 {
            let z = axis.z_at(t);
            if (-0.5..=0.5).contains(&z) {
                let pos = proj.at(-0.66, 0.0, z);
                let dir = pos - proj.at(-0.5, 0.0, z);
                axis_text(p, pos, edge_align(dir), &fmt_time_s(t), 9.0, TEXT_DIM);
            }
            t += step;
            guard += 1;
        }
    }
    // 幅度刻度：右后竖轴（x=+0.5, z=-0.5）
    for i in 0..=2 {
        let frac = i as f32 / 2.0;
        let y = frac * hscale;
        let db = data.db_min + (data.db_max - data.db_min) * frac;
        let pos = proj.at(0.64, y, -0.5);
        let dir = pos - proj.at(0.5, y, -0.5);
        axis_text(p, pos, edge_align(dir), &format!("{db:.0} dB"), 9.0, TEXT_DIM);
    }
}
