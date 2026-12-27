//! 中央节点画布：平移 / 缩放、节点拖动、拖线连接、选择、右键菜单与实时状态绘制。

use super::app::{App, CtxMenu, Drag, MenuTarget, OutputChoice, OutputDeviceOption, RightPress};
use super::taxonomy;
use super::tools::{DockPlace, DockWin, LogLevel};
use super::theme::*;
use super::widgets;
use crate::engine::catalog::{self, node_def};
use crate::engine::compile;
use crate::engine::*;
use egui::{Align2, Color32, Pos2, Rect, Rounding, Sense, Shape, Stroke, Vec2};
use serde_json::{json, Map, Value};

/// 标题栏「打开窗口」快捷按钮对应的节点类型
fn title_view_button(ty: &str) -> Option<DockWin> {
    match ty {
        "recorder" => Some(DockWin::Recorder),
        "spectrogram3d" => Some(DockWin::Spec3D),
        "fifth_circle" => Some(DockWin::Fifth),
        "interval_buffer" => Some(DockWin::IntervalBuffer),
        "oscilloscope" => Some(DockWin::Scope),
        "radio_image_decoder" => Some(DockWin::Image),
        _ => None,
    }
}

pub const NODE_W: f32 = 320.0;
const HEADER_H: f32 = 34.0;
const ROW_H: f32 = 26.0;
const HEAD_TOP: f32 = 12.0;
const METER_H: f32 = 4.0;
/// 节点内每个参数行占用的高度（未缩放；行内控件高 22，余下 8 为行间距，避免拥挤）
const PARAM_ROW_H: f32 = 30.0;
const GROUP_H: f32 = 22.0;
const CHART_H: f32 = 156.0;
const FIFTH_CHART_H: f32 = 200.0;
const INTERVAL_ROLL_CHART_H: f32 = 132.0;
const SCOPE_CHART_H: f32 = 170.0;
/// 卡片左右内边距
const BODY_PAD: f32 = 12.0;
/// 参数 / 图表内容区上下内边距
const BODY_VPAD: f32 = 8.0;
/// 参数控件高度（未缩放）
const CTRL_H: f32 = 22.0;
/// 参数标签列宽（未缩放）
const LABEL_W: f32 = 88.0;
const SCRIPT_STATUS_H: f32 = 20.0;
const SCRIPT_BTN_H: f32 = 28.0;
/// 画布缩放档位：滚轮只在档位间切换，整张卡片与内部控件按同一档位等比例缩放，
/// 避免连续小数缩放导致文字重排 / 控件跳动与字体反复栅格化。
pub const ZOOM_LEVELS: &[f32] = &[0.6, 0.7, 0.8, 0.9, 1.0, 1.1, 1.25, 1.5, 1.75, 2.0];
/// 低于此缩放时进入 LOD：卡片只画标题 / 端口 / 图表，不再布局参数控件（既清晰又省性能）。
const LOD_Z_MIN: f32 = 0.66;
/// 滚轮累计多少像素切换一档缩放
const ZOOM_STEP_PX: f32 = 24.0;

#[derive(Clone)]
pub struct PortGeom {
    pub id: String,
    pub label: String,
    pub kind: String,
    pub color: Color32,
    /// 世界坐标
    pub pos: Pos2,
}

#[derive(Clone)]
pub struct NodeGeom {
    pub rect: Rect,
    pub inputs: Vec<PortGeom>,
    pub outputs: Vec<PortGeom>,
    /// `inputs` 中位于顶部端口区的数据输入数量；其余为参数行前的调制输入端口
    pub block_inputs: usize,
    /// 参数控件区域（内嵌在节点卡片内）
    pub params_rect: Rect,
    /// 实时图表区域（频域输出等节点）
    pub chart_rect: Option<Rect>,
    /// 内容底板区域（参数区 + 图表区的统一圆角底）
    pub body_rect: Rect,
}

/// 端口定义（内部使用）：`mod_row = Some(相对 params_rect.top 的行中心偏移)` 表示可调制参数输入端口。
struct PortSpec {
    id: String,
    label: String,
    kind: String,
    mod_row: Option<f32>,
}

#[derive(Default)]
struct NodePortSpecs {
    inputs: Vec<PortSpec>,
    block_inputs: usize,
    outputs: Vec<(String, String, String)>,
}

/// 分析仪节点「采样」参数只在对应显示模式下显示（无关图表不显示采样行，避免卡片过高）。
fn analyzer_param_modes(key: &str) -> Option<&'static [&'static str]> {
    match key {
        "fft_size" => Some(&["spectrum", "mel", "waterfall"]),
        "spec_bins" => Some(&["spectrum"]),
        "scope_points" => Some(&["waveform"]),
        "eye_symbol_rate" | "eye_traces" | "eye_phase" | "eye_component" => Some(&["eye"]),
        "time_points" => Some(&["time"]),
        "mel_bands" | "mel_rows" => Some(&["mel"]),
        "wf_cols" | "wf_rows" => Some(&["waterfall"]),
        "const_points" => Some(&["constellation"]),
        "lissajous_points" | "lissajous_delay" => Some(&["lissajous"]),
        _ => None,
    }
}

/// 分析仪当前显示模式（缺省取目录默认值）。
fn analyzer_mode_in(params: &Map<String, Value>, def: Option<&catalog::CatalogNode>) -> String {
    if let Some(s) = params.get("mode").and_then(|v| v.as_str()) {
        return s.to_string();
    }
    def.and_then(|d| d.params.iter().find(|p| p.key == "mode"))
        .and_then(|p| p.default.as_ref())
        .and_then(|v| v.as_str())
        .unwrap_or("spectrum")
        .to_string()
}

/// 某节点的某参数行当前是否显示（body_layout 与 draw_param_controls 共用，保证高度一致）。
fn param_visible(ty: &str, params: &Map<String, Value>, def: Option<&catalog::CatalogNode>, key: &str) -> bool {
    if ty != "analyzer" {
        return true;
    }
    match analyzer_param_modes(key) {
        Some(modes) => {
            let mode = analyzer_mode_in(params, def);
            modes.contains(&mode.as_str())
        }
        None => true,
    }
}

/// 目录节点中各可调制参数（mod:true）所在参数行的中心偏移（未缩放世界单位，按 `body_layout` 同样的顺序累加）。
fn catalog_mod_rows(node: &Node, def: &catalog::CatalogNode) -> Vec<(String, f32)> {
    let mut y = 0.0f32;
    if node.ty == "device_output" {
        y += PARAM_ROW_H;
    }
    let mut last_group: Option<String> = None;
    let mut out = Vec::new();
    for p in &def.params {
        if let Some(g) = &p.group {
            if last_group.as_deref() != Some(g.as_str()) {
                last_group = Some(g.clone());
                y += GROUP_H;
            }
        }
        if p.is_mod() {
            out.push((p.key.clone(), y + PARAM_ROW_H * 0.5));
        }
        y += PARAM_ROW_H;
    }
    out
}

/// 脚本节点中各数值参数（可调制）所在行的中心偏移，顺序与 `draw_script_param_rows` 一致。
fn script_mod_rows(defs: &[(String, String, String, Value)]) -> Vec<(String, f32)> {
    let mut out = Vec::new();
    if defs.is_empty() {
        return out;
    }
    let mut y = SCRIPT_STATUS_H + 6.0 + SCRIPT_BTN_H + 8.0;
    for (name, _, ty, _) in defs {
        if ty == "float" || ty == "int" {
            out.push((name.clone(), y + PARAM_ROW_H * 0.5));
        }
        y += PARAM_ROW_H;
    }
    out
}

fn desc_color(desc: Option<&Descriptor>, kind: &str) -> Color32 {
    match kind {
        "spectrum" => AMBER,
        "control" => GREEN,
        "interval" => PINK,
        "any" => ACCENT,
        _ => match desc {
            Some(d) if d.format == Format::Complex => PURPLE,
            _ => BLUE,
        },
    }
}

fn bezier_point(p0: Pos2, c1: Pos2, c2: Pos2, p1: Pos2, t: f32) -> Pos2 {
    let u = 1.0 - t;
    let a = u * u * u;
    let b = 3.0 * u * u * t;
    let c = 3.0 * u * t * t;
    let d = t * t * t;
    Pos2::new(
        a * p0.x + b * c1.x + c * c2.x + d * p1.x,
        a * p0.y + b * c1.y + c * c2.y + d * p1.y,
    )
}

fn bezier_controls(p0: Pos2, p1: Pos2, zoom: f32) -> (Pos2, Pos2) {
    let dx = ((p1.x - p0.x).abs() * 0.5 + 42.0 * zoom).clamp(52.0 * zoom, 230.0 * zoom);
    (Pos2::new(p0.x + dx, p0.y), Pos2::new(p1.x - dx, p1.y))
}

fn dist_to_segment(p: Pos2, a: Pos2, b: Pos2) -> f32 {
    let ab = b - a;
    let len2 = ab.length_sq();
    if len2 <= f32::EPSILON {
        return (p - a).length();
    }
    let t = ((p - a).dot(ab) / len2).clamp(0.0, 1.0);
    let q = a + ab * t;
    (p - q).length()
}

fn port_color_palette(kind: &str) -> Color32 {
    desc_color(None, kind)
}

