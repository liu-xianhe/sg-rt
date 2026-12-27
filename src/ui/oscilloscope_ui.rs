//! 「示波器」输出节点的视图：网格 + 时间/幅度坐标轴，按暂留深度叠加多层波形，
//! 最新一次采集以琥珀色亮线显示，历史采集逐次变淡。

use super::theme::*;
use super::widgets;
use crate::engine::ScopeData;
use crate::nodes::oscilloscope::SCOPE_POINTS;
use egui::{Align2, Color32, Pos2, RichText, Rounding, Sense, Shape, Stroke, Ui, Vec2};

/// 示波器窗口的视图缩放状态（纵轴放大倍数）。
#[derive(Clone, Debug)]
pub struct ScopeView {
    pub v_scale: f32,
}

impl Default for ScopeView {
    fn default() -> Self {
        Self { v_scale: 1.0 }
    }
}

fn fmt_ms(ms: f32) -> String {
    if ms.abs() >= 100.0 {
        format!("{:+.0}", ms)
    } else if ms.abs() >= 10.0 {
        format!("{:+.1}", ms)
    } else {
        format!("{:+.2}", ms)
    }
}

/// 在给定矩形绘制示波器画面；`compact = true` 用于节点卡片内嵌预览。
pub fn draw_scope(
    ui: &mut Ui,
    data: &ScopeData,
    v_scale: f32,
    compact: bool,
) -> egui::Response {
    let w = ui.available_width().max(120.0);
    let h = ui.available_height().max(if compact { 60.0 } else { 120.0 });
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, h), Sense::hover());
    let p = ui.painter_at(rect);
    p.rect_filled(rect, Rounding::same(5.0), Color32::from_rgb(10, 13, 17));
    p.rect_stroke(rect, Rounding::same(5.0), Stroke::new(1.0_f32, BORDER));

    let inner = rect.shrink(if compact { 5.0 } else { 9.0 });
    let left_axis = if compact { 34.0 } else { 50.0 };
    let plot = widgets::plot_rect(
        inner,
        left_axis,
        if compact { 4.0 } else { 10.0 },
        if compact { 13.0 } else { 22.0 },
        if compact { 4.0 } else { 8.0 },
    );
    if plot.width() < 30.0 || plot.height() < 24.0 {
        return resp;
    }

    let range = (data.v_range / v_scale.clamp(0.2, 20.0)).max(0.01);
    let trig_frac = data.traces.last().map(|t| t.trig_frac).unwrap_or(1.0);
    let t0 = -trig_frac * data.time_ms;
    let t1 = (1.0 - trig_frac) * data.time_ms;
    let xticks: Vec<(f32, String)> = (0..=4)
        .map(|i| {
            let f = i as f32 / 4.0;
            (f, format!("{} ms", fmt_ms(t0 + (t1 - t0) * f)))
        })
        .collect();
    let yticks_n = if compact { 4 } else { 6 };
    let yticks: Vec<(f32, String)> = (0..=yticks_n)
        .map(|i| {
            let f = i as f32 / yticks_n as f32;
            (f, format!("{:+.2}", -range + 2.0 * range * f))
        })
        .collect();
    widgets::draw_axes(&p, plot, 1.0, &xticks, &yticks, true);

    // 更细的示波器方格（横 10 格、纵 6/12 格）
    let pc = p.with_clip_rect(plot);
    for i in 1..10 {
        let x = plot.left() + plot.width() * i as f32 / 10.0;
        pc.line_segment(
            [Pos2::new(x, plot.top()), Pos2::new(x, plot.bottom())],
            Stroke::new(0.6_f32, alpha(GRID, 130)),
        );
    }
    for i in 1..(yticks_n * 2) {
        let y = plot.bottom() - plot.height() * i as f32 / (yticks_n * 2) as f32;
        pc.line_segment(
            [Pos2::new(plot.left(), y), Pos2::new(plot.right(), y)],
            Stroke::new(0.6_f32, alpha(GRID, 130)),
        );
    }
    // 零电平中心横线
    let y0 = plot.center().y;
    pc.line_segment(
        [Pos2::new(plot.left(), y0), Pos2::new(plot.right(), y0)],
        Stroke::new(0.9_f32, alpha(widgets::AXIS_COL, 190)),
    );
    // 触发点竖线
    let xt = plot.left() + plot.width() * trig_frac.clamp(0.0, 1.0);
    let dash = 5.0_f32;
    let mut y = plot.top();
    while y < plot.bottom() {
        let y1 = (y + dash).min(plot.bottom());
        pc.line_segment([Pos2::new(xt, y), Pos2::new(xt, y1)], Stroke::new(1.0_f32, alpha(AMBER, 110)));
        y += dash * 2.0;
    }

    // 旧 → 新绘制每次采集；旧迹线按 alpha 逐代变淡，最新一条高亮
    let n = data.traces.len();
    for (i, trace) in data.traces.iter().enumerate() {
        let newest = i + 1 == n;
        let a = trace.alpha.clamp(0.0, 1.0);
        let col = if newest {
            AMBER
        } else {
            alpha(ACCENT, (8.0 + a * 222.0).round() as u8)
        };
        let lw = if newest { 1.9 } else { 0.75 + a * 0.85 };
        let step = if compact { 2 } else { 1 };
        let mut pts = Vec::with_capacity(SCOPE_POINTS / step + 1);
        for (j, &v) in trace.y.iter().enumerate().step_by(step) {
            let x = plot.left() + j as f32 / (SCOPE_POINTS - 1) as f32 * plot.width();
            let y = plot.bottom()
                - (((v / range).clamp(-1.1, 1.1) + 1.0) * 0.5 * plot.height());
            pts.push(Pos2::new(x, y));
        }
        pc.add(Shape::line(pts, Stroke::new(lw, col)));
    }

    if !compact {
        let tag = if data.persist {
            format!("暂留 {}/{} · 淡出 {:.2} · 采集 {}", n, data.depth, data.fade, data.captures)
        } else {
            format!("暂留关闭 · 单次采集 {}", data.captures)
        };
        widgets::text(
            &p,
            Pos2::new(plot.right() - 6.0, plot.top() + 6.0),
            Align2::RIGHT_TOP,
            tag,
            9.5,
            if n > 0 { TEXT } else { MUTED },
        );
        widgets::text(
            &p,
            Pos2::new(plot.left() + 4.0, plot.top() + 6.0),
            Align2::LEFT_TOP,
            "↑ 琥珀色 = 最新采集 · 青色 = 历史暂留（越旧越淡）",
            9.0,
            TEXT_DIM,
        );
    }
    if data.traces.is_empty() {
        widgets::text(
            &p,
            plot.center(),
            Align2::CENTER_CENTER,
            if compact { "等待波形…" } else { "等待采样流…（点击「▶ 开始」按触发条件采集波形）" },
            if compact { 9.5 } else { 11.0 },
            MUTED,
        );
    }
    resp
}

