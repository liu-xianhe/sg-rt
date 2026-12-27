//! 视觉主题：克制的扁平深色风格（少阴影、少配色、统一圆角与描边）+ 中文字体回退。
//! 目标：耐看、清晰、每帧绘制开销低。

use egui::{Color32, FontFamily, FontId, Stroke, TextStyle};

pub const BG: Color32 = Color32::from_rgb(15, 17, 22);
pub const CANVAS: Color32 = Color32::from_rgb(12, 14, 18);
pub const PANEL: Color32 = Color32::from_rgb(21, 24, 31);
pub const PANEL_HI: Color32 = Color32::from_rgb(28, 32, 40);
pub const PANEL_HI2: Color32 = Color32::from_rgb(38, 43, 53);
pub const BORDER: Color32 = Color32::from_rgb(44, 50, 61);
pub const GRID: Color32 = Color32::from_rgb(24, 28, 36);

pub const TEXT: Color32 = Color32::from_rgb(230, 233, 239);
pub const TEXT_DIM: Color32 = Color32::from_rgb(160, 168, 182);
pub const MUTED: Color32 = Color32::from_rgb(108, 116, 130);

/// 唯一主强调色（青绿）；其余颜色只作语义提示（成功 / 警告 / 错误 / 类别）。
pub const ACCENT: Color32 = Color32::from_rgb(92, 190, 178);
pub const ACCENT_DIM: Color32 = Color32::from_rgb(34, 74, 72);
pub const ACCENT_SOFT: Color32 = Color32::from_rgb(24, 44, 46);
pub const GREEN: Color32 = Color32::from_rgb(106, 196, 138);
pub const AMBER: Color32 = Color32::from_rgb(232, 172, 92);
pub const RED: Color32 = Color32::from_rgb(232, 104, 110);
pub const PURPLE: Color32 = Color32::from_rgb(158, 146, 224);
pub const BLUE: Color32 = Color32::from_rgb(104, 162, 232);
pub const PINK: Color32 = Color32::from_rgb(220, 130, 170);
/// 合成器分类语义色（珊瑚橙，区别于射频琥珀与音频粉）
pub const SYNTH: Color32 = Color32::from_rgb(238, 142, 108);
/// 运算器分类语义色（天青，区别于主强调青绿与输入蓝）
pub const OP: Color32 = Color32::from_rgb(120, 200, 230);
/// 多波形合成分类语义色（浅黄绿，区别于输出绿与主强调青绿）
pub const COMBINE: Color32 = Color32::from_rgb(182, 214, 126);
/// 编辑器分类语义色（淡紫，区别于通用紫与音频粉）
pub const EDITOR: Color32 = Color32::from_rgb(196, 152, 232);

pub fn category_color(cat: &str) -> Color32 {
    match cat {
        "input" => BLUE,
        "process" => PURPLE,
        "output" => GREEN,
        _ => ACCENT,
    }
}

pub fn category_label(cat: &str) -> &'static str {
    match cat {
        "input" => "输入",
        "process" => "处理",
        "output" => "输出",
        _ => "其他",
    }
}

pub fn mix(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let l = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    Color32::from_rgba_unmultiplied(l(a.r(), b.r()), l(a.g(), b.g()), l(a.b(), b.b()), l(a.a(), b.a()))
}

pub fn alpha(c: Color32, a: u8) -> Color32 {
    Color32::from_rgba_unmultiplied(c.r(), c.g(), c.b(), a)
}

/// 返回 dB 电平对应的颜色（-60..0 dB → 绿/黄/红）。
pub fn level_color(db: f32) -> Color32 {
    if db > -3.0 {
        RED
    } else if db > -10.0 {
        AMBER
    } else {
        GREEN
    }
}

fn install_fonts(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    let candidates = [
        "C:/Windows/Fonts/Deng.ttf",
        "C:/Windows/Fonts/simhei.ttf",
        "C:/Windows/Fonts/msyh.ttc",
        "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
        "/usr/share/fonts/truetype/wqy/wqy-microhei.ttc",
        "/System/Library/Fonts/PingFang.ttc",
    ];
    for path in candidates {
        if let Ok(bytes) = std::fs::read(path) {
            fonts
                .font_data
                .insert("cjk".to_owned(), egui::FontData::from_owned(bytes));
            for fam in [FontFamily::Proportional, FontFamily::Monospace] {
                fonts
                    .families
                    .entry(fam)
                    .or_default()
                    .push("cjk".to_owned());
            }
            break;
        }
    }
    ctx.set_fonts(fonts);
}