impl App {
    /// 节点的输入 / 输出端口定义：
    /// - 顶部端口区的数据输入 / 输出（`inputs` 中前 `block_inputs` 项）；
    /// - 可调制参数的输入端口（`mod_row = Some(参数行中心世界偏移)`），直接放在对应参数行正前方，
    ///   端口名称直接使用参数名称（如「频率」「幅度」），与调节参数标签一致。
    fn port_defs(&self, node: &Node) -> NodePortSpecs {
        if node.ty == "script" {
            let defs = script_param_defs(node);
            let mod_rows = script_mod_rows(&defs);
            let label_of = |key: &str| {
                defs.iter()
                    .find(|(n, _, _, _)| n == key)
                    .map(|(_, l, _, _)| l.clone())
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| key.to_string())
            };
            let mut specs = NodePortSpecs::default();
            if let Some(ni) = self.analysis.nodes.get(&node.id) {
                let kind_of = |d: Option<&Descriptor>| -> String {
                    match d {
                        Some(desc) => match desc.kind {
                            SampleKind::Stream => "stream".into(),
                            SampleKind::Spectrum => "spectrum".into(),
                            SampleKind::Control => "control".into(),
                            SampleKind::Interval => "interval".into(),
                        },
                        None => "stream".into(),
                    }
                };
                for p in &ni.input_order {
                    if let Some(key) = compile::mod_port_key(p) {
                        let row = mod_rows.iter().find(|(k, _)| k == key).map(|(_, y)| *y);
                        specs.inputs.push(PortSpec {
                            id: p.clone(),
                            label: label_of(key),
                            kind: "control".into(),
                            mod_row: row,
                        });
                    } else {
                        specs.inputs.push(PortSpec {
                            id: p.clone(),
                            label: p.clone(),
                            kind: kind_of(ni.inputs.get(p).and_then(|d| d.as_ref())),
                            mod_row: None,
                        });
                    }
                }
                specs.block_inputs = specs.inputs.iter().filter(|s| s.mod_row.is_none()).count();
                specs.outputs = ni
                    .output_order
                    .iter()
                    .map(|p| {
                        (
                            p.clone(),
                            p.clone(),
                            kind_of(ni.outputs.get(p).and_then(|d| d.as_ref())),
                        )
                    })
                    .collect();
            }
            return specs;
        }
        if let Some(def) = node_def(&node.ty) {
            let label_of = |id: &str, label: &str| {
                if label.is_empty() {
                    id.to_string()
                } else {
                    label.to_string()
                }
            };
            let mut inputs: Vec<PortSpec> = def
                .inputs
                .iter()
                .map(|p| PortSpec {
                    id: p.id.clone(),
                    label: label_of(&p.id, &p.label),
                    kind: if p.kind.is_empty() { "stream".into() } else { p.kind.clone() },
                    mod_row: None,
                })
                .collect();
            let block_inputs = inputs.len();
            // 可调制参数（目录 mod:true）：控制输入端口放在对应参数行正前方，端口名 = 参数标签
            for (key, row) in catalog_mod_rows(node, def) {
                let Some(p) = def.params.iter().find(|pp| pp.key == key) else { continue };
                inputs.push(PortSpec {
                    id: compile::mod_port_id(&key),
                    label: label_of(&key, &p.label),
                    kind: "control".into(),
                    mod_row: Some(row),
                });
            }
            let outputs = def
                .outputs
                .iter()
                .map(|p| (p.id.clone(), label_of(&p.id, &p.label), if p.kind.is_empty() { "stream".into() } else { p.kind.clone() }))
                .collect();
            return NodePortSpecs { inputs, block_inputs, outputs };
        }
        NodePortSpecs::default()
    }

    /// 节点卡片内：参数区高度与图表区高度（世界坐标，未缩放）。
    fn body_layout(&self, node: &Node) -> (f32, f32) {
        if node.ty == "script" {
            let rows = script_param_defs(node).len() as f32;
            let mut h = SCRIPT_STATUS_H + 6.0 + SCRIPT_BTN_H;
            if rows > 0.0 {
                h += 8.0 + rows * PARAM_ROW_H;
            }
            return (h, 0.0);
        }
        let mut h = 0.0f32;
        if node.ty == "device_output" {
            // 节点内「输出设备」选择：一行下拉
            h += PARAM_ROW_H;
        }
        if let Some(def) = node_def(&node.ty) {
            let mut last_group: Option<String> = None;
            for p in &def.params {
                if !param_visible(&node.ty, &node.params, Some(def), &p.key) {
                    continue;
                }
                if let Some(g) = &p.group {
                    if last_group.as_deref() != Some(g.as_str()) {
                        h += GROUP_H;
                        last_group = Some(g.clone());
                    }
                }
                h += PARAM_ROW_H;
            }
        }
        let chart = if node.ty == "analyzer" {
            CHART_H
        } else if node.ty == "fifth_circle" {
            FIFTH_CHART_H
        } else if node.ty == "interval_buffer" {
            INTERVAL_ROLL_CHART_H
        } else if node.ty == "oscilloscope" {
            SCOPE_CHART_H
        } else {
            0.0
        };
        (h, chart)
    }

    pub fn node_category(&self, node: &Node) -> String {
        if node.ty == "script" {
            node.script
                .as_ref()
                .and_then(|s| s.contract.as_ref())
                .and_then(|c| c.get("category"))
                .and_then(|v| v.as_str())
                .map(|s| s.to_string())
                .unwrap_or_else(|| "process".into())
        } else {
            node_def(&node.ty).map(|d| d.category.clone()).unwrap_or_else(|| "process".into())
        }
    }

    pub fn node_title(&self, node: &Node) -> String {
        if let Some(n) = &node.name {
            if !n.trim().is_empty() {
                return n.clone();
            }
        }
        if node.ty == "script" {
            node.script
                .as_ref()
                .and_then(|s| s.contract.as_ref())
                .and_then(|c| c.get("name"))
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
                .unwrap_or("脚本节点")
                .to_string()
        } else if let Some(t) = builtin_node_title(node) {
            t
        } else {
            node_def(&node.ty).map(|d| d.name.clone()).unwrap_or_else(|| node.ty.clone())
        }
    }

    pub fn node_geom(&self, node: &Node) -> NodeGeom {
        let specs = self.port_defs(node);
        let block_rows = specs.block_inputs.max(specs.outputs.len());
        let port_block = if block_rows > 0 {
            HEAD_TOP + block_rows as f32 * ROW_H + 8.0
        } else {
            0.0
        };
        let (params_h, chart_h) = self.body_layout(node);
        let gap_pc = if params_h > 0.0 && chart_h > 0.0 { 8.0 } else { 0.0 };
        let content_h = params_h + gap_pc + chart_h;
        let body_h = if content_h > 0.0 { content_h + BODY_VPAD * 2.0 } else { 0.0 };
        let h = HEADER_H + port_block + body_h + 8.0 + METER_H + 10.0;
        let rect = Rect::from_min_size(Pos2::new(node.x as f32, node.y as f32), Vec2::new(NODE_W, h));
        let ni = self.analysis.nodes.get(&node.id);
        let y_at = |i: usize| rect.top() + HEADER_H + HEAD_TOP + i as f32 * ROW_H + ROW_H * 0.5;
        let body_top = rect.top() + HEADER_H + port_block;
        // 内部容器与卡片同宽（左右外边距为 0），直角；参数/图表仍按 BODY_PAD 内缩，
        // 即内边距补回了原先外边距的宽度，控件布局与带外边距时完全一致。
        let body_rect = Rect::from_min_max(
            Pos2::new(rect.left(), body_top),
            Pos2::new(rect.right(), body_top + body_h),
        );
        let params_top = body_top + BODY_VPAD;
        let params_rect = Rect::from_min_max(
            Pos2::new(rect.left() + BODY_PAD, params_top),
            Pos2::new(rect.right() - BODY_PAD, params_top + params_h),
        );
        let chart_rect = if chart_h > 0.0 {
            let top = params_rect.bottom() + gap_pc;
            Some(Rect::from_min_max(
                Pos2::new(rect.left() + BODY_PAD, top),
                Pos2::new(rect.right() - BODY_PAD, top + chart_h),
            ))
        } else {
            None
        };
        // 输入端口：顶部端口区数据输入按行排布；参数调制输入端口对齐到对应参数行中心、贴卡片左边缘
        let mut bi = 0usize;
        let mut inputs: Vec<PortGeom> = Vec::with_capacity(specs.inputs.len());
        for sp in &specs.inputs {
            let desc = ni.and_then(|n| n.inputs.get(&sp.id)).and_then(|d| d.as_ref());
            let pos = match sp.mod_row {
                Some(row) => Pos2::new(rect.left(), params_top + row),
                None => {
                    let p = Pos2::new(rect.left(), y_at(bi));
                    bi += 1;
                    p
                }
            };
            inputs.push(PortGeom {
                id: sp.id.clone(),
                label: sp.label.clone(),
                kind: sp.kind.clone(),
                color: desc_color(desc, &sp.kind),
                pos,
            });
        }
        let outputs: Vec<PortGeom> = specs
            .outputs
            .iter()
            .enumerate()
            .map(|(i, (id, label, kind))| {
                let desc = ni.and_then(|n| n.outputs.get(id)).and_then(|d| d.as_ref());
                PortGeom {
                    id: id.clone(),
                    label: label.clone(),
                    kind: kind.clone(),
                    color: desc_color(desc, kind),
                    pos: Pos2::new(rect.right(), y_at(i)),
                }
            })
            .collect();
        NodeGeom {
            rect,
            inputs,
            outputs,
            block_inputs: specs.block_inputs,
            params_rect,
            chart_rect,
            body_rect,
        }
    }

    fn all_geoms(&self) -> std::collections::HashMap<String, NodeGeom> {
        self.project
            .nodes
            .iter()
            .map(|n| (n.id.clone(), self.node_geom(n)))
            .collect()
    }

    /// 把世界坐标几何体变换到屏幕坐标（节点卡片按当前平移/缩放绘制）。
    fn screen_geom(&self, g: &NodeGeom) -> NodeGeom {
        let map = |p: Pos2| self.world_to_screen(p);
        let map_ports = |list: &[PortGeom]| -> Vec<PortGeom> {
            list.iter()
                .map(|p| PortGeom {
                    pos: map(p.pos),
                    ..p.clone()
                })
                .collect()
        };
        NodeGeom {
            rect: Rect::from_min_max(map(g.rect.min), map(g.rect.max)),
            inputs: map_ports(&g.inputs),
            outputs: map_ports(&g.outputs),
            block_inputs: g.block_inputs,
            params_rect: Rect::from_min_max(map(g.params_rect.min), map(g.params_rect.max)),
            chart_rect: g
                .chart_rect
                .map(|r| Rect::from_min_max(map(r.min), map(r.max))),
            body_rect: Rect::from_min_max(map(g.body_rect.min), map(g.body_rect.max)),
        }
    }

    fn frame_all(&mut self, rect: Rect) {
        if rect.width() < 10.0 || rect.height() < 10.0 {
            return;
        }
        let mut bbox: Option<Rect> = None;
        for n in &self.project.nodes {
            let g = self.node_geom(n);
            bbox = Some(match bbox {
                Some(b) => b.union(g.rect),
                None => g.rect,
            });
        }
        if let Some(b) = bbox {
            let zoom = ((rect.width() - 100.0) / b.width().max(1.0))
                .min((rect.height() - 110.0) / b.height().max(1.0))
                .clamp(0.4, 1.05);
            self.view_zoom = zoom;
            self.view_pan = rect.size() * 0.5 - b.center().to_vec2() * zoom;
        } else {
            self.view_zoom = 1.0;
            self.view_pan = Vec2::new(rect.width() * 0.5 - 380.0, rect.height() * 0.5 - 230.0);
        }
        self.view_initialized = true;
        self.frame_pending = false;
        self.view_touched = false;
        self.view_frame_size = rect.size();
    }

    fn world_to_screen(&self, w: Pos2) -> Pos2 {
        self.canvas_rect.min + self.view_pan + w.to_vec2() * self.view_zoom
    }

    pub fn screen_to_world(&self, s: Pos2) -> Pos2 {
        ((s - self.canvas_rect.min - self.view_pan) / self.view_zoom).to_pos2()
    }

    fn hit_port_near(&self, geoms: &std::collections::HashMap<String, NodeGeom>, screen: Pos2, radius: f32) -> Option<(String, String, bool)> {
        let mut best: Option<(f32, String, String, bool)> = None;
        for (id, g) in geoms {
            for p in &g.inputs {
                let d = (self.world_to_screen(p.pos) - screen).length();
                if d <= radius && best.as_ref().map(|b| d < b.0).unwrap_or(true) {
                    best = Some((d, id.clone(), p.id.clone(), false));
                }
            }
            for p in &g.outputs {
                let d = (self.world_to_screen(p.pos) - screen).length();
                if d <= radius && best.as_ref().map(|b| d < b.0).unwrap_or(true) {
                    best = Some((d, id.clone(), p.id.clone(), true));
                }
            }
        }
        best.map(|(_, a, b, c)| (a, b, c))
    }

    fn link_points(&self, from: (&str, &str), to: (&str, &str), geoms: &std::collections::HashMap<String, NodeGeom>) -> Option<(Pos2, Pos2, Pos2, Pos2)> {
        let a = geoms.get(from.0)?.outputs.iter().find(|p| p.id == from.1)?;
        let b = geoms.get(to.0)?.inputs.iter().find(|p| p.id == to.1)?;
        let p0 = self.world_to_screen(a.pos);
        let p1 = self.world_to_screen(b.pos);
        let (c1, c2) = bezier_controls(p0, p1, self.view_zoom);
        Some((p0, c1, c2, p1))
    }

    fn link_color(&self, conn: &Connection, geoms: &std::collections::HashMap<String, NodeGeom>) -> Color32 {
        geoms
            .get(&conn.from.node)
            .and_then(|g| g.outputs.iter().find(|p| p.id == conn.from.port))
            .map(|p| p.color)
            .unwrap_or(BLUE)
    }

    fn hit_link(&self, geoms: &std::collections::HashMap<String, NodeGeom>, screen: Pos2) -> Option<String> {
        let mut best: Option<(f32, String)> = None;
        for c in &self.project.connections {
            let Some((p0, c1, c2, p1)) = self.link_points((&c.from.node, &c.from.port), (&c.to.node, &c.to.port), geoms) else {
                continue;
            };
            let mut prev = p0;
            for i in 1..=20 {
                let t = i as f32 / 20.0;
                let cur = bezier_point(p0, c1, c2, p1, t);
                let d = dist_to_segment(screen, prev, cur);
                if d < 6.5 && best.as_ref().map(|b| d < b.0).unwrap_or(true) {
                    best = Some((d, c.id.clone()));
                }
                prev = cur;
            }
        }
        best.map(|b| b.1)
    }

    fn remove_node(&mut self, id: &str) {
        self.project.nodes.retain(|n| n.id != id);
        self.project.connections.retain(|c| c.from.node != id && c.to.node != id);
        self.selected_nodes.retain(|s| s != id);
        if self.spectrum_zoom_node.as_deref() == Some(id) {
            self.spectrum_zoom_node = None;
        }
        if self.script_edit_node.as_deref() == Some(id) {
            self.close_win(DockWin::Script);
        }
        if self.melody_edit_node.as_deref() == Some(id) {
            self.close_win(DockWin::Melody);
        }
        if self.track_edit_node.as_deref() == Some(id) {
            self.close_win(DockWin::Track);
        }
        if self.image_dec_node.as_deref() == Some(id) {
            self.close_win(DockWin::Image);
        }
        if self.recorder_node.as_deref() == Some(id) {
            self.close_win(DockWin::Recorder);
        }
        if self.spec3d_node.as_deref() == Some(id) {
            self.close_win(DockWin::Spec3D);
        }
        if self.fifth_node.as_deref() == Some(id) {
            self.close_win(DockWin::Fifth);
        }
        if self.interval_buffer_node.as_deref() == Some(id) {
            self.close_win(DockWin::IntervalBuffer);
        }
        if self.scope_node.as_deref() == Some(id) {
            self.close_win(DockWin::Scope);
        }
        self.chart_views.remove(id);
        self.recorder_views.remove(id);
        self.spec3d_views.remove(id);
        self.interval_roll_views.remove(id);
        self.scope_views.remove(id);
        self.script_cat.remove(id);
        self.script_msg.remove(id);
        self.touch_structure();
    }

    /// 屏幕坐标处应打开的右键菜单目标：最上层节点 → 连线 → 空白画布。
    fn menu_target_at(
        &self,
        screen: Pos2,
        geoms: &std::collections::HashMap<String, NodeGeom>,
    ) -> MenuTarget {
        let wp = self.screen_to_world(screen);
        for n in self.project.nodes.iter().rev() {
            if let Some(g) = geoms.get(&n.id) {
                if g.rect.contains(wp) {
                    return MenuTarget::Node(n.id.clone());
                }
            }
        }
        if let Some(cid) = self.hit_link(geoms, screen) {
            return MenuTarget::Link(cid);
        }
        MenuTarget::Canvas
    }

    pub fn canvas_ui(&mut self, ui: &mut egui::Ui) {
        let rect = ui.available_rect_before_wrap();
        self.canvas_rect = rect;
        let canvas_layer = ui.layer_id();
        // 贴靠画布边缘的停靠面板（左 / 右 / 底部）其可拖动分隔条有一半落在画布边缘内侧：
        // 画布交互区在这些边缘让出几像素，避免抢走分隔条的按下事件而误触发框选。
        let edge = 6.0f32;
        let side_docked = |place: DockPlace| {
            DockWin::ALL.iter().any(|w| self.win_visible(*w) && self.tool_place(*w) == place && !self.win_maximized(*w))
        };
        let guard_l = if side_docked(DockPlace::Left) { edge } else { 0.0 };
        let guard_r = if side_docked(DockPlace::Right) { edge } else { 0.0 };
        let guard_b = if side_docked(DockPlace::Bottom) { edge } else { 0.0 };
        let guard = Rect::from_min_max(
            Pos2::new(rect.left() + guard_l, rect.top()),
            Pos2::new(rect.right() - guard_r, rect.bottom() - guard_b),
        );
        let _resp = ui.allocate_rect(guard, Sense::click_and_drag());
        let painter = ui.painter_at(rect);

        // 首次布局或画布尺寸变化（如窗口刚创建时 DPI 适配、拖动窗口边缘、打开停靠窗口）时自动重新取景，
        // 但用户手动平移/缩放后不再打扰其视角。
        let size_changed = (rect.size() - self.view_frame_size).length_sq() > 1.0;
        if self.frame_pending || !self.view_initialized || (size_changed && !self.view_touched) {
            self.frame_all(rect);
        }

        let ctx = ui.ctx().clone();
        let pointer = ui.input(|i| i.pointer.interact_pos());
        let hover_pos_raw = ui.input(|i| i.pointer.hover_pos());
        let primary_down = ui.input(|i| i.pointer.primary_down());
        let primary_pressed = ui.input(|i| i.pointer.primary_pressed());
        let primary_released = ui.input(|i| i.pointer.primary_released());
        let secondary_pressed = ui.input(|i| i.pointer.secondary_pressed());
        let secondary_down = ui.input(|i| i.pointer.secondary_down());
        let secondary_released = ui.input(|i| i.pointer.secondary_released());
        let double_click = ui.input(|i| i.pointer.button_double_clicked(egui::PointerButton::Primary));
        let additive_mod = ui.input(|i| i.modifiers.shift || i.modifiers.ctrl || i.modifiers.command);

        // 指针是否位于画布层（弹层 / 下拉列表 / 右键菜单 / 浮动窗口 / 停靠面板都在各自独立的层）
        let pointer_on_canvas = |p: Pos2| ctx.layer_id_at(p) == Some(canvas_layer);
        let geoms = self.all_geoms();

        // ---- 滚轮 / 触控板缩放：按档位整档切换（以指针为中心）----
        // ① 下拉框 / 菜单 / 窗口打开时指针位于其他层，画布不响应滚动，避免“列表滚动带着画布一起缩放”；
        // ② 只在档位间切换，内部控件与卡片一起整档等比例缩放，不会因小数缩放而逐帧重排跳动。
        let popup_blocking = ctx.memory(|m| m.any_popup_open()) || self.ctx_menu.is_some();
        if let Some(hp) = hover_pos_raw {
            // 指针悬停在分析仪节点的实时图表上时，滚轮用于调节该图表的显示范围（不缩放画布）
            let wp_hover = self.screen_to_world(hp);
            let over_chart = !popup_blocking
                && pointer_on_canvas(hp)
                && self
                    .project
                    .nodes
                    .iter()
                    .rev()
                    .find_map(|n| {
                        let g = geoms.get(&n.id)?;
                        g.rect.contains(wp_hover).then(|| {
                            n.ty == "analyzer"
                                && g.chart_rect
                                    .map(|r| r.contains(wp_hover) && r.width() > 40.0 && r.height() > 30.0)
                                    .unwrap_or(false)
                        })
                    })
                    .unwrap_or(false);
            if over_chart {
                self.zoom_accum = 0.0;
            }
            if rect.contains(hp) && !popup_blocking && pointer_on_canvas(hp) && !over_chart {
                let (scroll_y, zoom_delta) = ui.input(|i| (i.raw_scroll_delta.y, i.zoom_delta()));
                let mut dir = 0i32;
                if (zoom_delta - 1.0).abs() > 0.01 {
                    dir = if zoom_delta > 1.0 { 1 } else { -1 };
                    self.zoom_accum = 0.0;
                } else if scroll_y.abs() > 0.01 {
                    if self.zoom_accum * scroll_y < 0.0 {
                        self.zoom_accum = 0.0;
                    }
                    self.zoom_accum += scroll_y;
                    if self.zoom_accum.abs() >= ZOOM_STEP_PX {
                        dir = if self.zoom_accum > 0.0 { 1 } else { -1 };
                        self.zoom_accum = 0.0;
                    }
                } else {
                    self.zoom_accum *= 0.7;
                    if self.zoom_accum.abs() < 0.5 {
                        self.zoom_accum = 0.0;
                    }
                }
                if dir != 0 {
                    let target = step_zoom_level(self.view_zoom, dir);
                    if (target - self.view_zoom).abs() > 1e-4 {
                        let w = self.screen_to_world(hp);
                        // 以指针为中心缩放；若指针落在某个节点上，缩放后把该节点完整限制回画布内，
                        // 避免放大后节点边缘被画布边界裁掉（屏幕较小或开了侧栏时尤其明显）。
                        let anchor = self
                            .project
                            .nodes
                            .iter()
                            .rev()
                            .find(|n| geoms.get(&n.id).map(|g| g.rect.contains(w)).unwrap_or(false))
                            .map(|n| n.id.clone());
                        let mut pan = hp - rect.min - w.to_vec2() * target;
                        if let Some(id) = &anchor {
                            pan = self.clamp_pan_for_node(pan, id, target);
                        }
                        self.view_zoom = target;
                        self.view_pan = pan;
                        self.view_touched = true;
                    }
                }
            }
        } else {
            self.zoom_accum = 0.0;
        }
        let hover_pos = hover_pos_raw.filter(|p| {
            pointer_on_canvas(*p) && !secondary_down && self.drag_is_none()
        });
        let world_pointer = pointer.map(|p| self.screen_to_world(p));

        // 右键菜单打开时，点击菜单内部交给浮层控件处理，不穿透到画布
        let over_ctx_menu = self.ctx_menu.is_some()
            && pointer.map(|p| self.ctx_menu_rect.contains(p)).unwrap_or(false);
        let pointer_blocked = over_ctx_menu
            || pointer.map(|p| !pointer_on_canvas(p)).unwrap_or(false);

        // ---- 右键：拖动平移画布；未移动的右键单点在松开时打开菜单 ----
        if secondary_pressed && !pointer_blocked {
            if let Some(mp) = pointer {
                if guard.contains(mp) {
                    self.right_press = Some(RightPress {
                        start: mp,
                        start_pan: self.view_pan,
                        moved: false,
                    });
                }
            }
        }
        if secondary_down {
            if let (Some(rp), Some(mp)) = (self.right_press.as_ref(), pointer) {
                let d = mp - rp.start;
                let moved = rp.moved || d.length() > 5.0;
                let start_pan = rp.start_pan;
                if let Some(rp) = self.right_press.as_mut() {
                    rp.moved = moved;
                }
                if moved {
                    let new_pan = self.clamp_pan_to_graph(start_pan + d);
                    if new_pan != self.view_pan {
                        self.view_pan = new_pan;
                        self.view_touched = true;
                    }
                }
            }
        }
        if secondary_released {
            if let Some(rp) = self.right_press.take() {
                if !rp.moved && rect.contains(rp.start) {
                    let target = self.menu_target_at(rp.start, &geoms);
                    self.open_ctx_menu(CtxMenu { pos: rp.start, target });
                }
            }
        }

        // ---- 左键按下：端口连线 / 节点选择与拖动 / 连线选择 / 空白框选 ----
        if primary_pressed && !pointer_blocked {
            if let Some(mp) = pointer {
                if guard.contains(mp) {
                    if let Some((node, port, is_out)) = self.hit_port_near(&geoms, mp, 11.0) {
                        self.drag = Drag::Link {
                            node,
                            port,
                            from_output: is_out,
                        };
                        self.pending_single_select = None;
                    } else if let Some(wp) = world_pointer {
                        let hit_node = self
                            .project
                            .nodes
                            .iter()
                            .rev()
                            .find(|n| geoms.get(&n.id).map(|g| g.rect.contains(wp)).unwrap_or(false))
                            .map(|n| n.id.clone());
                        if let Some(id) = hit_node {
                            if additive_mod {
                                if let Some(pos) = self.selected_nodes.iter().position(|x| x == &id) {
                                    self.selected_nodes.remove(pos);
                                } else {
                                    self.selected_nodes.push(id.clone());
                                }
                                self.pending_single_select = None;
                            } else if self.selected_nodes.contains(&id) {
                                // 已选中的节点保持多选，松开时若未拖动再收敛为单选
                                self.pending_single_select = if self.selected_nodes.len() > 1 {
                                    Some(id.clone())
                                } else {
                                    None
                                };
                            } else {
                                self.selected_nodes = vec![id.clone()];
                                self.pending_single_select = None;
                            }
                            self.selected_conn = None;
                            // 置顶显示
                            if let Some(pos) = self.project.nodes.iter().position(|n| n.id == id) {
                                let n = self.project.nodes.remove(pos);
                                self.project.nodes.push(n);
                            }
                            // 只有拖动标题栏才移动节点（移动全部选中节点）；卡片主体留给内嵌参数控件交互
                            let header_hit = self
                                .node_by_id(&id)
                                .map(|n| {
                                    let top = self.world_to_screen(Pos2::new(n.x as f32, n.y as f32)).y;
                                    mp.y <= top + HEADER_H * self.view_zoom + 2.0
                                })
                                .unwrap_or(false);
                            if header_hit && self.selected_nodes.contains(&id) {
                                self.pending_single_select = None;
                                let origins = self
                                    .selected_nodes
                                    .iter()
                                    .filter_map(|sid| {
                                        self.node_by_id(sid).map(|n| (sid.clone(), n.x, n.y))
                                    })
                                    .collect();
                                self.drag = Drag::Node {
                                    press_world: wp,
                                    origins,
                                };
                            } else {
                                self.drag = Drag::None;
                            }
                        } else if let Some(cid) = self.hit_link(&geoms, mp) {
                            self.selected_conn = Some(cid);
                            self.selected_nodes.clear();
                            self.pending_single_select = None;
                            self.drag = Drag::None;
                        } else {
                            // 空白处：左键拖动框选（Shift / Ctrl 累加）
                            if !additive_mod {
                                self.selected_nodes.clear();
                                self.selected_conn = None;
                            }
                            self.pending_single_select = None;
                            self.drag = Drag::Marquee {
                                start: wp,
                                current: wp,
                                additive: additive_mod,
                            };
                        }
                    }
                }
            }
        }

        // ---- 双击频谱输出节点：打开频谱放大窗（双击参数控件区不触发）----
        if double_click && !pointer_blocked {
            if let (Some(mp), Some(wp)) = (pointer, world_pointer) {
                if guard.contains(mp) {
                    let hit = self.project.nodes.iter().rev().find_map(|n| {
                        let g = geoms.get(&n.id)?;
                        if (n.ty == "analyzer" || n.ty == "melody_editor" || n.ty == "track_editor" || n.ty == "radio_image_decoder"
                            || n.ty == "recorder" || n.ty == "spectrogram3d" || n.ty == "fifth_circle" || n.ty == "interval_buffer" || n.ty == "oscilloscope") && g.rect.contains(wp) {
                            Some((n.id.clone(), n.ty.clone(), g.params_rect))
                        } else {
                            None
                        }
                    });
                    if let Some((id, ty, prect)) = hit {
                        if !prect.contains(wp) {
                            self.selected_nodes = vec![id.clone()];
                            self.selected_conn = None;
                            self.drag = Drag::None;
                            match ty.as_str() {
                                "melody_editor" => self.open_editor_win(DockWin::Melody, id.clone()),
                                "track_editor" => self.open_editor_win(DockWin::Track, id.clone()),
                                "radio_image_decoder" => self.open_editor_win(DockWin::Image, id.clone()),
                                "recorder" => self.open_editor_win(DockWin::Recorder, id.clone()),
                                "spectrogram3d" => self.open_editor_win(DockWin::Spec3D, id.clone()),
                                "fifth_circle" => self.open_editor_win(DockWin::Fifth, id.clone()),
                                "interval_buffer" => self.open_editor_win(DockWin::IntervalBuffer, id.clone()),
                                "oscilloscope" => self.open_editor_win(DockWin::Scope, id.clone()),
                                _ => self.open_spectrum_zoom(&id),
                            }
                        }
                    } else if matches!(self.menu_target_at(mp, &geoms), MenuTarget::Canvas) {
                        // 双击画布空白处：适应画布，把全部节点重新完整显示在画布内（等价于右键菜单「适应画布」）
                        self.drag = Drag::None;
                        self.pending_single_select = None;
                        self.frame_all(rect);
                        self.toast("已适应画布：全部节点重新完整显示");
                    }
                }
            }
        }

        // ---- 拖动中 ----
        if primary_down {
            if let (Some(mp), Some(wp)) = (pointer, world_pointer) {
                let _ = mp;
                match self.drag.clone() {
                    Drag::Node { press_world, origins } => {
                        // 画布为无限工作区：节点可自由拖出当前可视范围（需要时双击空白 / 右键「适应画布」找回），
                        // 不再把节点强行限制在画布内（高倍缩放或大节点时限制会让人拖不动）。
                        let delta = wp - press_world;
                        if delta != Vec2::ZERO {
                            for (id, x0, y0) in &origins {
                                if let Some(n) = self.node_by_id_mut(id) {
                                    n.x = x0 + delta.x as f64;
                                    n.y = y0 + delta.y as f64;
                                }
                            }
                            self.saved = false;
                        }
                    }
                    Drag::Marquee { start, additive, .. } => {
                        self.drag = Drag::Marquee {
                            start,
                            current: wp,
                            additive,
                        };
                    }
                    _ => {}
                }
            }
        }

        // ---- 松开：完成连线 / 框选 / 收敛单选 ----
        if primary_released {
            let pending_single = self.pending_single_select.take();
            let drag = std::mem::take(&mut self.drag);
            match drag {
                Drag::Link { node, port, from_output } => {
                    if let Some(mp) = pointer {
                        let g2 = self.all_geoms();
                        if let Some((tnode, tport, _tout)) = self.hit_port_near(&g2, mp, 16.0) {
                            if tnode != node {
                                if from_output {
                                    self.connect(&node, &port, &tnode, &tport);
                                } else {
                                    self.connect(&tnode, &tport, &node, &port);
                                }
                            }
                        }
                    }
                }
                Drag::Marquee { start, current, additive } => {
                    let r = Rect::from_two_pos(start, current);
                    let min_span = 3.0 / self.view_zoom.max(0.2);
                    if r.width() > min_span || r.height() > min_span {
                        let g2 = self.all_geoms();
                        let mut ids: Vec<String> = Vec::new();
                        for n in &self.project.nodes {
                            if let Some(g) = g2.get(&n.id) {
                                if r.intersects(g.rect) {
                                    ids.push(n.id.clone());
                                }
                            }
                        }
                        if additive {
                            for id in ids {
                                if !self.selected_nodes.contains(&id) {
                                    self.selected_nodes.push(id);
                                }
                            }
                        } else {
                            self.selected_nodes = ids;
                        }
                        self.selected_conn = None;
                        if !self.selected_nodes.is_empty() {
                            self.log(
                                LogLevel::Info,
                                format!("已框选 {} 个节点", self.selected_nodes.len()),
                            );
                        }
                    }
                }
                Drag::None => {
                    if let Some(id) = pending_single {
                        if self.selected_nodes.contains(&id) {
                            self.selected_nodes = vec![id];
                        }
                    }
                }
                _ => {}
            }
        }

        // =========================== 绘制 ===========================
        let zoom = self.view_zoom;
        painter.rect_filled(rect, Rounding::ZERO, CANVAS);

        // 稀疏网格（世界锚定；用线段代替上千个圆点，形状数量大幅下降）
        let mut step = 40.0 * zoom;
        while step < 26.0 {
            step *= 2.0;
        }
        let ox = self.view_pan.x.rem_euclid(step);
        let oy = self.view_pan.y.rem_euclid(step);
        let mut gx = rect.left() + ox;
        while gx < rect.right() {
            painter.line_segment(
                [Pos2::new(gx, rect.top()), Pos2::new(gx, rect.bottom())],
                Stroke::new(1.0_f32, GRID),
            );
            gx += step;
        }
        let mut gy = rect.top() + oy;
        while gy < rect.bottom() {
            painter.line_segment(
                [Pos2::new(rect.left(), gy), Pos2::new(rect.right(), gy)],
                Stroke::new(1.0_f32, GRID),
            );
            gy += step;
        }

        // 拖动后节点位置已更新，重新取几何用于绘制
        let geoms = self.all_geoms();
        let running = self.is_running();

        // 指针命中的最上层节点索引（节点数组顺序即由下到上的绘制顺序）
        let hover_idx: Option<usize> = hover_pos.and_then(|hp| {
            let wp = self.screen_to_world(hp);
            (0..self.project.nodes.len()).rev().find(|&i| {
                let id = &self.project.nodes[i].id;
                geoms.get(id).map(|gw| gw.rect.contains(wp)).unwrap_or(false)
            })
        });

        // 连线：平滑三次贝塞尔曲线（自适应细分，弯曲处无折线感）；选中 / 悬停加亮
        let mut link_hover: Option<String> = None;
        if let Some(hp) = hover_pos {
            if self.drag_is_none() && self.ctx_menu.is_none() && hover_idx.is_none() {
                link_hover = self.hit_link(&geoms, hp);
            }
        }
        for c in &self.project.connections {
            let Some((p0, c1, c2, p1)) =
                self.link_points((&c.from.node, &c.from.port), (&c.to.node, &c.to.port), &geoms)
            else {
                continue;
            };
            let col = self.link_color(c, &geoms);
            let selected = self.selected_conn.as_deref() == Some(c.id.as_str());
            let hovered = link_hover.as_deref() == Some(c.id.as_str());
            if selected {
                painter.add(Shape::CubicBezier(
                    egui::epaint::CubicBezierShape::from_points_stroke(
                        [p0, c1, c2, p1],
                        false,
                        Color32::TRANSPARENT,
                        Stroke::new(4.5_f32, alpha(col, 38)),
                    ),
                ));
            }
            let width: f32 = if selected { 2.3 } else if hovered { 2.1 } else { 1.6 };
            let stroke_col = if selected {
                mix(col, Color32::WHITE, 0.30)
            } else if hovered {
                mix(col, Color32::WHITE, 0.15)
            } else {
                alpha(col, 200)
            };
            painter.add(Shape::CubicBezier(
                egui::epaint::CubicBezierShape::from_points_stroke(
                    [p0, c1, c2, p1],
                    false,
                    Color32::TRANSPARENT,
                    Stroke::new(width, stroke_col),
                ),
            ));
        }

        // 节点卡片（扁平风格：无阴影；标题栏、类别色调与状态描边承担提示）
        // 按节点数组顺序（由下到上）逐个绘制「卡片 → 整卡交互遮挡层 → 节点内嵌控件/图表」，
        // 使上层节点的卡片与控件完整盖住下层节点。
        let z = zoom;
        for idx in 0..self.project.nodes.len() {
            let node = self.project.nodes[idx].clone();
            let Some(gw) = geoms.get(&node.id) else { continue };
            let g = self.screen_geom(gw);
            let selected = self.selected_nodes.iter().any(|s| s == &node.id);
            let hovered = hover_idx == Some(idx) && self.drag_is_none();
            let active = self.analysis.nodes.get(&node.id).map(|n| n.active).unwrap_or(true);
            let error = self
                .analysis
                .nodes
                .get(&node.id)
                .and_then(|n| n.error.clone())
                .or_else(|| self.tel.node_errors.get(&node.id).cloned());
            let cat = self.node_category(&node);
            let cat_col = category_color(&cat);
            let title = self.node_title(&node);
            let dim: f32 = if !active { 0.42 } else if node.bypassed { 0.68 } else { 1.0 };
            // 节点卡片边框恢复圆角；内部容器保持直角并贴齐卡片左右边缘（一整张卡片、内容分区）
            let rounding = Rounding::same(7.0);

            // 主体
            let body = if selected {
                Color32::from_rgb(32, 37, 46)
            } else if hovered {
                Color32::from_rgb(30, 34, 43)
            } else {
                Color32::from_rgb(25, 29, 37)
            };
            painter.rect_filled(g.rect, rounding, body);

            // 标题栏（轻微类别色调，上方两角随卡片圆角）
            let header = Rect::from_min_size(g.rect.min, Vec2::new(g.rect.width(), HEADER_H * z));
            let header_fill = mix(body, cat_col, if selected { 0.15 } else { 0.08 });
            let header_rounding = Rounding {
                nw: rounding.nw,
                ne: rounding.ne,
                sw: 0.0,
                se: 0.0,
            };
            painter.rect_filled(header, header_rounding, header_fill);

            // 内部内容容器（参数区 + 图表区共用）：直角、左右贴齐卡片边缘（无外边距），
            // 上下用细分隔线分区，形成「一张卡片、内容分割」而不是卡片套卡片。
            if g.body_rect.height() > 2.0 && g.body_rect.width() > 4.0 {
                painter.rect_filled(g.body_rect, Rounding::ZERO, Color32::from_rgb(16, 19, 25));
                let sep = Stroke::new(1.0_f32, BORDER);
                painter.line_segment(
                    [
                        Pos2::new(g.rect.left(), g.body_rect.top()),
                        Pos2::new(g.rect.right(), g.body_rect.top()),
                    ],
                    sep,
                );
                painter.line_segment(
                    [
                        Pos2::new(g.rect.left(), g.body_rect.bottom()),
                        Pos2::new(g.rect.right(), g.body_rect.bottom()),
                    ],
                    sep,
                );
            }

            // 边框 / 选中 / 错误
            let border = if selected {
                Stroke::new((1.8 * z).max(1.1), ACCENT)
            } else if error.is_some() {
                Stroke::new((1.4 * z).max(1.0), RED)
            } else if hovered {
                Stroke::new(1.0_f32, mix(BORDER, cat_col, 0.45))
            } else {
                Stroke::new(1.0_f32, BORDER)
            };
            painter.rect_stroke(g.rect, rounding, border);

            // 标题（裁剪在标题栏内）：为「打开窗口」快捷按钮与状态标记预留右侧空间
            let has_view_btn = title_view_button(&node.ty).is_some();
            let right_reserve = if has_view_btn {
                if node.bypassed || error.is_some() { 128.0 } else { 70.0 }
            } else if node.bypassed || error.is_some() {
                50.0
            } else {
                10.0
            };
            let clip = Rect::from_min_max(
                Pos2::new(g.rect.left() + 12.0 * z, g.rect.top()),
                Pos2::new(g.rect.right() - right_reserve * z, g.rect.top() + HEADER_H * z),
            );
            painter.with_clip_rect(clip).text(
                Pos2::new(g.rect.left() + 13.0 * z, g.rect.top() + HEADER_H * z * 0.5),
                Align2::LEFT_CENTER,
                title,
                egui::FontId::proportional((13.5 * z).clamp(8.0, 17.0)),
                alpha(if node.bypassed { TEXT_DIM } else { TEXT }, (255.0 * dim.max(0.5)) as u8),
            );

            // 右上角状态：旁路文字 / 错误圆点（有「打开窗口」按钮时左移避让）
            let status_y = g.rect.top() + HEADER_H * z * 0.5;
            let status_right = g.rect.right() - if has_view_btn { 70.0 * z } else { 0.0 };
            if node.bypassed {
                painter.text(
                    Pos2::new(status_right - 10.0 * z, status_y),
                    Align2::RIGHT_CENTER,
                    "旁路",
                    egui::FontId::proportional((10.5 * z).clamp(7.5, 12.5)),
                    AMBER,
                );
            } else if error.is_some() {
                painter.circle_filled(Pos2::new(status_right - 14.0 * z, status_y), 3.2 * z, RED);
            }

            // 端口与标签：顶部端口区的数据输入显示端口名；参数行前的调制输入端口与参数标签同行，不再另画名称
            for (i, p) in g.inputs.iter().take(g.block_inputs).enumerate() {
                cp_label(&painter, &g, i, &p.label, true, z);
                draw_port(&painter, p, dim, z);
            }
            for p in g.inputs.iter().skip(g.block_inputs) {
                draw_port(&painter, p, dim, z);
            }
            for (i, p) in g.outputs.iter().enumerate() {
                cp_label(&painter, &g, i, &p.label, false, z);
                draw_port(&painter, p, dim, z);
            }

            // 底部细电平条
            let meter_h = METER_H * z;
            let track = Rect::from_min_max(
                Pos2::new(g.rect.left() + BODY_PAD * z, g.rect.bottom() - 10.0 * z),
                Pos2::new(g.rect.right() - BODY_PAD * z, g.rect.bottom() - 10.0 * z + meter_h),
            );
            let meter_r = Rounding::same((meter_h * 0.5).min(2.5));
            painter.rect_filled(track, meter_r, Color32::from_rgb(20, 24, 31));
            if running {
                let (_rms, peak) = self.smooth.get(&node.id).copied().unwrap_or((-120.0, -120.0));
                let t = ((peak + 60.0) / 60.0).clamp(0.0, 1.0);
                if t > 0.003 {
                    let fill = Rect::from_min_size(track.min, Vec2::new(track.width() * t, meter_h));
                    painter.rect_filled(fill, meter_r, level_color(peak));
                }
            }

            // 整卡登记一个交互遮挡层：在「本节点控件」之前注册（本节点控件仍优先命中），
            // 但晚于下层节点的控件注册，因此上层卡片会挡住下层节点控件的点击与悬停。
            let _ = ui.interact(
                g.rect,
                ui.id().with(("sg_node_card", node.id.as_str())),
                Sense::click(),
            );

            // 节点内嵌参数控件与实时图表：紧随本卡片绘制，处于同一遮挡顺序中
            self.node_body(ui, idx, &node, &g);

            // 标题栏「打开窗口」快捷按钮：在遮挡层之后注册交互，保证优先命中
            if let Some(win) = title_view_button(&node.ty) {
                let bw = 56.0 * z;
                let bh = (HEADER_H - 6.0) * z;
                let btn = Rect::from_min_max(
                    Pos2::new(g.rect.right() - 8.0 * z - bw, g.rect.top() + 3.0 * z),
                    Pos2::new(g.rect.right() - 8.0 * z, g.rect.top() + 3.0 * z + bh),
                );
                let r = ui.interact(
                    btn,
                    ui.id().with(("sg_node_open_view", node.id.as_str())),
                    Sense::click(),
                );
                let bg = if r.hovered() { mix(PANEL_HI2, ACCENT, 0.30) } else { PANEL_HI2 };
                painter.rect_filled(btn, Rounding::same(3.0 * z), bg);
                painter.rect_stroke(
                    btn,
                    Rounding::same(3.0 * z),
                    Stroke::new(1.0_f32, alpha(ACCENT, if r.hovered() { 230 } else { 130 })),
                );
                painter.text(
                    btn.center(),
                    Align2::CENTER_CENTER,
                    "打开窗口",
                    egui::FontId::proportional((9.5 * z).clamp(7.0, 11.5)),
                    if r.hovered() { TEXT } else { ACCENT },
                );
                if r.clicked() {
                    self.open_editor_win(win, node.id.clone());
                }
            }
        }

        // ---- 框选预览 ----
        if let Drag::Marquee { start, current, .. } = self.drag.clone() {
            let a = self.world_to_screen(start);
            let b = self.world_to_screen(current);
            let mr = Rect::from_two_pos(a, b);
            if mr.width() > 1.0 || mr.height() > 1.0 {
                painter.rect_filled(mr, Rounding::same(3.0), alpha(ACCENT, 28));
                painter.rect_stroke(mr, Rounding::same(3.0), Stroke::new(1.2_f32, ACCENT));
            }
        }

        // ---- 拖线预览 ----
        if let Drag::Link { node, port, from_output } = self.drag.clone() {
            if let (Some(mp), Some(g)) = (pointer, geoms.get(&node)) {
                let anchor = if from_output {
                    g.outputs.iter().find(|p| p.id == port).map(|p| p.pos)
                } else {
                    g.inputs.iter().find(|p| p.id == port).map(|p| p.pos)
                };
                if let Some(a) = anchor {
                    let pa = self.world_to_screen(a);
                    let (p0, p1) = if from_output { (pa, mp) } else { (mp, pa) };
                    let (c1, c2) = bezier_controls(p0, p1, zoom);
                    let col = g
                        .outputs
                        .iter()
                        .find(|p| p.id == port)
                        .map(|p| p.color)
                        .unwrap_or_else(|| port_color_palette("stream"));
                    painter.add(Shape::CubicBezier(
                        egui::epaint::CubicBezierShape::from_points_stroke(
                            [p0, c1, c2, p1],
                            false,
                            Color32::TRANSPARENT,
                            Stroke::new(2.0_f32, alpha(col, 220)),
                        ),
                    ));
                    // 高亮最近的兼容落点
                    if let Some((tn, tp, _)) = self.hit_port_near(&geoms, mp, 16.0) {
                        if let Some(tg) = geoms.get(&tn) {
                            let list = if from_output { &tg.inputs } else { &tg.outputs };
                            if let Some(pp) = list.iter().find(|p| p.id == tp) {
                                let sp = self.world_to_screen(pp.pos);
                                painter.circle_stroke(sp, 9.0 * zoom, Stroke::new(2.0_f32, mix(pp.color, Color32::WHITE, 0.4)));
                            }
                        }
                    } else {
                        painter.circle_filled(mp, 4.0, alpha(col, 220));
                    }
                }
            }
        }

        // ---- 空画布提示 ----
        if self.project.nodes.is_empty() {
            painter.text(
                rect.center() - Vec2::new(0.0, 16.0),
                Align2::CENTER_CENTER,
                "画布为空",
                egui::FontId::proportional(20.0),
                TEXT_DIM,
            );
            painter.text(
                rect.center() + Vec2::new(0.0, 14.0),
                Align2::CENTER_CENTER,
                "在画布空白处点击右键 → 添加节点；或从「文件 → 载入示例」载入一条实时处理链",
                egui::FontId::proportional(13.0),
                MUTED,
            );
        }

        // ---- 停止 / 暂停时的顶部操作提示 ----
        if (!running || self.is_paused()) && !self.project.nodes.is_empty() {
            let paused = self.is_paused();
            let (text, col) = if paused {
                (
                    "已暂停 · 按空格或「▶ 开始」从暂停处继续；「↺ 复位」回到起点并保持暂停",
                    AMBER,
                )
            } else if self.analysis.ok {
                ("已停止 · 点击「▶ 开始」或按空格开始实时处理", ACCENT)
            } else {
                ("图存在错误 · 修正后点击「▶ 开始」", RED)
            };
            let galley = painter.layout_no_wrap(text.to_string(), egui::FontId::proportional(12.5), col);
            let size = galley.size() + Vec2::new(26.0, 12.0);
            let r = Rect::from_min_size(Pos2::new(rect.center().x - size.x * 0.5, rect.top() + 12.0), size);
            painter.rect_filled(r, Rounding::same(16.0), alpha(Color32::from_rgb(20, 24, 32), 235));
            painter.rect_stroke(r, Rounding::same(16.0), Stroke::new(1.0_f32, alpha(col, 120)));
            painter.galley(r.center() - galley.size() * 0.5, galley, col);
        }

        // ---- 右键菜单 ----
        if let Some(menu) = self.ctx_menu.clone() {
            let mut action: Option<CtxAction> = None;
            let menu_world = self.screen_to_world(menu.pos);
            let node_info = match &menu.target {
                MenuTarget::Node(id) => Some((
                    id.clone(),
                    self.analysis.nodes.get(id).map(|n| n.bypassable).unwrap_or(false),
                    self.node_by_id(id).map(|n| n.bypassed).unwrap_or(false),
                    self.node_by_id(id).map(|n| n.ty == "script").unwrap_or(false),
                    self.node_by_id(id).map(|n| n.ty == "analyzer").unwrap_or(false),
                    self.node_by_id(id).map(|n| n.ty == "melody_editor").unwrap_or(false),
                    self.node_by_id(id).map(|n| n.ty == "track_editor").unwrap_or(false),
                    self.node_by_id(id).map(|n| n.ty == "radio_image_decoder").unwrap_or(false),
                    self.node_by_id(id).map(|n| n.ty == "recorder").unwrap_or(false),
                    self.node_by_id(id).map(|n| n.ty == "spectrogram3d").unwrap_or(false),
                    self.node_by_id(id).map(|n| n.ty == "fifth_circle").unwrap_or(false),
                    self.node_by_id(id).map(|n| n.ty == "interval_buffer").unwrap_or(false),
                    self.node_by_id(id).map(|n| n.ty == "oscilloscope").unwrap_or(false),
                )),
                _ => None,
            };
            let mut search = self.catalog_search.clone();
            let mut top = self.catalog_top.min(taxonomy::TOP_GROUPS.len().saturating_sub(1));
            // 菜单变宽后做屏幕边缘保护，避免右侧 / 底部点击时菜单被裁掉
            let scr = ui.ctx().screen_rect();
            let (mw, mh) = if matches!(menu.target, MenuTarget::Canvas) {
                (440.0, 520.0)
            } else {
                (220.0, 180.0)
            };
            let mpos = Pos2::new(
                menu.pos.x.clamp(scr.left() + 6.0, (scr.right() - mw).max(scr.left() + 6.0)),
                menu.pos.y.clamp(scr.top() + 6.0, (scr.bottom() - mh).max(scr.top() + 6.0)),
            );
            let area = egui::Area::new(egui::Id::new(("sg_ctx_menu", self.ctx_menu_serial)))
                .order(egui::Order::Foreground)
                .fixed_pos(mpos)
                .show(ui.ctx(), |ui| {
                    egui::Frame::popup(ui.style())
                        .fill(PANEL_HI)
                        .stroke(Stroke::new(1.0_f32, BORDER))
                        .rounding(Rounding::same(9.0))
                        .inner_margin(egui::Margin::same(8.0))
                        .show(ui, |ui| match &menu.target {
                            MenuTarget::Node(_) => {
                                ui.set_min_width(196.0);
                                ui.spacing_mut().button_padding = Vec2::new(8.0, 6.0);
                                if let Some((id, bypassable, bypassed, is_script, is_analyzer, is_melody, is_track, is_image, is_recorder, is_spec3d, is_fifth, is_interval_buffer, is_scope)) = &node_info {
                                    if *is_analyzer {
                                        if menu_item(ui, "在频谱放大窗中查看") {
                                            action = Some(CtxAction::OpenSpectrum(id.clone()));
                                        }
                                        ui.separator();
                                    }
                                    if *is_script && menu_item(ui, "编辑脚本（编译 / 信任）…") {
                                        action = Some(CtxAction::OpenScript(id.clone()));
                                    }
                                    if *is_melody && menu_item(ui, "编辑音程（钢琴卷帘）…") {
                                        action = Some(CtxAction::OpenMelody(id.clone()));
                                    }
                                    if *is_track && menu_item(ui, "编辑音轨（多轨时间轴）…") {
                                        action = Some(CtxAction::OpenTrack(id.clone()));
                                    }
                                    if *is_image && menu_item(ui, "查看无线传输解码图像…") {
                                        action = Some(CtxAction::OpenImage(id.clone()));
                                    }
                                    if *is_recorder && menu_item(ui, "查看长时波形记录（时域 / 瀑布）…") {
                                        action = Some(CtxAction::OpenRecorder(id.clone()));
                                    }
                                    if *is_spec3d && menu_item(ui, "查看 3D 时域频谱图…") {
                                        action = Some(CtxAction::OpenSpec3D(id.clone()));
                                    }
                                    if *is_fifth && menu_item(ui, "查看五度图…") {
                                        action = Some(CtxAction::OpenFifth(id.clone()));
                                    }
                                    if *is_interval_buffer && menu_item(ui, "查看音程缓存器…") {
                                        action = Some(CtxAction::OpenIntervalBuffer(id.clone()));
                                    }
                                    if *is_scope && menu_item(ui, "查看示波器…") {
                                        action = Some(CtxAction::OpenScope(id.clone()));
                                    }
                                    if *bypassable && menu_item(ui, if *bypassed { "取消旁路" } else { "旁路（直通）" }) {
                                        action = Some(CtxAction::ToggleBypass(id.clone()));
                                    }
                                    if menu_item(ui, "删除节点") {
                                        action = Some(CtxAction::DeleteNode(id.clone()));
                                    }
                                }
                            }
                            MenuTarget::Link(cid) => {
                                ui.set_min_width(168.0);
                                ui.spacing_mut().button_padding = Vec2::new(8.0, 6.0);
                                if menu_item(ui, "删除连线") {
                                    action = Some(CtxAction::DeleteLink(cid.clone()));
                                }
                            }
                            MenuTarget::Canvas => {
                                ui.set_max_width(420.0);
                                ui.horizontal(|ui| {
                                    ui.label(egui::RichText::new("添加节点").size(13.0).strong().color(TEXT));
                                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                        if menu_item(ui, "适应画布") {
                                            action = Some(CtxAction::FrameAll);
                                        }
                                    });
                                });
                                ui.add_space(3.0);
                                ui.add(
                                    egui::TextEdit::singleline(&mut search)
                                        .hint_text(egui::RichText::new("搜索节点 / 类型 / 说明…").color(MUTED))
                                        .desired_width(400.0),
                                );
                                ui.add_space(5.0);
                                let mut q = search.trim().to_lowercase();
                                // 左右双栏：左侧为一级类别，右侧为该类别的二级分类与节点卡片
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = 8.0;
                                    ui.vertical(|ui| {
                                        ui.set_min_width(96.0);
                                        ui.set_max_width(96.0);
                                        ui.label(egui::RichText::new("类别").size(10.5).color(MUTED));
                                        ui.add_space(2.0);
                                        for (i, g) in taxonomy::TOP_GROUPS.iter().enumerate() {
                                            if category_button(ui, g.label, top == i, g.color, 92.0) {
                                                top = i;
                                                search.clear();
                                                q.clear();
                                            }
                                        }
                                    });
                                    ui.separator();
                                    ui.vertical(|ui| {
                                        ui.set_width(296.0);
                                        if q.is_empty() {
                                    // 二级：该大类下的二级分类，节点可出现在多个二级分类中
                                    let group = &taxonomy::TOP_GROUPS[top];
                                    ui.label(egui::RichText::new(group.label).size(12.0).strong().color(group.color));
                                    egui::ScrollArea::vertical()
                                        .max_height(430.0)
                                        .auto_shrink([true, true])
                                        .show(ui, |ui| {
                                            ui.set_width(284.0);
                                            for sub in group.subcats {
                                                ui.add_space(2.0);
                                                ui.label(egui::RichText::new(sub.label).size(10.5).color(group.color));
                                                ui.add_space(1.0);
                                                for e in sub.entries {
                                                    let Some(def) = catalog::node_def(e.ty) else { continue };
                                                    let title = if e.label.is_empty() { def.name.clone() } else { e.label.to_string() };
                                                    let sub_txt = format!("{} · {} 个参数", def.ty, def.params.len());
                                                    let desc = if e.desc.is_empty() { def.desc.clone() } else { e.desc.to_string() };
                                                    let resp = widgets::catalog_card(
                                                        ui,
                                                        &title,
                                                        &sub_txt,
                                                        group.color,
                                                        34.0,
                                                    );
                                                    if resp.on_hover_text(desc).clicked() {
                                                        action = Some(CtxAction::AddNode {
                                                            ty: def.ty.clone(),
                                                            preset: e.preset.map(|(k, v)| (k.to_string(), v.to_string())),
                                                            label: if e.label.is_empty() { None } else { Some(e.label.to_string()) },
                                                            at: menu_world,
                                                        });
                                                    }
                                                }
                                                ui.add_space(4.0);
                                            }
                                            if let Some(sc) = group.script_cat {
                                                ui.add_space(2.0);
                                                ui.label(egui::RichText::new("Python 脚本").size(10.5).color(group.color));
                                                ui.add_space(1.0);
                                                let label = taxonomy::script_label(sc);
                                                if widgets::catalog_card(ui, label, "自定义 Python 函数编译为节点", group.color, 34.0).clicked() {
                                                    action = Some(CtxAction::AddScript(sc.to_string(), menu_world));
                                                }
                                            }
                                        });
                                } else {
                                    ui.label(egui::RichText::new("搜索结果").size(12.0).strong().color(TEXT));
                                    // 搜索：跨大类列出匹配条目（同一节点 + 同一预设只出现一次）
                                    let mut shown: Vec<String> = Vec::new();
                                    egui::ScrollArea::vertical()
                                        .max_height(430.0)
                                        .auto_shrink([true, true])
                                        .show(ui, |ui| {
                                            ui.set_width(284.0);
                                            for g in taxonomy::TOP_GROUPS.iter() {
                                                let mut header_shown = false;
                                                for sub in g.subcats {
                                                    for e in sub.entries {
                                                        let key = format!("{}|{}", e.ty, e.label);
                                                        if shown.iter().any(|x| x == &key) {
                                                            continue;
                                                        }
                                                        let Some(def) = catalog::node_def(e.ty) else { continue };
                                                        let title = if e.label.is_empty() { def.name.clone() } else { e.label.to_string() };
                                                        let desc = if e.desc.is_empty() { def.desc.clone() } else { e.desc.to_string() };
                                                        if !(title.to_lowercase().contains(&q)
                                                            || def.name.to_lowercase().contains(&q)
                                                            || def.ty.to_lowercase().contains(&q)
                                                            || def.desc.to_lowercase().contains(&q)
                                                            || desc.to_lowercase().contains(&q))
                                                        {
                                                            continue;
                                                        }
                                                        shown.push(key);
                                                        if !header_shown {
                                                            ui.add_space(2.0);
                                                            ui.label(egui::RichText::new(g.label).size(10.5).color(g.color));
                                                            header_shown = true;
                                                        }
                                                        let sub_txt = format!("{} · {} 个参数", def.ty, def.params.len());
                                                        let resp = widgets::catalog_card(ui, &title, &sub_txt, g.color, 34.0);
                                                        if resp.on_hover_text(desc).clicked() {
                                                            action = Some(CtxAction::AddNode {
                                                                ty: def.ty.clone(),
                                                                preset: e.preset.map(|(k, v)| (k.to_string(), v.to_string())),
                                                                label: if e.label.is_empty() { None } else { Some(e.label.to_string()) },
                                                                at: menu_world,
                                                            });
                                                        }
                                                    }
                                                }
                                            }
                                            let script_hit = q.contains("python") || q.contains("脚本") || q.contains("script");
                                            if script_hit {
                                                for g in taxonomy::TOP_GROUPS.iter() {
                                                    if let Some(sc) = g.script_cat {
                                                        let label = taxonomy::script_label(sc);
                                                        if widgets::catalog_card(ui, label, "自定义 Python 函数编译为节点", g.color, 34.0).clicked() {
                                                            action = Some(CtxAction::AddScript(sc.to_string(), menu_world));
                                                        }
                                                    }
                                                }
                                            }
                                            if shown.is_empty() && !script_hit {
                                                ui.add_space(6.0);
                                                ui.label(egui::RichText::new("没有匹配的节点").size(11.5).color(MUTED));
                                            }
                                        });
                                        }
                                    });
                                });
                            }
                        });
                });
            let menu_rect = area.response.rect;
            self.ctx_menu_rect = menu_rect;
            if search != self.catalog_search {
                self.catalog_search = search;
            }
            if top != self.catalog_top {
                self.catalog_top = top;
            }
            if let Some(a) = action {
                self.ctx_menu = None;
                match a {
                    CtxAction::ToggleBypass(id) => {
                        if let Some(n) = self.node_by_id_mut(&id) {
                            n.bypassed = !n.bypassed;
                        }
                        self.touch_structure();
                    }
                    CtxAction::OpenScript(id) => {
                        self.selected_nodes = vec![id.clone()];
                        self.open_editor_win(DockWin::Script, id);
                    }
                    CtxAction::OpenMelody(id) => {
                        self.selected_nodes = vec![id.clone()];
                        self.open_editor_win(DockWin::Melody, id);
                    }
                    CtxAction::OpenTrack(id) => {
                        self.selected_nodes = vec![id.clone()];
                        self.open_editor_win(DockWin::Track, id);
                    }
                    CtxAction::OpenImage(id) => {
                        self.selected_nodes = vec![id.clone()];
                        self.open_editor_win(DockWin::Image, id);
                    }
                    CtxAction::OpenRecorder(id) => {
                        self.selected_nodes = vec![id.clone()];
                        self.open_editor_win(DockWin::Recorder, id);
                    }
                    CtxAction::OpenSpec3D(id) => {
                        self.selected_nodes = vec![id.clone()];
                        self.open_editor_win(DockWin::Spec3D, id);
                    }
                    CtxAction::OpenFifth(id) => {
                        self.selected_nodes = vec![id.clone()];
                        self.open_editor_win(DockWin::Fifth, id);
                    }
                    CtxAction::OpenIntervalBuffer(id) => {
                        self.selected_nodes = vec![id.clone()];
                        self.open_editor_win(DockWin::IntervalBuffer, id);
                    }
                    CtxAction::OpenScope(id) => {
                        self.selected_nodes = vec![id.clone()];
                        self.open_editor_win(DockWin::Scope, id);
                    }
                    CtxAction::OpenSpectrum(id) => {
                        self.selected_nodes = vec![id.clone()];
                        self.selected_conn = None;
                        self.open_spectrum_zoom(&id);
                    }
                    CtxAction::DeleteNode(id) => self.remove_node(&id),
                    CtxAction::DeleteLink(cid) => {
                        self.project.connections.retain(|c| c.id != cid);
                        if self.selected_conn.as_deref() == Some(cid.as_str()) {
                            self.selected_conn = None;
                        }
                        self.log(LogLevel::Info, "已删除连线");
                        self.touch_structure();
                    }
                    CtxAction::FrameAll => {
                        self.frame_pending = true;
                    }
                    CtxAction::AddNode { ty, preset, label, at } => {
                        self.add_node_preset_at(
                            &ty,
                            preset.as_ref().map(|(k, v)| (k.as_str(), v.as_str())),
                            label.as_deref(),
                            Some(at),
                        );
                    }
                    CtxAction::AddScript(cat, wp) => {
                        self.add_script_node_at(&cat, Some(wp));
                    }
                }
            } else {
                let esc = ui.input(|i| i.key_pressed(egui::Key::Escape));
                let clicked_outside = ui.input(|i| {
                    i.pointer.any_click()
                        && i.pointer
                            .interact_pos()
                            .map(|p| !menu_rect.contains(p))
                            .unwrap_or(false)
                });
                if esc || clicked_outside {
                    self.ctx_menu = None;
                }
            }
        }

        // 光标提示
        if matches!(self.drag, Drag::Link { .. }) || matches!(self.drag, Drag::Marquee { .. }) {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Crosshair);
        } else if self.right_press.as_ref().map(|r| r.moved).unwrap_or(false) {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
        } else if matches!(self.drag, Drag::Node { .. }) {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
        }
    }

    /// 打开右键菜单：每次递增菜单序号，避免新菜单沿用上一个菜单的窗口尺寸。
    pub fn open_ctx_menu(&mut self, menu: CtxMenu) {
        self.ctx_menu_serial = self.ctx_menu_serial.wrapping_add(1);
        self.ctx_menu = Some(menu);
    }

    /// 在单个节点卡片内渲染可交互的参数控件与实时图表（频域输出等）。
    /// 由卡片绘制循环按节点顺序（由下到上）逐个调用，紧跟在对应卡片之后绘制，
    /// 从而保证重叠节点之间的遮挡关系正确（下层节点的控件不会盖到上层节点上）。
    fn node_body(&mut self, ui: &mut egui::Ui, idx: usize, node: &Node, g: &NodeGeom) {
        let z = self.view_zoom;
        let lod = z < LOD_Z_MIN;
        if g.rect.width() < 60.0 || g.rect.height() < 40.0 {
            return;
        }
        let mut params = node.params.clone();
        let mut changed = false;
        let mut request_script = false;
        let mut request_melody = false;
        let mut request_track = false;
        let mut request_view: Option<DockWin> = None;
        let mut pending_device: Option<OutputChoice> = None;
        let clip = ui.clip_rect();
        // 已接入连线的调制输入（mod:<key>）：对应参数由连线信号驱动，节点内不可手动调节
        let locked: Vec<String> = self
            .project
            .connections
            .iter()
            .filter(|c| c.to.node == node.id)
            .filter_map(|c| compile::mod_port_key(&c.to.port).map(|s| s.to_string()))
            .collect();

            // ---- 参数控件（缩得很小时进入 LOD：只画卡片骨架与图表，不布局控件）----
            let prect = g.params_rect;
            if !lod && prect.width() > 8.0 && prect.height() > 4.0 {
                let mut child = ui.new_child(
                    egui::UiBuilder::new()
                        .id_salt(("node_params", node.id.as_str()))
                        .max_rect(prect)
                        .layout(egui::Layout::top_down(egui::Align::Min)),
                );
                scale_style(&mut child, z);
                child.set_clip_rect(prect.intersect(clip));
                child.set_width(prect.width());
                // 音频输出（设备）节点：设备下拉直接放在节点卡片内（选项由 App::output_device_options 提供，
                // 当前为声卡 + 空设备；以后接入非声卡输出时只需扩充该列表，这里无需改动）。
                if node.ty == "device_output" {
                    pending_device = draw_output_device_row(
                        &mut child,
                        &node.id,
                        &self.output_choice,
                        &self.output_device_options(),
                        z,
                    );
                }
                if node.ty == "script" {
                    let source = node.script.as_ref().map(|s| s.source.clone()).unwrap_or_default();
                    let hash = crate::scripting::sha256_hex(&source);
                    let contract = node.script.as_ref().and_then(|s| s.contract.clone());
                    let compiled = contract
                        .as_ref()
                        .map(|c| c.get("ok").and_then(|v| v.as_bool()).unwrap_or(false))
                        .unwrap_or(false);
                    let trusted = crate::scripting::load_trusted().iter().any(|h| h == &hash);
                    let contract_hash = contract
                        .as_ref()
                        .and_then(|c| c.get("sha256"))
                        .and_then(|v| v.as_str())
                        .unwrap_or("");
                    let (label, col) = if !compiled {
                        ("未编译 · 点击下方按钮编辑脚本", MUTED)
                    } else if contract_hash != hash {
                        ("源码已改动 · 需重新编译", AMBER)
                    } else if trusted {
                        ("已信任 · 实时运行中", GREEN)
                    } else {
                        ("已编译 · 未信任", AMBER)
                    };
                    child.add_sized(
                        [prect.width(), SCRIPT_STATUS_H * z],
                        egui::Label::new(
                            egui::RichText::new(label).size((11.0 * z).max(8.0)).color(col),
                        ),
                    );
                    child.add_space(6.0 * z);
                    if child
                        .add_sized(
                            [prect.width(), SCRIPT_BTN_H * z],
                            egui::Button::new(
                                egui::RichText::new("编辑脚本（编译 / 信任）…")
                                    .size((11.5 * z).max(8.0))
                                    .color(TEXT),
                            )
                            .fill(PANEL_HI2)
                            .stroke(Stroke::new(1.0_f32, BORDER)),
                        )
                        .clicked()
                    {
                        request_script = true;
                    }
                    let defs = script_param_defs(&node);
                    if !defs.is_empty() {
                        child.add_space(8.0 * z);
                        changed = draw_script_param_rows(&mut child, &node.id, &defs, &mut params, z, &locked);
                    }
                } else {
                    let (c, m, t) = draw_param_controls(&mut child, &node.id, &node.ty, &mut params, z, &locked);
                    changed = c;
                    request_melody = m;
                    request_track = t;
                    let view_btn = match node.ty.as_str() {
                        "radio_image_decoder" => Some(("查看解码图像…", DockWin::Image)),
                        "recorder" => Some(("查看波形记录（时域 / 瀑布）…", DockWin::Recorder)),
                        "spectrogram3d" => Some(("查看 3D 时域频谱图…", DockWin::Spec3D)),
                        "fifth_circle" => Some(("查看五度图…", DockWin::Fifth)),
                        "interval_buffer" => Some(("查看音程缓存器…", DockWin::IntervalBuffer)),
                        "oscilloscope" => Some(("查看示波器…", DockWin::Scope)),
                        _ => None,
                    };
                    if let Some((label, win)) = view_btn {
                        child.add_space(6.0 * z);
                        if child
                            .add_sized(
                                [prect.width(), SCRIPT_BTN_H * z],
                                egui::Button::new(
                                    egui::RichText::new(label)
                                        .size((11.5 * z).max(8.0))
                                        .color(TEXT),
                                )
                                .fill(PANEL_HI2)
                                .stroke(Stroke::new(1.0_f32, BORDER)),
                            )
                            .clicked()
                        {
                            request_view = Some(win);
                        }
                    }
                }
            }

            if changed {
                self.project.nodes[idx].params = params.clone();
                self.touch_params();
            }
            if request_script {
                self.open_editor_win(DockWin::Script, node.id.clone());
            }
            if request_melody {
                self.open_editor_win(DockWin::Melody, node.id.clone());
            }
            if request_track {
                self.open_editor_win(DockWin::Track, node.id.clone());
            }
            if let Some(win) = request_view {
                self.open_editor_win(win, node.id.clone());
            }

            // ---- 五度图（圆环 + 中心音程读数）----
            if node.ty == "fifth_circle" {
                if let Some(crect) = g.chart_rect {
                    if crect.width() > 40.0 && crect.height() > 30.0 {
                        let data = self.tel.fifths.get(&node.id).cloned();
                        let show_names = params.get("show_names").and_then(|v| v.as_bool()).unwrap_or(true);
                        let mut child = ui.new_child(
                            egui::UiBuilder::new()
                                .id_salt(("node_fifth", node.id.as_str()))
                                .max_rect(crect)
                                .layout(egui::Layout::top_down(egui::Align::Min)),
                        );
                        child.set_clip_rect(crect.intersect(clip));
                        child.set_width(crect.width());
                        match data {
                            Some(d) => super::fifth_ui::draw_fifth_circle(&mut child, &d, show_names, true),
                            None => {
                                let (r, _) = child.allocate_exact_size(crect.size(), Sense::hover());
                                let p = child.painter_at(r);
                                p.rect_filled(r, Rounding::same(5.0), Color32::from_rgb(11, 13, 17));
                                p.rect_stroke(r, Rounding::same(5.0), Stroke::new(1.0_f32, BORDER));
                                p.text(
                                    r.center(),
                                    Align2::CENTER_CENTER,
                                    "等待音程数据…",
                                    egui::FontId::proportional((11.5 * z).max(8.0)),
                                    MUTED,
                                );
                            }
                        }
                    }
                }
            }

            // ---- 音程缓存器（钢琴卷帘时间轴）----
            if node.ty == "interval_buffer" {
                if let Some(crect) = g.chart_rect {
                    if crect.width() > 40.0 && crect.height() > 30.0 {
                        let data = self.tel.interval_buffers.get(&node.id).cloned();
                        let mut child = ui.new_child(
                            egui::UiBuilder::new()
                                .id_salt(("node_interval_buffer", node.id.as_str()))
                                .max_rect(crect)
                                .layout(egui::Layout::top_down(egui::Align::Min)),
                        );
                        child.set_clip_rect(crect.intersect(clip));
                        child.set_width(crect.width());
                        child.set_height(crect.height());
                        match data {
                            Some(d) => {
                                super::interval_buffer_ui::draw_interval_roll(&mut child, &d, 0.0, d.duration_s.max(0.25), true);
                            }
                            None => {
                                let (r, _) = child.allocate_exact_size(crect.size(), Sense::hover());
                                let p = child.painter_at(r);
                                p.rect_filled(r, Rounding::same(5.0), Color32::from_rgb(11, 13, 17));
                                p.rect_stroke(r, Rounding::same(5.0), Stroke::new(1.0_f32, BORDER));
                                p.text(
                                    r.center(),
                                    Align2::CENTER_CENTER,
                                    "等待音程数据…",
                                    egui::FontId::proportional((11.5 * z).max(8.0)),
                                    MUTED,
                                );
                            }
                        }
                    }
                }
            }

            // ---- 示波器（网格 + 多次采集暂留叠加渐淡）----
            if node.ty == "oscilloscope" {
                if let Some(crect) = g.chart_rect {
                    if crect.width() > 40.0 && crect.height() > 30.0 {
                        let data = self.tel.scopes.get(&node.id).cloned();
                        let mut child = ui.new_child(
                            egui::UiBuilder::new()
                                .id_salt(("node_scope", node.id.as_str()))
                                .max_rect(crect)
                                .layout(egui::Layout::top_down(egui::Align::Min)),
                        );
                        child.set_clip_rect(crect.intersect(clip));
                        child.set_width(crect.width());
                        child.set_height(crect.height());
                        match data {
                            Some(d) => {
                                super::oscilloscope_ui::draw_scope(&mut child, &d, 1.0, true);
                            }
                            None => {
                                let (r, _) = child.allocate_exact_size(crect.size(), Sense::hover());
                                let p = child.painter_at(r);
                                p.rect_filled(r, Rounding::same(5.0), Color32::from_rgb(11, 13, 17));
                                p.rect_stroke(r, Rounding::same(5.0), Stroke::new(1.0_f32, BORDER));
                                p.text(
                                    r.center(),
                                    Align2::CENTER_CENTER,
                                    "等待波形…",
                                    egui::FontId::proportional((11.5 * z).max(8.0)),
                                    MUTED,
                                );
                            }
                        }
                    }
                }
            }

            // ---- 实时图表（频域输出 / 分析仪）：随画布等比例缩放 ----
            if node.ty == "analyzer" {
                if let Some(crect) = g.chart_rect {
                    if crect.width() > 40.0 && crect.height() > 30.0 {
                        let data = self.tel.analyzers.get(&node.id).cloned();
                        let mode = params
                            .get("mode")
                            .and_then(|v| v.as_str())
                            .unwrap_or("spectrum")
                            .to_string();
                        let mut child = ui.new_child(
                            egui::UiBuilder::new()
                                .id_salt(("node_chart", node.id.as_str()))
                                .max_rect(crect)
                                .layout(egui::Layout::top_down(egui::Align::Min)),
                        );
                        child.set_clip_rect(crect.intersect(clip));
                        child.set_width(crect.width());
                        let view = self.chart_views.entry(node.id.clone()).or_default();
                        match data {
                            Some(d) => {
                                widgets::draw_analyzer(&mut child, &mode, &d, crect.height(), z, view);
                            }
                            None => {
                                let (r, _) = child.allocate_exact_size(crect.size(), Sense::hover());
                                let p = child.painter_at(r);
                                p.rect_filled(r, Rounding::same(5.0), Color32::from_rgb(11, 13, 17));
                                p.rect_stroke(r, Rounding::same(5.0), Stroke::new(1.0_f32, BORDER));
                                p.text(
                                    r.center(),
                                    Align2::CENTER_CENTER,
                                    "等待实时频域数据…",
                                    egui::FontId::proportional((11.5 * z).max(8.0)),
                                    MUTED,
                                );
                            }
                        }
                    }
                }
            }

            // 「输出设备」切换：运行中立即用新设备重启输出；停止时只记录选择，下次运行生效
            if let Some(choice) = pending_device {
                if choice != self.output_choice {
                    let label = choice.label();
                    self.output_choice = choice;
                    if self.is_running() {
                        let paused = self.is_paused();
                        self.start_engine();
                        if paused {
                            self.pause_engine();
                            self.toast(format!("输出设备已切换：{label}（保持暂停）"));
                        } else {
                            self.toast(format!("输出设备已切换：{label}"));
                        }
                    } else {
                        self.toast(format!("输出设备：{label}（开始后生效）"));
                    }
                }
            }
    }

    /// 缩放后微调平移：让指定节点（缩放锚点所在节点）完整留在画布内（能放下就整张卡片保留），
    /// 避免放大时节点边缘被画布边界裁掉。
    pub(super) fn clamp_pan_for_node(&self, pan: Vec2, node_id: &str, zoom: f32) -> Vec2 {
        let c = self.canvas_rect;
        let Some(n) = self.node_by_id(node_id) else { return pan };
        if c.width() < 8.0 || c.height() < 8.0 {
            return pan;
        }
        let g = self.node_geom(n);
        let pad = 10.0_f32.min(c.width() * 0.1).min(c.height() * 0.1);
        let mut pan = pan;
        let gw = g.rect.width() * zoom;
        let gh = g.rect.height() * zoom;
        let x = c.min.x + pan.x + g.rect.left() * zoom;
        let y = c.min.y + pan.y + g.rect.top() * zoom;
        if gw <= c.width() - pad * 2.0 {
            if x < c.min.x + pad {
                pan.x += c.min.x + pad - x;
            } else if x + gw > c.max.x - pad {
                pan.x -= x + gw - (c.max.x - pad);
            }
        }
        if gh <= c.height() - pad * 2.0 {
            if y < c.min.y + pad {
                pan.y += c.min.y + pad - y;
            } else if y + gh > c.max.y - pad {
                pan.y -= y + gh - (c.max.y - pad);
            }
        }
        pan
    }

    /// 画布平移限制：节点总包围盒不能整个被拖出画布（比画布小时限制在画布内，比画布大时至少保留
    /// 一定可见范围），避免所有节点都跑到视野之外找不回来。
    fn clamp_pan_to_graph(&self, pan: Vec2) -> Vec2 {
        let c = self.canvas_rect;
        if c.width() < 8.0 || c.height() < 8.0 {
            return pan;
        }
        let mut bbox: Option<Rect> = None;
        for n in &self.project.nodes {
            let g = self.node_geom(n);
            bbox = Some(match bbox {
                Some(b) => b.union(g.rect),
                None => g.rect,
            });
        }
        let Some(b) = bbox else { return pan };
        let z = self.view_zoom.max(0.01);
        let mut pan = pan;
        let bw = b.width() * z;
        let bh = b.height() * z;
        let keep = 90.0_f32.min(c.width() * 0.25);
        let left = c.min.x + pan.x + b.left() * z;
        let right = left + bw;
        if bw <= c.width() {
            if left < c.min.x {
                pan.x += c.min.x - left;
            } else if right > c.max.x {
                pan.x -= right - c.max.x;
            }
        } else {
            if right < c.min.x + keep {
                pan.x += c.min.x + keep - right;
            } else if left > c.max.x - keep {
                pan.x -= left - (c.max.x - keep);
            }
        }
        let top = c.min.y + pan.y + b.top() * z;
        let bottom = top + bh;
        if bh <= c.height() {
            if top < c.min.y {
                pan.y += c.min.y - top;
            } else if bottom > c.max.y {
                pan.y -= bottom - c.max.y;
            }
        } else {
            if bottom < c.min.y + keep {
                pan.y += c.min.y + keep - bottom;
            } else if top > c.max.y - keep {
                pan.y -= top - (c.max.y - keep);
            }
        }
        pan
    }

    fn drag_is_none(&self) -> bool {
        matches!(self.drag, Drag::None)
    }
}