impl super::app::App {
    pub fn scope_content(&mut self, ui: &mut Ui, id: &str) {
        let Some(data) = self.tel.scopes.get(id).cloned() else {
            ui.centered_and_justified(|ui| {
                ui.label(RichText::new("等待示波器数据…（接入采样流并点击「▶ 开始」）").size(12.0).color(MUTED));
            });
            return;
        };
        let view = self.scope_views.entry(id.to_string()).or_default();
        let mut zoom_in = false;
        let mut zoom_out = false;
        let mut reset = false;
        let mut clear = false;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 5.0;
            ui.label(
                RichText::new(format!(
                    "采集 {} · 暂留 {}/{} · {}",
                    data.captures,
                    data.traces.len(),
                    data.depth,
                    if data.persist { "叠加渐淡" } else { "仅最新" }
                ))
                .size(11.5)
                .strong()
                .color(TEXT),
            );
            if widgets::chip_button(ui, "＋ 放大", false, ACCENT).clicked() {
                zoom_in = true;
            }
            if widgets::chip_button(ui, "－ 缩小", false, ACCENT).clicked() {
                zoom_out = true;
            }
            if widgets::chip_button(ui, "复位视图", false, TEXT_DIM).clicked() {
                reset = true;
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if widgets::chip_button(ui, "清空暂留", false, MUTED).clicked() {
                    clear = true;
                }
            });
        });
        if zoom_in {
            view.v_scale = (view.v_scale * 1.4).min(20.0);
        }
        if zoom_out {
            view.v_scale = (view.v_scale / 1.4).max(0.2);
        }
        if reset {
            view.v_scale = 1.0;
        }
        ui.add_space(3.0);
        let v_scale = view.v_scale;
        ui.spacing_mut().item_spacing.y = 0.0;
        let avail = ui.available_height().max(120.0);
        let resp = ui
            .scope(|ui| {
                ui.set_height(avail - 20.0);
                draw_scope(ui, &data, v_scale, false)
            })
            .response;
        if resp.hovered() {
            let scroll = ui.input(|i| i.raw_scroll_delta);
            if scroll.y.abs() > 0.01 {
                let factor = if scroll.y < 0.0 { 1.15 } else { 1.0 / 1.15 };
                let v = self.scope_views.entry(id.to_string()).or_default();
                v.v_scale = (v.v_scale * factor).clamp(0.2, 20.0);
            }
        }
        ui.label(
            RichText::new(
                "每次采集按触发条件捕获一段波形；开启暂留后新波形与历史叠加，旧波形逐次变淡（暂留深度与淡出系数在节点参数中调节）",
            )
            .size(10.5)
            .color(MUTED),
        );
        if clear {
            self.reset_engine();
        }
    }
}
