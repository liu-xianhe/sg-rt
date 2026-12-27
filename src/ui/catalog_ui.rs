//! 左侧节点库面板。

use super::app::App;
use super::theme::*;
use super::widgets;
use crate::engine::catalog;
use egui::{Color32, RichText, ScrollArea};

impl App {
    pub fn catalog_ui(&mut self, ui: &mut egui::Ui) {
        // 标题 + 搜索
        egui::Frame::none()
            .fill(Color32::from_rgb(17, 20, 27))
            .inner_margin(egui::Margin::symmetric(12.0, 10.0))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("节点库").size(15.0).strong().color(TEXT));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.label(
                            RichText::new(format!("{} 个节点", catalog::catalog().nodes.len() + 3))
                                .size(11.0)
                                .color(MUTED),
                        );
                    });
                });
                ui.add_space(6.0);
                ui.add(
                    egui::TextEdit::singleline(&mut self.catalog_search)
                        .hint_text(RichText::new("搜索节点 / 类型 / 关键词…").color(MUTED))
                        .desired_width(f32::INFINITY)
                        .margin(egui::Margin::symmetric(8.0, 5.0)),
                );
            });
        ui.separator();

        let q = self.catalog_search.trim().to_lowercase();
        let nodes: Vec<(String, String, String, String, String)> = catalog::catalog()
            .nodes
            .iter()
            .filter(|n| {
                q.is_empty()
                    || n.name.to_lowercase().contains(&q)
                    || n.ty.to_lowercase().contains(&q)
                    || n.desc.to_lowercase().contains(&q)
                    || n.package.to_lowercase().contains(&q)
                    || n.category.to_lowercase().contains(&q)
            })
            .map(|n| {
                (
                    n.ty.clone(),
                    n.name.clone(),
                    n.desc.clone(),
                    n.package.clone(),
                    n.category.clone(),
                )
            })
            .collect();

        let package_label = |pkg: &str| -> String {
            match pkg {
                "core" => "核心".to_owned(),
                "audio" => "音频".to_owned(),
                "rf" => "射频".to_owned(),
                other => other.to_owned(),
            }
        };

        let mut add: Option<(String, Option<(String, String)>, Option<String>)> = None;
        let mut add_script: Option<String> = None;

        ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                egui::Frame::none()
                    .inner_margin(egui::Margin::symmetric(10.0, 8.0))
                    .show(ui, |ui| {
                        // 合成器 / 多波形合成 / 滤波器 / 运算器：直接列出振荡器、相加·FFT合成、低通 / 高通、整流 / 取模等预设
                        // （与右键菜单、工程预设同一种 wave_gen / wave_combine / iir / nonlinear / routing 节点）
                        for grp in [
                            super::taxonomy::synth_group(),
                            super::taxonomy::combine_group(),
                            super::taxonomy::filter_group(),
                            super::taxonomy::ops_group(),
                            super::taxonomy::editor_group(),
                        ] {
                            let entries: Vec<(&super::taxonomy::MenuEntry, &str)> = grp
                                .subcats
                                .iter()
                                .flat_map(|s| s.entries.iter().map(move |e| (e, s.label)))
                                .filter(|(e, _)| {
                                    q.is_empty()
                                        || e.label.to_lowercase().contains(&q)
                                        || e.ty.to_lowercase().contains(&q)
                                        || e.desc.to_lowercase().contains(&q)
                                        || catalog::node_def(e.ty)
                                            .map(|d| d.name.to_lowercase().contains(&q) || d.desc.to_lowercase().contains(&q))
                                            .unwrap_or(false)
                                })
                                .collect();
                            if entries.is_empty() {
                                continue;
                            }
                            ui.add_space(4.0);
                            ui.horizontal(|ui| {
                                let (r, _) = ui.allocate_exact_size(egui::vec2(10.0, 10.0), egui::Sense::hover());
                                ui.painter().circle_filled(r.center(), 3.5, grp.color);
                                ui.label(RichText::new(grp.label).size(12.5).strong().color(TEXT));
                                ui.label(RichText::new(format!("{}", entries.len())).size(11.0).color(MUTED));
                            });
                            ui.add_space(2.0);
                            for (e, sub_label) in entries {
                                let Some(def) = catalog::node_def(e.ty) else { continue };
                                let title = if e.label.is_empty() { def.name.clone() } else { e.label.to_string() };
                                let sub = format!("{} · {}", def.ty, sub_label);
                                let desc = if e.desc.is_empty() { def.desc.clone() } else { e.desc.to_string() };
                                let resp = widgets::catalog_card(ui, &title, &sub, grp.color, 40.0);
                                if resp.clicked() {
                                    add = Some((
                                        def.ty.clone(),
                                        e.preset.map(|(k, v)| (k.to_string(), v.to_string())),
                                        if e.label.is_empty() { None } else { Some(e.label.to_string()) },
                                    ));
                                }
                                resp.on_hover_text(desc);
                                ui.add_space(4.0);
                            }
                            ui.add_space(4.0);
                            ui.separator();
                        }

                        for cat in ["input", "process", "output"] {
                            let count = nodes.iter().filter(|n| n.4 == cat).count();
                            if count == 0 {
                                continue;
                            }
                            let col = category_color(cat);
                            ui.add_space(6.0);
                            ui.horizontal(|ui| {
                                let (r, _) = ui.allocate_exact_size(egui::vec2(10.0, 10.0), egui::Sense::hover());
                                ui.painter().circle_filled(r.center(), 3.5, col);
                                ui.label(RichText::new(category_label(cat)).size(12.5).strong().color(TEXT));
                                ui.label(RichText::new(format!("{count}")).size(11.0).color(MUTED));
                            });
                            ui.add_space(2.0);
                            for (ty, name, desc, pkg, c) in nodes.iter().filter(|n| &n.4 == cat) {
                                let sub = format!("{} · {}", ty, package_label(pkg));
                                let resp = widgets::catalog_card(ui, name, &sub, category_color(c), 46.0);
                                if resp.clicked() {
                                    add = Some((ty.clone(), None, None));
                                }
                                resp.on_hover_text(desc);
                                ui.add_space(5.0);
                            }
                        }

                        // Python 脚本节点：输入 / 处理 / 输出三类
                        if q.is_empty() || "python 脚本 script".contains(&q) {
                            ui.add_space(8.0);
                            ui.separator();
                            ui.add_space(4.0);
                            ui.horizontal(|ui| {
                                let (r, _) = ui.allocate_exact_size(egui::vec2(10.0, 10.0), egui::Sense::hover());
                                ui.painter().circle_filled(r.center(), 3.5, PINK);
                                ui.label(RichText::new("Python 脚本节点").size(12.5).strong().color(TEXT));
                                ui.label(RichText::new("用户自编函数").size(11.0).color(MUTED));
                            });
                            ui.add_space(2.0);
                            for (cat, label, sub) in [
                                ("input", "脚本输入", "def chirp(...) -> RealStream[1]"),
                                ("process", "脚本处理", "def f(x: RealStream[1], ...)"),
                                ("output", "脚本输出", "def f(x) -> dict[str, float]"),
                            ] {
                                let resp = widgets::catalog_card(ui, label, sub, PINK, 44.0);
                                if resp.clicked() {
                                    add_script = Some(cat.to_string());
                                }
                                resp.on_hover_text("在检查器里编辑脚本 → 编译为节点（参数、端口、变量与读数自动生成）→ 信任并运行");
                                ui.add_space(5.0);
                            }
                        }
                        ui.add_space(16.0);
                    });
            });

        if let Some((ty, preset, label)) = add {
            self.add_node_preset_at(
                &ty,
                preset.as_ref().map(|(k, v)| (k.as_str(), v.as_str())),
                label.as_deref(),
                None,
            );
        }
        if let Some(cat) = add_script {
            self.add_script_node(&cat);
        }
    }
}