enum CtxAction {
    ToggleBypass(String),
    OpenScript(String),
    OpenMelody(String),
    OpenTrack(String),
    OpenImage(String),
    OpenRecorder(String),
    OpenSpec3D(String),
    OpenFifth(String),
    OpenIntervalBuffer(String),
    OpenScope(String),
    OpenSpectrum(String),
    DeleteNode(String),
    DeleteLink(String),
    FrameAll,
    /// 添加目录节点；可带枚举参数预设（如 iir 的 type=lowpass）与显示名
    AddNode {
        ty: String,
        preset: Option<(String, String)>,
        label: Option<String>,
        at: Pos2,
    },
    AddScript(String, Pos2),
}

/// 内置节点统一动态标题：按目录 `summary` 与当前参数实时生成（如「正弦 440 Hz」「低通 1.8 kHz」「增益 -6 dB」）。
/// 预设工程里的节点与右键新建的同种节点共用这套标题，不再写死初始数值；
/// 拖动频率 / 增益后标题随之更新，避免「标题写 440 Hz、参数却是 27 MHz」这类错配。
pub fn builtin_node_title(node: &Node) -> Option<String> {
    let def = node_def(&node.ty)?;
    let param = |key: &str| -> Value {
        node.params
            .get(key)
            .cloned()
            .or_else(|| def.params.iter().find(|p| p.key == key).and_then(|p| p.default.clone()))
            .unwrap_or(Value::Null)
    };
    if node.ty == "qam_gen" {
        let opts = def.params.iter().find(|p| p.key == "modulation").map(|p| {
            let o = p.options.clone().unwrap_or_default();
            let idx = o.iter().position(|v| v == &param("modulation")).unwrap_or(0);
            p.option_label(idx)
        }).unwrap_or_else(|| "QAM".into());
        return Some(format!(
            "数字调制源 · {} · {} Bd",
            opts,
            trim_num(v_f64(&param("symbol_rate"), 2400.0))
        ));
    }
    if node.ty == "oscilloscope" {
        let trig = def.params.iter().find(|p| p.key == "trigger").map(|p| {
            let opts = p.options.clone().unwrap_or_default();
            let idx = opts.iter().position(|v| v == &param("trigger")).unwrap_or(0);
            p.option_label(idx)
        }).unwrap_or_else(|| "自动".into());
        return Some(format!(
            "示波器 · {} · 暂留 {}",
            trig,
            v_i64(&param("depth"), 8)
        ));
    }
    if node.ty == "analyzer" && param("mode") == "eye" {
        return Some(format!(
            "频域输出 · 眼图({}) · {} Bd",
            if param("eye_component") == "q" { "Q" } else { "I" },
            trim_num(v_f64(&param("eye_symbol_rate"), 2400.0))
        ));
    }
    let option_label = |key: &str| -> String {
        let val = param(key);
        def.params
            .iter()
            .find(|p| p.key == key)
            .map(|p| {
                let opts = p.options.clone().unwrap_or_default();
                let idx = opts.iter().position(|o| o == &val).unwrap_or(0);
                p.option_label(idx)
            })
            .unwrap_or_else(|| catalog::value_label(&val))
    };
    if node.ty == "sstv_gen" {
        return Some(format!("无线图像源 · {} · {}", option_label("mode"), option_label("picture")));
    }
    if node.ty == "radio_image_decoder" {
        return Some(format!(
            "无线图像解码器 · {} · {}",
            option_label("protocol"),
            option_label("picture_mode")
        ));
    }
    if node.ty == "pulse_emitter" {
        let wave = def.params.iter().find(|p| p.key == "wave").map(|p| {
            let opts = p.options.clone().unwrap_or_default();
            let idx = opts.iter().position(|o| o == &param("wave")).unwrap_or(0);
            p.option_label(idx)
        }).unwrap_or_else(|| "正弦".into());
        return Some(format!(
            "脉冲发射器 · {} {} ms × {}",
            wave,
            trim_num(v_f64(&param("width_ms"), 10.0)),
            v_i64(&param("count"), 5)
        ));
    }
    if node.ty == "melody_editor" {
        let base = v_i64(&param("base_midi"), 69).clamp(24, 96) as u8;
        let notes = crate::nodes::melody_editor::parse_notes(&param("notes"));
        return Some(format!(
            "音程编辑器 · {} · {} 音符",
            crate::nodes::melody_editor::note_label(base),
            notes.len()
        ));
    }
    if node.ty == "track_editor" {
        let lanes = crate::nodes::track_editor::parse_tracks(&param("tracks"));
        return Some(format!(
            "音轨编辑器 · {} 轨 · {:.1} s",
            lanes.len(),
            v_f64(&param("length_s"), 4.0)
        ));
    }
    let mut parts: Vec<String> = Vec::new();
    for (i, key) in def.summary.iter().take(2).enumerate() {
        let Some(p) = def.params.iter().find(|p| &p.key == key) else { continue };
        let val = node
            .params
            .get(key)
            .cloned()
            .or_else(|| p.default.clone())
            .unwrap_or(Value::Null);
        // 跳过中性数值（如偏置 0.0 且默认也是 0.0），避免标题冗余
        let is_zero = p.r#type != "enum" && v_f64(&val, 0.0).abs() < 1e-9;
        let default_is_zero = p.default.as_ref().map(|d| v_f64(d, 0.0).abs() < 1e-9).unwrap_or(false);
        if is_zero && default_is_zero {
            continue;
        }
        let unit = p.unit.as_deref().unwrap_or("");
        let s = match p.r#type.as_str() {
            "enum" => {
                let opts = p.options.clone().unwrap_or_default();
                let idx = opts.iter().position(|o| o == &val).unwrap_or(0);
                p.option_label(idx)
            }
            _ if unit == "Hz" => short_freq(v_f64(&val, 0.0) as f32),
            _ if unit == "dB" || unit == "dBFS" => {
                let prefix = if i == 0 && !p.label.is_empty() { format!("{} ", p.label) } else { String::new() };
                format!("{}{} {}", prefix, trim_num(v_f64(&val, 0.0)), unit)
            }
            _ => catalog::value_label(&val),
        };
        parts.push(s);
    }
    match parts.len() {
        0 => Some(def.name.clone()),
        1 if def.summary.len() == 1 => Some(format!("{} · {}", def.name, parts[0])),
        _ => Some(parts.join(" ")),
    }
}

