//! 「五度图」输出节点的视图：五度圈（顺时针每格 +7 半音 = 纯五度）。
//! 十二音级按 C → G → D → A → E → B → F♯ → C♯ → G♯ → D♯ → A♯ → F 排列，
//! 扇区亮度为历史出现强度，中心显示最接近参考音的音程、音分偏差与置信度。

use super::theme::*;
use super::widgets;
use crate::engine::FifthData;
use crate::nodes::interval::{interval_name, note_label, FIFTH_LABELS, FIFTH_ORDER};
use egui::{Align2, Color32, Pos2, Rect, RichText, Rounding, Sense, Shape, Stroke, Ui, Vec2};

/// 五度圈扇形角跨度（留出细缝）
const SECTOR_HALF: f32 = std::f32::consts::PI / 12.0 - 0.035;

fn sector_point(c: Pos2, r: f32, angle: f32) -> Pos2 {
    Pos2::new(c.x + r * angle.cos(), c.y + r * angle.sin())
}

/// 以圆心为顶点的凸扇形（内圈稍后由中心圆盘覆盖，保证三角形扇形填充无凹多边形瑕疵）
fn wedge(c: Pos2, r1: f32, angle: f32, half: f32) -> Vec<Pos2> {
    const STEPS: usize = 6;
    let mut pts = Vec::with_capacity(STEPS + 2);
    pts.push(c);
    for i in 0..=STEPS {
        let a = angle - half + 2.0 * half * i as f32 / STEPS as f32;
        pts.push(sector_point(c, r1, a));
    }
    pts
}

/// 相对参考音的半音距离（折算到 -6..+6 的最近音程）
fn rel_semitone(pc: usize, root_pc: usize) -> i32 {
    let d = ((pc as i32 - root_pc as i32).rem_euclid(12) + 12) % 12;
    if d > 6 { d - 12 } else { d }
}

