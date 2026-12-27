//! 无线图像解码窗口内容：显示 SSTV / 传真解码还原的彩色画面与同步状态。
//! 窗口本身由 tools.rs 的统一 DockWin 框架管理（停靠 / 最大化 / 直接关闭）。

use super::theme::*;
use egui::{Color32, RichText, Ui, Vec2};

impl super::app::App {
    pub fn image_content(&mut self, ui: &mut Ui, id: &str) {
        let Some(img) = self.tel.images.get(id).cloned() else {
            ui.centered_and_justified(|ui| {
                ui.label(RichText::new("等待无线图像解码…").size(14.0).color(TEXT_DIM));
                ui.add_space(6.0);
                ui.label(
                    RichText::new("将 AM / FM 解调后的 SSTV 副载波接入「无线图像解码器」，画面会自动逐行还原")
                        .size(11.5)
                        .color(MUTED),
                );
            });
            return;
        };

        // 状态条：制式、帧进度、同步质量与保存按钮
        ui.horizontal(|ui| {
            ui.label(RichText::new(format!("{} · {}", img.protocol, img.picture_mode)).size(12.0).color(ACCENT));
            ui.separator();
            ui.label(
                RichText::new(format!(
                    "第 {} 帧 · {:.0}%",
                    img.frames,
                    img.progress * 100.0
                ))
                .size(11.5)
                .color(TEXT_DIM),
            );
            ui.add(
                egui::ProgressBar::new(img.progress)
                    .desired_width(110.0)
                    .fill(GREEN),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.button("保存 PNG").on_hover_text("将当前还原画面保存为 PNG 图片").clicked() {
                    if let Some(path) = rfd::FileDialog::new()
                        .set_file_name("radio_image.png")
                        .add_filter("PNG 图片", &["png"])
                        .save_file()
                    {
                        match image::RgbImage::from_raw(img.width, img.height, img.rgb.clone())
                            .ok_or_else(|| "图像缓冲尺寸不匹配".to_string())
                            .and_then(|im| im.save(&path).map_err(|e| e.to_string()))
                        {
                            Ok(()) => self.toast(format!("已保存解码图像：{}", path.display())),
                            Err(e) => self.toast(format!("保存失败：{e}")),
                        }
                    }
                }
                ui.label(
                    RichText::new(format!(
                        "同步 {:.0}% · {:.0} Hz",
                        img.sync_quality * 100.0,
                        img.freq_hz
                    ))
                    .size(11.0)
                    .color(if img.sync_quality > 0.3 { GREEN } else { AMBER }),
                );
            });
        });
        ui.add_space(4.0);
        ui.separator();
        ui.add_space(4.0);

        // 仅在图像版本更新时上传纹理，避免每帧重复拷贝像素
        let tex = match &self.image_tex {
            Some((v, t)) if *v == img.version => t.clone(),
            _ => {
                let ci = egui::ColorImage::from_rgb(
                    [img.width as usize, img.height as usize],
                    &img.rgb,
                );
                let t = ui.ctx().load_texture("sg_radio_image", ci, egui::TextureOptions::LINEAR);
                self.image_tex = Some((img.version, t.clone()));
                t
            }
        };

        let avail = ui.available_size();
        let scale = (avail.x / img.width.max(1) as f32)
            .min(avail.y / img.height.max(1) as f32)
            .max(0.05);
        let size = Vec2::new(img.width as f32 * scale, img.height as f32 * scale);
        ui.with_layout(egui::Layout::centered_and_justified(egui::Direction::TopDown), |ui| {
            egui::Frame::none()
                .fill(Color32::from_rgb(8, 10, 14))
                .stroke(egui::Stroke::new(1.0_f32, BORDER))
                .inner_margin(1.0)
                .show(ui, |ui| {
                    let resp = ui.add(
                        egui::Image::new((tex.id(), size))
                            .rounding(2.0)
                            .sense(egui::Sense::hover()),
                    );
                    resp.on_hover_text("无线电传输还原画面（SSTV / 传真）");
                });
        });
    }
}