/// 紧凑数字文本：去掉无意义的小数尾零（-6.0 → -6，0.35 → 0.35）。
fn trim_num(v: f64) -> String {
    let s = format!("{:.3}", v);
    s.trim_end_matches('0').trim_end_matches('.').to_string()
}

/// 紧凑频率文本：1800 → "1.8 kHz"、1000 → "1 kHz"、90 → "90 Hz"、9000000 → "9 MHz"。
fn short_freq(f: f32) -> String {
    if f.abs() >= 1_000_000.0 {
        let m = f / 1_000_000.0;
        let s = if (m - m.round()).abs() < 0.005 {
            format!("{:.0}", m)
        } else {
            format!("{:.2}", m).trim_end_matches('0').trim_end_matches('.').to_string()
        };
        return format!("{s} MHz");
    }
    let s = widgets::fmt_freq(f);
    match s.strip_suffix(" kHz") {
        Some(v) => {
            let t = v.trim_end_matches('0').trim_end_matches('.');
            format!("{t} kHz")
        }
        None => s,
    }
}

fn menu_item(ui: &mut egui::Ui, label: &str) -> bool {
    ui.add_sized(
        [ui.available_width(), 26.0],
        egui::Button::new(egui::RichText::new(label).size(12.5).color(TEXT)).frame(false),
    )
    .clicked()
}