/// 在给定矩形中绘制五度圈；`compact = true` 用于节点卡片内嵌图表。
pub fn draw_fifth_circle(ui: &mut Ui, data: &FifthData, show_names: bool, compact: bool) {
    let mut avail = ui.available_size();
    // 独立窗口底部还有一行操作提示，预留高度避免提示被裁掉
    if !compact {
        avail.y = (avail.y - 22.0).max(120.0);
    }
    let (rect, _) = ui.allocate_exact_size(avail, Sense::hover());
    let p = ui.painter_at(rect);
    p.rect_filled(rect, Rounding::same(5.0), Color32::from_rgb(11, 13, 17));
    p.rect_stroke(rect, Rounding::same(5.0), Stroke::new(1.0_f32, BORDER));
    let inner = rect.shrink(if compact { 5.0 } else { 10.0 });
    if inner.width() < 40.0 || inner.height() < 40.0 {
        return;
    }

    let wide = inner.width() > inner.height() * 1.35;
    let side_w = if wide { (inner.width() - inner.height()).min(195.0) } else { 0.0 };
    let circle_r = Rect::from_min_size(inner.min, Vec2::new(inner.width() - side_w, inner.height()));
    let c = circle_r.center();
    let r = (circle_r.width().min(circle_r.height()) * 0.5 - (if compact { 6.0 } else { 14.0 })).max(18.0);
    let r_in = r * 0.47;
    let r_out = r * 0.94;
    let root_pc = (data.root_midi as usize) % 12;
    let cur = data.current;
    let is_cur = cur.active;
    let cur_pc = cur.pitch_class();

    // 外圈基准环
    p.circle_stroke(c, r_out + 3.0, Stroke::new(1.0_f32, BORDER));

    for (k, &pc) in FIFTH_ORDER.iter().enumerate() {
        let angle = -std::f32::consts::FRAC_PI_2 + k as f32 * (std::f32::consts::TAU / 12.0);
        let w = data.weights[pc].clamp(0.0, 1.0);
        let active = is_cur && pc == cur_pc;
        let is_root = pc == root_pc;
        let mut fill = mix(PANEL_HI, ACCENT, (w * 0.72).clamp(0.0, 0.85));
        if active {
            fill = mix(fill, AMBER, 0.58);
        } else if is_root {
            fill = mix(fill, BLUE, 0.25);
        }
        let stroke = if active {
            Stroke::new(2.0_f32, AMBER)
        } else if is_root {
            Stroke::new(1.4_f32, BLUE)
        } else {
            Stroke::new(0.8_f32, BORDER)
        };
        let pts = wedge(c, r_out, angle, SECTOR_HALF);
        p.add(Shape::convex_polygon(pts, fill, stroke));

        let lp = sector_point(c, (r_in + r_out) * 0.52, angle);
        let label_col = if active { Color32::from_rgb(30, 22, 10) } else if w > 0.35 { TEXT } else { TEXT_DIM };
        let name_size = if compact { 9.5 } else { 12.0 };
        if show_names {
            widgets::text(&p, lp, Align2::CENTER_CENTER, FIFTH_LABELS[k], name_size, label_col);
        }
        let sub = format!("{:+}", rel_semitone(pc, root_pc));
        let sub_pos = sector_point(c, r_out - (if compact { 8.0 } else { 13.0 }), angle);
        widgets::text(
            &p,
            sub_pos,
            Align2::CENTER_CENTER,
            sub,
            if compact { 7.5 } else { 9.0 },
            if active { Color32::from_rgb(40, 28, 12) } else { MUTED },
        );
    }

    // 变化连线：从一个音程到下一个音程（直线弦 / 向心弧线），最新一条高亮并带箭头
    if data.link_mode > 0 && !data.links.is_empty() {
        let pc_angle = |pc: usize| -> f32 {
            let k = FIFTH_ORDER.iter().position(|&p| p == pc).unwrap_or(0);
            -std::f32::consts::FRAC_PI_2 + k as f32 * (std::f32::consts::TAU / 12.0)
        };
        let r_mid = (r_in + r_out) * 0.5;
        let n = data.links.len();
        let pc_clip = p.with_clip_rect(circle_r);
        for (i, l) in data.links.iter().enumerate() {
            let recency = (i + 1) as f32 / n as f32;
            let a0 = pc_angle(l.from_pc);
            let a1 = pc_angle(l.to_pc);
            let mut d = a1 - a0;
            while d > std::f32::consts::PI {
                d -= std::f32::consts::TAU;
            }
            while d < -std::f32::consts::PI {
                d += std::f32::consts::TAU;
            }
            let p0 = sector_point(c, r_mid, a0);
            let p1 = sector_point(c, r_mid, a1);
            let pts: Vec<Pos2> = if data.link_mode == 1 {
                (0..=10)
                    .map(|s| {
                        let t = s as f32 / 10.0;
                        Pos2::new(p0.x + (p1.x - p0.x) * t, p0.y + (p1.y - p0.y) * t)
                    })
                    .collect()
            } else {
                let bulge = (r_mid - r_in * 0.45) * 0.75;
                (0..=14)
                    .map(|s| {
                        let t = s as f32 / 14.0;
                        sector_point(c, r_mid - bulge * (std::f32::consts::PI * t).sin(), a0 + d * t)
                    })
                    .collect()
            };
            let a = ((0.22 + 0.78 * recency) * l.strength).clamp(0.06, 1.0);
            let col = alpha(if i + 1 == n { AMBER } else { mix(ACCENT, AMBER, recency) }, (a * 255.0) as u8);
            let width = if i + 1 == n { 2.4 } else { 0.9 + recency * 1.2 };
            pc_clip.add(Shape::line(pts.clone(), Stroke::new(width, col)));
            if i + 1 == n {
                pc_clip.circle_filled(p1, 3.0, AMBER);
                let prev = pts[pts.len() - 2];
                let dir = (p1 - prev).normalized();
                let nrm = Vec2::new(-dir.y, dir.x);
                let tip = vec![p1, p1 - dir * 8.5 + nrm * 3.4, p1 - dir * 8.5 - nrm * 3.4];
                pc_clip.add(Shape::convex_polygon(tip, AMBER, Stroke::NONE));
            }
        }
    }

    // 当前音高指向线
    if is_cur {
        let k = FIFTH_ORDER.iter().position(|&pc| pc == cur_pc).unwrap_or(0);
        let angle = -std::f32::consts::FRAC_PI_2 + k as f32 * (std::f32::consts::TAU / 12.0);
        p.line_segment(
            [sector_point(c, r_in * 0.82, angle), sector_point(c, r_in + 4.0, angle)],
            Stroke::new(2.2_f32, AMBER),
        );
    }

    // 中心读数盘
    p.circle_filled(c, r_in * 0.94, Color32::from_rgb(16, 20, 27));
    p.circle_stroke(c, r_in * 0.94, Stroke::new(1.0_f32, BORDER));
    let title = if is_cur { note_label(cur.midi) } else { "—".into() };
    widgets::text(
        &p,
        Pos2::new(c.x, c.y - r_in * (if compact { 0.34 } else { 0.40 })),
        Align2::CENTER_CENTER,
        title,
        if compact { 14.0 } else { (r_in * 0.42).clamp(13.0, 22.0) },
        if is_cur { AMBER } else { MUTED },
    );
    if is_cur {
        let iname = interval_name(cur.semitone);
        let desc = format!("{:+}{} · {}", cur.semitone, if iname.starts_with('低') || iname.contains("个八度") { "" } else { " 半音" }, iname);
        widgets::text(
            &p,
            Pos2::new(c.x, c.y + r_in * 0.10),
            Align2::CENTER_CENTER,
            desc,
            if compact { 8.5 } else { 10.5 },
            TEXT,
        );
        widgets::text(
            &p,
            Pos2::new(c.x, c.y + r_in * 0.52),
            Align2::CENTER_CENTER,
            format!("{:+.0}¢ · {:.0}%", cur.cents, (cur.confidence * 100.0).clamp(0.0, 100.0)),
            if compact { 8.0 } else { 10.0 },
            TEXT_DIM,
        );
    } else {
        widgets::text(
            &p,
            Pos2::new(c.x, c.y + r_in * 0.28),
            Align2::CENTER_CENTER,
            "等待音程数据",
            if compact { 8.5 } else { 10.5 },
            MUTED,
        );
    }

    // 宽视图右侧详情面板：音分偏差、置信度与最近音高轨迹
    if wide && side_w > 80.0 {
        let sx = circle_r.right() + 10.0;
        let panel = Rect::from_min_max(
            Pos2::new(sx, inner.top()),
            Pos2::new(inner.right(), inner.bottom()),
        );
        p.rect_filled(panel, Rounding::same(4.0), Color32::from_rgb(15, 18, 24));
        p.rect_stroke(panel, Rounding::same(4.0), Stroke::new(1.0_f32, BORDER));
        let px = panel.left() + 10.0;
        let pw = panel.width() - 20.0;
        let mut y = panel.top() + 10.0;
        widgets::text(&p, Pos2::new(px, y), Align2::LEFT_TOP, "音程读数", 12.0, ACCENT);
        y += 22.0;
        widgets::text(
            &p,
            Pos2::new(px, y),
            Align2::LEFT_TOP,
            format!("参考音 {} ({:.1} Hz)", note_label(data.root_midi), crate::nodes::interval::midi_to_freq(data.root_midi as f64)),
            9.5,
            TEXT_DIM,
        );
        y += 18.0;
        if is_cur {
            widgets::text(
                &p,
                Pos2::new(px, y),
                Align2::LEFT_TOP,
                format!("检测 {} · {:.1} Hz", note_label(cur.midi), cur.freq),
                10.5,
                TEXT,
            );
            y += 17.0;
            widgets::text(
                &p,
                Pos2::new(px, y),
                Align2::LEFT_TOP,
                format!("{}（{:+}{}半音）", interval_name(cur.semitone), cur.semitone, if cur.semitone >= 0 { "↑" } else { "↓" }),
                10.0,
                AMBER,
            );
            y += 20.0;
            // 音分偏差条（-50..+50）
            widgets::text(&p, Pos2::new(px, y), Align2::LEFT_TOP, "音分偏差", 9.5, TEXT_DIM);
            y += 14.0;
            let bar = Rect::from_min_size(Pos2::new(px, y), Vec2::new(pw, 8.0));
            p.rect_filled(bar, Rounding::same(2.0), PANEL_HI2);
            let mid = bar.center().x;
            p.line_segment([Pos2::new(mid, bar.top() - 2.0), Pos2::new(mid, bar.bottom() + 2.0)], Stroke::new(1.0_f32, TEXT_DIM));
            let x = mid + (cur.cents / 50.0).clamp(-1.0, 1.0) * (pw * 0.5);
            p.circle_filled(Pos2::new(x, bar.center().y), 3.5, AMBER);
            y += 16.0;
            // 置信度条
            widgets::text(&p, Pos2::new(px, y), Align2::LEFT_TOP, format!("置信度 {:.0}%", (cur.confidence * 100.0).clamp(0.0, 100.0)), 9.5, TEXT_DIM);
            y += 14.0;
            let bar = Rect::from_min_size(Pos2::new(px, y), Vec2::new(pw, 6.0));
            p.rect_filled(bar, Rounding::same(2.0), PANEL_HI2);
            p.rect_filled(Rect::from_min_size(bar.min, Vec2::new(pw * cur.confidence.clamp(0.0, 1.0), bar.height())), Rounding::same(2.0), ACCENT);
            y += 18.0;
        }
        let mode_label = match data.link_mode {
            0 => "关闭",
            1 => "直线",
            _ => "弧线",
        };
        widgets::text(
            &p,
            Pos2::new(px, y),
            Align2::LEFT_TOP,
            format!("变化连线 {} / {} · {} · {}", data.links.len(), data.link_keep, mode_label, if data.persist { "暂留" } else { "不暂留" }),
            9.0,
            TEXT_DIM,
        );
        y += 15.0;
        if let Some(last) = data.links.last() {
            widgets::text(
                &p,
                Pos2::new(px, y),
                Align2::LEFT_TOP,
                format!(
                    "{} → {}（{:+}{}半音）",
                    note_label(last.from_midi),
                    note_label(last.to_midi),
                    last.semitone,
                    if last.semitone >= 0 { "↑" } else { "↓" }
                ),
                9.5,
                AMBER,
            );
            y += 16.0;
        }
        widgets::text(&p, Pos2::new(px, y), Align2::LEFT_TOP, "最近音高轨迹", 9.5, TEXT_DIM);
        y += 15.0;
        let tail: Vec<_> = data.trail.iter().rev().take(18).collect();
        let mut tx = px;
        for iv in tail {
            let s = if iv.active { note_label(iv.midi) } else { "·".into() };
            let w = 28.0_f32.min(pw / 5.0).max(18.0);
            if tx + w > panel.right() - 8.0 {
                break;
            }
            let chip = Rect::from_min_size(Pos2::new(tx, y), Vec2::new(w - 2.0, 17.0));
            p.rect_filled(chip, Rounding::same(2.0), if iv.active { ACCENT_SOFT } else { PANEL_HI });
            widgets::text(&p, chip.center(), Align2::CENTER_CENTER, s, 9.0, if iv.active { TEXT } else { MUTED });
            tx += w;
        }
    }
}