pub fn setup(ctx: &egui::Context) {
    install_fonts(ctx);
    let mut style = (*ctx.style()).clone();
    let v = &mut style.visuals;
    *v = egui::Visuals::dark();
    v.override_text_color = Some(TEXT);
    v.panel_fill = PANEL;
    v.window_fill = PANEL;
    v.window_stroke = Stroke::new(1.0_f32, BORDER);
    v.extreme_bg_color = Color32::from_rgb(15, 18, 24);
    v.faint_bg_color = PANEL_HI;
    v.code_bg_color = Color32::from_rgb(16, 19, 25);
    v.selection.bg_fill = ACCENT_DIM;
    v.selection.stroke = Stroke::new(1.0_f32, ACCENT);
    v.window_rounding = egui::Rounding::same(8.0);
    v.menu_rounding = egui::Rounding::same(6.0);
    // 扁平风格：不用模糊阴影（每帧省去大量阴影三角与纹理采样）
    v.window_shadow = egui::epaint::Shadow::NONE;
    v.popup_shadow = egui::epaint::Shadow::NONE;

    let w = &mut v.widgets;
    let r = egui::Rounding::same(5.0);
    w.noninteractive.bg_fill = PANEL_HI;
    w.noninteractive.weak_bg_fill = PANEL_HI;
    w.noninteractive.bg_stroke = Stroke::new(1.0_f32, BORDER);
    w.noninteractive.fg_stroke = Stroke::new(1.0_f32, TEXT_DIM);
    w.noninteractive.rounding = r;

    w.inactive.bg_fill = Color32::from_rgb(40, 46, 58);
    w.inactive.weak_bg_fill = Color32::from_rgb(40, 46, 58);
    w.inactive.bg_stroke = Stroke::new(1.0_f32, Color32::from_rgb(62, 70, 85));
    w.inactive.fg_stroke = Stroke::new(1.0_f32, Color32::from_rgb(198, 206, 218));
    w.inactive.rounding = r;

    w.hovered.bg_fill = Color32::from_rgb(52, 60, 75);
    w.hovered.weak_bg_fill = Color32::from_rgb(52, 60, 75);
    w.hovered.bg_stroke = Stroke::new(1.0_f32, mix(BORDER, ACCENT, 0.45));
    w.hovered.fg_stroke = Stroke::new(1.0_f32, Color32::from_rgb(236, 240, 246));
    w.hovered.rounding = r;

    w.active.bg_fill = ACCENT_DIM;
    w.active.weak_bg_fill = ACCENT_DIM;
    w.active.bg_stroke = Stroke::new(1.0_f32, ACCENT);
    w.active.fg_stroke = Stroke::new(1.0_f32, TEXT);
    w.active.rounding = r;

    w.open.bg_fill = Color32::from_rgb(38, 43, 53);
    w.open.weak_bg_fill = Color32::from_rgb(38, 43, 53);
    w.open.bg_stroke = Stroke::new(1.0_f32, mix(BORDER, ACCENT, 0.5));
    w.open.fg_stroke = Stroke::new(1.0_f32, TEXT);
    w.open.rounding = r;

    style.spacing.item_spacing = egui::vec2(8.0, 5.0);
    style.spacing.button_padding = egui::vec2(10.0, 4.0);
    style.spacing.interact_size = egui::vec2(36.0, 22.0);
    style.spacing.slider_width = 120.0;
    style.spacing.combo_width = 120.0;
    style.spacing.scroll.bar_width = 8.0;

    style.text_styles.insert(TextStyle::Body, FontId::new(13.0, FontFamily::Proportional));
    style.text_styles.insert(TextStyle::Button, FontId::new(13.0, FontFamily::Proportional));
    style.text_styles.insert(TextStyle::Small, FontId::new(11.0, FontFamily::Proportional));
    style.text_styles.insert(TextStyle::Heading, FontId::new(18.5, FontFamily::Proportional));
    style.text_styles.insert(TextStyle::Monospace, FontId::new(12.0, FontFamily::Monospace));
    ctx.set_style(style);
}