/// 右键「添加节点」左侧类别栏里的整行分类按钮：选中时带语义色底与左侧色条。
fn category_button(ui: &mut egui::Ui, label: &str, active: bool, accent: Color32, width: f32) -> bool {
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, 28.0), Sense::click());
    let p = ui.painter_at(rect);
    let bg = if active {
        alpha(accent, 42)
    } else if resp.hovered() {
        Color32::from_rgb(38, 44, 56)
    } else {
        Color32::from_rgb(24, 28, 36)
    };
    p.rect_filled(rect, Rounding::same(4.0), bg);
    if active {
        p.rect_filled(
            Rect::from_min_size(rect.left_top(), Vec2::new(3.0, rect.height())),
            Rounding::same(1.0),
            accent,
        );
    }
    let col = if active { TEXT } else { TEXT_DIM };
    let galley = p.layout_no_wrap(label.to_string(), egui::FontId::proportional(12.5), col);
    p.galley(
        egui::pos2(rect.left() + 10.0, rect.center().y - galley.size().y / 2.0),
        galley,
        col,
    );
    resp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked()
}

/// 画布缩放到下一档 / 上一档（档位之间整档切换，内部控件与卡片一起等比例缩放）。
fn step_zoom_level(cur: f32, dir: i32) -> f32 {
    if dir > 0 {
        ZOOM_LEVELS
            .iter()
            .copied()
            .find(|&l| l > cur + 1e-3)
            .unwrap_or(ZOOM_LEVELS[ZOOM_LEVELS.len() - 1])
    } else {
        ZOOM_LEVELS
            .iter()
            .rev()
            .copied()
            .find(|&l| l < cur - 1e-3)
            .unwrap_or(ZOOM_LEVELS[0])
    }
}