impl super::app::App {
    pub fn fifth_content(&mut self, ui: &mut Ui, id: &str) {
        let Some(data) = self.tel.fifths.get(id).cloned() else {
            ui.centered_and_justified(|ui| {
                ui.label(RichText::new("等待音程数据…（把「音程编辑器」的「音程」输出或「最接近音程」的输出接进来，并点击「▶ 开始」）").size(12.0).color(MUTED));
            });
            return;
        };
        let show_names = self
            .node_by_id(id)
            .and_then(|n| n.params.get("show_names"))
            .and_then(|v| v.as_bool())
            .unwrap_or(true);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            ui.label(RichText::new(format!("参考音 {}", note_label(data.root_midi))).size(11.5).strong().color(TEXT));
            if data.current.active {
                ui.label(
                    RichText::new(format!(
                        "当前 {} · {} · {:+.0}¢",
                        note_label(data.current.midi),
                        interval_name(data.current.semitone),
                        data.current.cents
                    ))
                    .size(11.5)
                    .color(AMBER),
                );
            } else {
                ui.label(RichText::new("当前休止 / 未检测到音高").size(11.5).color(MUTED));
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.label(RichText::new(format!("有效帧 {}", data.frames_seen)).size(10.5).color(TEXT_DIM));
            });
        });
        ui.add_space(4.0);
        ui.spacing_mut().item_spacing.y = 0.0;
        draw_fifth_circle(ui, &data, show_names, false);
        ui.label(RichText::new("五度圈：顺时针每格 +7 半音（纯五度） · 外圈数字为相对参考音的半音数 · 扇区亮度为历史强度 · 连线为相邻音程变化").size(10.5).color(MUTED));
    }
}