fn cp_label(painter: &egui::Painter, g: &NodeGeom, i: usize, label: &str, is_input: bool, z: f32) {
    let y = g.rect.top() + (HEADER_H + HEAD_TOP + i as f32 * ROW_H + ROW_H * 0.5) * z;
    let (clip, pos, align) = if is_input {
        (
            Rect::from_min_max(
                Pos2::new(g.rect.left() + 10.0 * z, g.rect.top() + HEADER_H * z),
                Pos2::new(g.rect.center().x - 4.0 * z, g.rect.bottom() - 12.0 * z),
            ),
            Pos2::new(g.rect.left() + 14.0 * z, y),
            Align2::LEFT_CENTER,
        )
    } else {
        (
            Rect::from_min_max(
                Pos2::new(g.rect.center().x + 4.0 * z, g.rect.top() + HEADER_H * z),
                Pos2::new(g.rect.right() - 10.0 * z, g.rect.bottom() - 12.0 * z),
            ),
            Pos2::new(g.rect.right() - 14.0 * z, y),
            Align2::RIGHT_CENTER,
        )
    };
    painter.with_clip_rect(clip).text(
        pos,
        align,
        label,
        egui::FontId::proportional((11.5 * z).clamp(7.5, 13.5)),
        TEXT_DIM,
    );
}

fn draw_port(painter: &egui::Painter, p: &PortGeom, dim: f32, z: f32) {
    let r = 4.8 * z;
    let a = (255.0 * dim.max(0.35)) as u8;
    painter.circle_filled(p.pos, r, Color32::from_rgb(16, 19, 25));
    painter.circle_stroke(p.pos, r, Stroke::new((1.2 * z).max(0.9), alpha(p.color, a)));
    painter.circle_filled(p.pos, r * 0.48, alpha(p.color, a));
}

// ---------------------------------------------------------------------------
// 节点内嵌参数控件（全部尺寸按同一缩放系数 z 计算，整档缩放时整体等比例变化）
// ---------------------------------------------------------------------------

/// 标签列与控件之间的间距（未缩放）
const ROW_GAP: f32 = 6.0;

/// 节点内部控件统一直角渲染：子 UI 的控件 / 窗口 / 菜单圆角全部置零。
/// 只修改该节点参数区的局部样式，不影响全局弹出菜单与工具窗口。
fn scale_style(ui: &mut egui::Ui, z: f32) {
    let z = z.clamp(0.35, 2.2);
    let st = ui.style_mut();
    for (_, font) in st.text_styles.iter_mut() {
        font.size *= z;
    }
    // 垂直节奏由固定行高（PARAM_ROW_H / GROUP_H）控制：行内控件间距全部手动留白
    st.spacing.item_spacing = Vec2::ZERO;
    st.spacing.interact_size = Vec2::new(22.0 * z, CTRL_H * z);
    st.spacing.button_padding = Vec2::new(7.0 * z, 2.0 * z);
    st.spacing.combo_width = (NODE_W - 2.0 * BODY_PAD - LABEL_W - ROW_GAP) * z;
    st.spacing.slider_width = 96.0 * z;
    st.spacing.scroll.bar_width = 6.0 * z;
}

fn v_f64(v: &Value, d: f64) -> f64 {
    match v {
        Value::Number(n) => n.as_f64().unwrap_or(d),
        Value::String(s) => s.parse().unwrap_or(d),
        Value::Bool(b) => if *b { 1.0 } else { 0.0 },
        _ => d,
    }
}

fn v_i64(v: &Value, d: i64) -> i64 {
    match v {
        Value::Number(n) => n.as_i64().or_else(|| n.as_f64().map(|f| f.round() as i64)).unwrap_or(d),
        Value::String(s) => s.parse().unwrap_or(d),
        _ => d,
    }
}

fn v_bool(v: &Value, d: bool) -> bool {
    match v {
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().map(|f| f != 0.0).unwrap_or(d),
        Value::String(s) => s == "true" || s == "1",
        _ => d,
    }
}

fn v_str(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        other => catalog::value_label(other),
    }
}

fn decimals_for(step: Option<f64>, min: Option<f64>, max: Option<f64>) -> usize {
    let s = step.or_else(|| match (min, max) {
        (Some(a), Some(b)) => Some((b - a).abs() / 100.0),
        _ => None,
    });
    match s {
        Some(x) if x >= 1.0 => 0,
        Some(x) if x >= 0.1 => 1,
        Some(x) if x >= 0.01 => 2,
        Some(_) => 3,
        None => 3,
    }
}

/// 参数标签单元格：固定列宽、超长截断，悬停显示完整说明。
fn label_cell(ui: &mut egui::Ui, text: &str, hint: &Option<String>, z: f32, w: f32, h: f32) {
    let r = ui.add_sized(
        [w, h],
        egui::Label::new(
            egui::RichText::new(text)
                .size((11.5 * z).max(8.0))
                .color(TEXT_DIM),
        )
        .truncate(),
    );
    if let Some(t) = hint {
        r.on_hover_text(t.clone());
    }
}

/// 固定行高的参数行：按 `body_layout` 计算出的高度精确占位（不受行内控件自然高度影响），
/// 行内容裁剪在本行矩形内，保证多行叠加时累计误差为零、最后一行不会被容器裁剪。
fn param_row(
    ui: &mut egui::Ui,
    h: f32,
    salt: impl std::hash::Hash,
    add: impl FnOnce(&mut egui::Ui),
) {
    let row_w = ui.available_width().max(80.0);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(row_w, h), Sense::hover());
    let outer = ui.clip_rect();
    let mut rui = ui.new_child(
        egui::UiBuilder::new()
            .id_salt(salt)
            .max_rect(rect)
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
    );
    rui.set_width(row_w);
    rui.spacing_mut().item_spacing.x = 0.0;
    rui.set_clip_rect(rect.intersect(outer));
    add(&mut rui);
}

/// 固定槽位的 DragValue：数值框宽度恒等于 `w`（不随文本长度变化），
/// 使同一节点内各行数值框左右对齐，也不会因数字变长撑宽而挤占 / 遮挡滑块或被裁剪。
fn drag_value_fixed(
    ui: &mut egui::Ui,
    w: f32,
    h: f32,
    salt: impl std::hash::Hash,
    dv: egui::DragValue<'_>,
) -> egui::Response {
    let (slot, _) = ui.allocate_exact_size(Vec2::new(w, h), Sense::hover());
    let clip = slot.intersect(ui.clip_rect());
    let mut child = ui.new_child(
        egui::UiBuilder::new()
            .id_salt(salt)
            .max_rect(slot)
            .layout(egui::Layout::centered_and_justified(egui::Direction::LeftToRight)),
    );
    child.set_clip_rect(clip);
    // 按钮最小尺寸 = 槽位尺寸 → 数值框填满槽位，文本再长也不会把整行撑开
    child.spacing_mut().interact_size = Vec2::new(w, h);
    child.add(dv)
}

/// 「输出设备」下拉行（仅音频输出 / 设备输出节点）：标签 + ComboBox。
/// 选项来自 `App::output_device_options()`，不写死声卡——以后加入网络等非声卡输出时自动列出。
fn draw_output_device_row(
    ui: &mut egui::Ui,
    node_id: &str,
    current: &OutputChoice,
    options: &[OutputDeviceOption],
    z: f32,
) -> Option<OutputChoice> {
    let row_w = ui.available_width().max(80.0);
    let lab_w = LABEL_W * z;
    let ctrl_h = CTRL_H * z;
    let gap = ROW_GAP * z;
    let content_w = (row_w - lab_w - gap).max(40.0);
    let mut picked: Option<OutputChoice> = None;

    param_row(ui, PARAM_ROW_H * z, ("node_outdev", node_id), |ui| {
        label_cell(
            ui,
            "输出设备",
            &Some("实时音频的输出目标；切换后运行中的引擎会立即用新设备重启".into()),
            z,
            lab_w,
            ctrl_h,
        );
        ui.add_space(gap);
        let cur_text = options
            .iter()
            .find(|(c, _, _)| c == current)
            .map(|(_, l, _)| l.clone())
            .unwrap_or_else(|| current.label());
        egui::ComboBox::from_id_salt(("node_output_device", node_id))
            .width(content_w)
            .truncate()
            .selected_text(egui::RichText::new(cur_text).size((11.5 * z).max(8.0)))
            .show_ui(ui, |ui| {
                for (choice, label, kind) in options {
                    let selected = choice == current;
                    let r = ui.selectable_label(
                        selected,
                        egui::RichText::new(label).size((12.0 * z).max(8.5)),
                    );
                    if r.on_hover_text(format!("输出设备类型：{kind}")).clicked() {
                        picked = Some(choice.clone());
                    }
                }
            });
    });
    picked
}

/// 在节点卡片内渲染该节点的全部目录参数控件；返回是否有参数被修改。
/// `locked` 为已接入连线的调制参数 key：这些参数由连线信号驱动，行内控件禁用不可手动调节。
fn draw_param_controls(
    ui: &mut egui::Ui,
    node_id: &str,
    ty: &str,
    params: &mut Map<String, Value>,
    z: f32,
    locked: &[String],
) -> (bool, bool, bool) {
    let Some(def) = node_def(ty) else {
        ui.add_sized(
            [ui.available_width(), PARAM_ROW_H * z],
            egui::Label::new(
                egui::RichText::new(format!("未知节点类型：{ty}"))
                    .size((11.5 * z).max(8.0))
                    .color(RED),
            ),
        );
        return (false, false, false);
    };
    let row_w = ui.available_width().max(80.0);
    let lab_w = LABEL_W * z;
    let ctrl_h = CTRL_H * z;
    let gap = ROW_GAP * z;
    let content_w = (row_w - lab_w - gap).max(40.0);
    let mut changed = false;
    let mut open_melody = false;
    let mut open_track = false;
    let mut last_group: Option<String> = None;
    for (pi, p) in def.params.iter().enumerate() {
        if !param_visible(ty, params, Some(def), &p.key) {
            continue;
        }
        if let Some(g) = &p.group {
            if last_group.as_deref() != Some(g.as_str()) {
                last_group = Some(g.clone());
                param_row(ui, GROUP_H * z, ("node_group", node_id, pi), |ui| {
                    ui.add(egui::Label::new(
                        egui::RichText::new(g).size((10.5 * z).max(7.5)).color(MUTED),
                    ));
                });
            }
        }
        let cur = params
            .get(&p.key)
            .cloned()
            .unwrap_or_else(|| p.default.clone().unwrap_or(Value::Null));
        let mut val = cur.clone();
        let mut row_changed = false;
        let hint = p.hint.clone().filter(|s| !s.is_empty());
        let locked_row = locked.iter().any(|k| k == &p.key);
        // 每行按固定行高精确占位（与 body_layout 一致），行内控件裁剪在本行内
        param_row(ui, PARAM_ROW_H * z, ("node_row", node_id, pi), |ui| {
            let inner = ui.add_enabled_ui(!locked_row, |ui| {
                match p.r#type.as_str() {
                    "melody" | "tracks" => {
                        let is_track = p.r#type == "tracks";
                        let key = if is_track { "tracks" } else { "notes" };
                        label_cell(ui, &p.label, &hint, z, lab_w, ctrl_h);
                        ui.add_space(gap);
                        let count = params
                            .get(key)
                            .and_then(|v| v.as_array())
                            .map(|a| a.len())
                            .unwrap_or(0);
                        let text = if is_track {
                            format!("编辑音轨…（{count} 轨）")
                        } else {
                            format!("编辑音程…（{count} 音符）")
                        };
                        if ui
                            .add_sized(
                                [content_w, ctrl_h],
                                egui::Button::new(egui::RichText::new(text).size((11.5 * z).max(8.0)))
                                    .fill(PANEL_HI2)
                                    .stroke(Stroke::new(1.0_f32, BORDER)),
                            )
                            .on_hover_text(
                                hint.clone().unwrap_or_else(|| "打开编辑器窗口".into()),
                            )
                            .clicked()
                        {
                            if is_track { open_track = true; } else { open_melody = true; }
                        }
                    }
                    "bool" => {
                        let mut b = v_bool(&val, false);
                        let r = ui.checkbox(
                            &mut b,
                            egui::RichText::new(&p.label).size((11.5 * z).max(8.0)).color(TEXT),
                        );
                        if let Some(h) = &hint {
                            r.on_hover_text(h.clone());
                        }
                        if b != v_bool(&val, false) {
                            val = json!(b);
                            row_changed = true;
                        }
                    }
                    "enum" => {
                        label_cell(ui, &p.label, &hint, z, lab_w, ctrl_h);
                        ui.add_space(gap);
                        let opts: Vec<Value> = p.options.clone().unwrap_or_default();
                        let cur_idx = opts.iter().position(|o| o == &val).unwrap_or(0);
                        let text = p.option_label(cur_idx);
                        let r = egui::ComboBox::from_id_salt(("node_enum", node_id, p.key.as_str()))
                            .width(content_w)
                            .truncate()
                            .selected_text(egui::RichText::new(text).size((11.5 * z).max(8.0)))
                            .show_ui(ui, |ui| {
                                for (i, o) in opts.iter().enumerate() {
                                    let lab = p.option_label(i);
                                    if ui
                                        .selectable_label(
                                            i == cur_idx,
                                            egui::RichText::new(lab).size((12.0 * z).max(8.5)),
                                        )
                                        .clicked()
                                    {
                                        val = o.clone();
                                        row_changed = true;
                                    }
                                }
                            });
                        if let Some(h) = &hint {
                            r.response.on_hover_text(h.clone());
                        }
                    }
                    "int" => {
                        label_cell(ui, &p.label, &hint, z, lab_w, ctrl_h);
                        ui.add_space(gap);
                        let mut v = v_i64(&val, 0);
                        let old = v;
                        let mut dv = egui::DragValue::new(&mut v).speed(1.0);
                        if let (Some(mn), Some(mx)) = (p.min, p.max) {
                            dv = dv.range(mn.round() as i64..=mx.round() as i64);
                        }
                        let r = drag_value_fixed(
                            ui,
                            content_w,
                            ctrl_h,
                            ("node_int", node_id, p.key.as_str()),
                            dv,
                        );
                        if let Some(h) = &hint {
                            r.on_hover_text(h.clone());
                        }
                        if v != old {
                            val = json!(v);
                            row_changed = true;
                        }
                    }
                    "path" => {
                        label_cell(ui, &p.label, &hint, z, lab_w, ctrl_h);
                        ui.add_space(gap);
                        let mut s = v_str(&val);
                        let btn_w = 28.0 * z;
                        let te_w = (content_w - btn_w - gap).max(40.0);
                        let r = ui.add_sized(
                            [te_w, ctrl_h],
                            egui::TextEdit::singleline(&mut s)
                                .font(egui::FontId::proportional((11.5 * z).max(8.0))),
                        );
                        if let Some(h) = &hint {
                            r.on_hover_text(h.clone());
                        }
                        if s != v_str(&val) {
                            val = Value::String(s.clone());
                            row_changed = true;
                        }
                        ui.add_space(gap);
                        if ui.add_sized([btn_w, ctrl_h], egui::Button::new("…")).clicked() {
                            let mut dlg = rfd::FileDialog::new();
                            if ty == "file_input" {
                                dlg = dlg
                                    .add_filter("音频 / 数据", &["wav", "mp3", "csv", "f32", "iq", "raw"])
                                    .add_filter("全部文件", &["*"]);
                            } else if ty == "file_output" {
                                dlg = dlg
                                    .add_filter("WAV", &["wav"])
                                    .add_filter("CSV", &["csv"])
                                    .add_filter("F32", &["f32"])
                                    .add_filter("RAW", &["raw"]);
                            }
                            if let Some(pb) = dlg.pick_file() {
                                val = Value::String(pb.to_string_lossy().to_string());
                                row_changed = true;
                            }
                        }
                        if row_changed && ty == "file_input" {
                            if let Value::String(s) = &val {
                                let ext = std::path::Path::new(s)
                                    .extension()
                                    .and_then(|e| e.to_str())
                                    .map(|e| e.to_lowercase())
                                    .unwrap_or_default();
                                if !ext.is_empty() {
                                    if let Some(fmt_param) = def.params.iter().find(|pp| pp.key == "format") {
                                        let known: Vec<String> = fmt_param
                                            .options
                                            .clone()
                                            .unwrap_or_default()
                                            .iter()
                                            .map(v_str)
                                            .collect();
                                        if known.iter().any(|k| k == &ext) {
                                            params.insert("format".into(), Value::String(ext));
                                        }
                                    }
                                }
                            }
                        }
                    }
                    _ => {
                        // float
                        label_cell(ui, &p.label, &hint, z, lab_w, ctrl_h);
                        ui.add_space(gap);
                        let mut v = v_f64(&val, 0.0);
                        let old = v;
                        match (p.min, p.max) {
                            (Some(mn), Some(mx)) if mx > mn => {
                                let step = p.step.filter(|s| *s > 0.0).unwrap_or((mx - mn) / 100.0);
                                // 频率等跨数量级参数（0..50 MHz）用对数滑杆：线性滑杆下 440 Hz 只占轨道
                                // 0.001%，轻点就会跳到几兆赫；DragValue 拖动速度也按当前值成比例缩放。
                                let log_hz = p.unit.as_deref() == Some("Hz")
                                    && mn.max(1.0) > 0.0
                                    && mx / mn.max(1.0) >= 100.0;
                                let speed = if log_hz {
                                    step.max((v.abs().max(mn.max(1.0)) * 0.002).min((mx - mn) / 200.0))
                                } else {
                                    p.step.filter(|s| *s > 0.0).unwrap_or((mx - mn) / 200.0)
                                }
                                .max(1e-9);
                                // 数值框固定宽度（可完整显示 8 位频率值，如 50000000）
                                let dw_w = (80.0 * z).min(content_w * 0.48);
                                let sl_w = (content_w - dw_w - gap).max(24.0);
                                let r = drag_value_fixed(
                                    ui,
                                    dw_w,
                                    ctrl_h,
                                    ("node_float", node_id, p.key.as_str()),
                                    egui::DragValue::new(&mut v)
                                        .speed(speed)
                                        .range(mn..=mx)
                                        .max_decimals(decimals_for(p.step, p.min, p.max)),
                                );
                                if let Some(h) = &hint {
                                    r.on_hover_text(h.clone());
                                }
                                ui.add_space(gap);
                                ui.spacing_mut().slider_width = sl_w;
                                if log_hz {
                                    let lo = mn.max(step.max(1e-6));
                                    let span = (mx / lo).ln();
                                    let mut t = (v.max(lo).ln() - lo.ln()) / span;
                                    let sr = ui.add(
                                        egui::Slider::new(&mut t, 0.0..=1.0).show_value(false),
                                    );
                                    // 只在真实拖动/点击滑杆时回写，避免初始帧量化误差把 440 Hz 抹成 437 Hz
                                    if sr.dragged() || sr.clicked() {
                                        let raw = lo * (span * t.clamp(0.0, 1.0)).exp();
                                        v = ((raw / step).round() * step).clamp(mn, mx);
                                    }
                                } else {
                                    ui.add(
                                        egui::Slider::new(&mut v, mn..=mx)
                                            .show_value(false)
                                            .step_by(step.max(1e-9)),
                                    );
                                }
                            }
                            _ => {
                                let (speed, min_b, max_b) = match (p.min, p.max) {
                                    (Some(mn), Some(mx)) => ((mx - mn) / 200.0, Some(mn), Some(mx)),
                                    (Some(mn), None) => (mn.abs().max(1.0) / 100.0, Some(mn), None),
                                    (None, Some(mx)) => (mx.abs().max(1.0) / 100.0, None, Some(mx)),
                                    (None, None) => (0.01, None, None),
                                };
                                let mut dv = egui::DragValue::new(&mut v)
                                    .speed(speed.max(1e-9))
                                    .max_decimals(decimals_for(p.step, p.min, p.max));
                                match (min_b, max_b) {
                                    (Some(a), Some(b)) => dv = dv.range(a..=b),
                                    (Some(a), None) => dv = dv.range(a..=f64::INFINITY),
                                    (None, Some(b)) => dv = dv.range(f64::NEG_INFINITY..=b),
                                    _ => {}
                                }
                                let r = drag_value_fixed(
                                    ui,
                                    content_w,
                                    ctrl_h,
                                    ("node_float2", node_id, p.key.as_str()),
                                    dv,
                                );
                                if let Some(h) = &hint {
                                    r.on_hover_text(h.clone());
                                }
                            }
                        }
                        if (v - old).abs() > 1e-12 {
                            val = json!(v);
                            row_changed = true;
                        }
                    }
                }
            });
            if locked_row {
                let _ = inner
                    .response
                    .on_hover_text("该参数的控制输入已接入连线：由连线信号实时调制，断开连线后可手动调节");
            }
        });
        if row_changed {
            params.insert(p.key.clone(), val);
            if ty == "pulse_emitter" {
                crate::nodes::pulse_emitter::sync_ui_params(params, &p.key);
            }
            changed = true;
        }
    }
    (changed, open_melody, open_track)
}

/// 脚本节点契约里可由用户在节点卡片内直接调节的参数（不含 SampleRate / Frames 注入项）。
fn script_param_defs(node: &Node) -> Vec<(String, String, String, Value)> {
    let Some(contract) = node.script.as_ref().and_then(|s| s.contract.clone()) else {
        return Vec::new();
    };
    if !contract.get("ok").and_then(|v| v.as_bool()).unwrap_or(false) {
        return Vec::new();
    }
    let mut out = Vec::new();
    if let Some(arr) = contract.get("params").and_then(|v| v.as_array()) {
        for p in arr {
            if p.get("inject").is_some() {
                continue;
            }
            let name = p.get("name").and_then(|v| v.as_str()).unwrap_or("").to_string();
            if name.is_empty() {
                continue;
            }
            let label = p
                .get("label")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
                .unwrap_or(&name)
                .to_string();
            let ty = p.get("type").and_then(|v| v.as_str()).unwrap_or("float").to_string();
            let default = p.get("default").cloned().unwrap_or(Value::Null);
            out.push((name, label, ty, default));
        }
    }
    out
}

/// 在节点卡片内渲染脚本契约参数控件；返回是否有修改。
/// `locked` 为已接入连线的调制参数名：对应控件禁用（由连线信号驱动）。
fn draw_script_param_rows(
    ui: &mut egui::Ui,
    node_id: &str,
    defs: &[(String, String, String, Value)],
    params: &mut Map<String, Value>,
    z: f32,
    locked: &[String],
) -> bool {
    let row_w = ui.available_width().max(80.0);
    let lab_w = LABEL_W * z;
    let ctrl_h = CTRL_H * z;
    let gap = ROW_GAP * z;
    let content_w = (row_w - lab_w - gap).max(40.0);
    let mut changed = false;
    for (si, (name, label, ty, default)) in defs.iter().enumerate() {
        let cur = params.get(name).cloned().unwrap_or_else(|| default.clone());
        let mut val = cur.clone();
        let mut row_changed = false;
        let hint: Option<String> = None;
        let locked_row = locked.iter().any(|k| k == name);
        param_row(ui, PARAM_ROW_H * z, ("script_row", node_id, si), |ui| {
            let inner = ui.add_enabled_ui(!locked_row, |ui| {
                let text_size = (11.5 * z).max(8.0);
                match ty.as_str() {
                    "bool" => {
                        label_cell(ui, label, &hint, z, lab_w, ctrl_h);
                        ui.add_space(gap);
                        let mut b = v_bool(&val, false);
                        if ui.checkbox(&mut b, "").changed() {
                            val = json!(b);
                            row_changed = true;
                        }
                    }
                    "int" => {
                        label_cell(ui, label, &hint, z, lab_w, ctrl_h);
                        ui.add_space(gap);
                        let mut v = v_i64(&val, 0);
                        let old = v;
                        drag_value_fixed(
                            ui,
                            content_w,
                            ctrl_h,
                            ("script_int", node_id, si),
                            egui::DragValue::new(&mut v).speed(1.0),
                        );
                        if v != old {
                            val = json!(v);
                            row_changed = true;
                        }
                    }
                    "str" | "string" => {
                        label_cell(ui, label, &hint, z, lab_w, ctrl_h);
                        ui.add_space(gap);
                        let mut sv = v_str(&val);
                        ui.add_sized(
                            [content_w, ctrl_h],
                            egui::TextEdit::singleline(&mut sv)
                                .font(egui::FontId::proportional(text_size)),
                        );
                        if sv != v_str(&val) {
                            val = Value::String(sv);
                            row_changed = true;
                        }
                    }
                    _ => {
                        // float（脚本契约目前仅 float / int / bool / str 标量）
                        label_cell(ui, label, &hint, z, lab_w, ctrl_h);
                        ui.add_space(gap);
                        let mut v = v_f64(&val, 0.0);
                        let old = v;
                        let mut dv = egui::DragValue::new(&mut v)
                            .speed(0.01)
                            .max_decimals(3);
                        if let Value::Number(n) = &cur {
                            if n.is_i64() {
                                dv = dv.max_decimals(0).speed(1.0);
                            }
                        }
                        drag_value_fixed(
                            ui,
                            content_w,
                            ctrl_h,
                            ("script_float", node_id, si),
                            dv,
                        );
                        if (v - old).abs() > 1e-12 {
                            val = json!(v);
                            row_changed = true;
                        }
                    }
                }
            });
            if locked_row {
                let _ = inner
                    .response
                    .on_hover_text("该参数的控制输入已接入连线：由连线信号实时调制，断开连线后可手动调节");
            }
        });
        if row_changed {
            params.insert(name.clone(), val);
            changed = true;
        }
    }
    changed
}
