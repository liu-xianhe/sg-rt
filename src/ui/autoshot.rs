//! 内置自动截图模式（命令行 `--shots <目录>`）。
//!
//! 一次启动内按时间线切换界面状态（工具窗口停靠 / 浮空 / 拖动停靠区、两级菜单、
//! 节点右键菜单等），用 `ViewportCommand::Screenshot` 抓取整窗画面并保存为 PNG，
//! 完成后自动退出。用于快速核对布局与绘制效果，减少反复启动软件与手工截图的次数。

use super::app::{App, CtxMenu, MenuTarget};
use super::tools::{DockPlace, DockWin, ToolDrag};
use egui::{Context, ViewportCommand};
use std::collections::VecDeque;
use std::path::PathBuf;

pub struct AutoShot {
    dir: PathBuf,
    steps: VecDeque<Step>,
    timer_ms: f32,
    pending: Option<String>,
    done: bool,
}

enum Step {
    Do {
        wait_ms: u64,
        action: Box<dyn FnOnce(&mut App)>,
    },
    Shot {
        wait_ms: u64,
        name: String,
    },
    Quit {
        wait_ms: u64,
    },
}

impl AutoShot {
    pub fn is_done(&self) -> bool {
        self.done
    }

    pub fn new(dir: PathBuf) -> Self {
        let _ = std::fs::create_dir_all(&dir);
        let mut steps: VecDeque<Step> = VecDeque::new();

        macro_rules! act {
            ($wait:expr, $app:ident => $body:block) => {
                steps.push_back(Step::Do {
                    wait_ms: $wait,
                    action: Box::new(move |$app: &mut App| $body),
                });
            };
        }
        macro_rules! shot {
            ($wait:expr, $name:expr) => {
                steps.push_back(Step::Shot {
                    wait_ms: $wait,
                    name: $name.to_string(),
                });
            };
        }

        // 启动引擎，等待实时数据填满分析器
        act!(80, app => {
            if !app.is_running() {
                app.start_engine();
            }
        });
        shot!(1500, "01_canvas");

        // 消息输出停靠到底部（底部栏上方）
        act!(260, app => {
            app.set_tool_place(DockWin::Messages, DockPlace::Bottom);
        });
        shot!(360, "02_bottom_messages");

        // 双击频谱节点的等效路径：频谱放大窗停靠到底部
        act!(260, app => {
            if let Some(n) = app.project.nodes.iter().find(|n| n.ty == "analyzer") {
                let id = n.id.clone();
                app.open_spectrum_zoom(&id);
            }
        });
        shot!(650, "03_bottom_spectrum");

        // 频谱放大窗浮空
        act!(260, app => {
            app.set_tool_place(DockWin::Spectrum, DockPlace::Float);
            let i = DockWin::Spectrum.idx();
            app.tool_float[i].pos = app.canvas_rect.center() - egui::vec2(390.0, 250.0);
            app.tool_float[i].size = egui::vec2(780.0, 500.0);
            app.tool_float[i].force_pos = true;
        });
        shot!(420, "04_float_spectrum");

        // 模拟拖动浮空窗格：显示停靠区域（指针悬停在左侧区域）
        act!(220, app => {
            let canvas = app.canvas_rect;
            let i = DockWin::Spectrum.idx();
            app.tool_drag = Some(ToolDrag {
                win: DockWin::Spectrum,
                from: DockPlace::Float,
                size: app.tool_float[i].size,
                grab: egui::vec2(60.0, 14.0),
                pointer: egui::pos2(canvas.left() + 120.0, canvas.center().y),
                simulated: true,
            });
        });
        shot!(200, "05_drag_zone_left");

        // 指针移到下方停靠区域
        act!(220, app => {
            if let Some(d) = app.tool_drag.as_mut() {
                let canvas = app.canvas_rect;
                d.pointer = egui::pos2(canvas.center().x, canvas.bottom() - 70.0);
            }
        });
        shot!(200, "06_drag_zone_bottom");

        // 松开在左侧区域 → 停靠到左侧（底部仍保留消息输出窗）
        act!(220, app => {
            let canvas = app.canvas_rect;
            app.finish_tool_drag_at(egui::pos2(canvas.left() + 120.0, canvas.center().y));
        });
        shot!(380, "07_docked_left");

        // 节点右键菜单（分析仪：含“在频谱放大窗中查看”）
        act!(240, app => {
            if let Some(n) = app.project.nodes.iter().find(|n| n.ty == "analyzer") {
                app.open_ctx_menu(CtxMenu {
                    pos: app.canvas_rect.center() - egui::vec2(170.0, 170.0),
                    target: MenuTarget::Node(n.id.clone()),
                });
            }
        });
        shot!(240, "08_node_menu");

        // 画布两级多分类添加菜单（音频大类；按 id 动态定位，避免新增大类后下标变化）
        act!(240, app => {
            app.open_ctx_menu(CtxMenu {
                pos: egui::pos2(app.canvas_rect.left() + 90.0, app.canvas_rect.top() + 70.0),
                target: MenuTarget::Canvas,
            });
            app.catalog_top = super::taxonomy::TOP_GROUPS
                .iter()
                .position(|g| g.id == "audio")
                .unwrap_or(0);
            app.catalog_search.clear();
        });
        shot!(240, "09_add_menu");

        // 双窗并存：频谱在底部、消息输出浮空
        act!(240, app => {
            app.ctx_menu = None;
            app.set_tool_place(DockWin::Spectrum, DockPlace::Bottom);
            app.set_tool_place(DockWin::Messages, DockPlace::Float);
            let i = DockWin::Messages.idx();
            app.tool_float[i].pos =
                egui::pos2(app.canvas_rect.right() - 480.0, app.canvas_rect.top() + 80.0);
            app.tool_float[i].size = egui::vec2(460.0, 250.0);
            app.tool_float[i].force_pos = true;
        });
        shot!(320, "10_dual_windows");

        // 暂停：顶栏按钮变为「▶ 开始」，画布顶部提示已暂停；节点与电表保持最后一帧
        act!(240, app => {
            app.pause_engine();
        });
        shot!(320, "11_paused");

        // 复位：丢弃进度与节点状态回到起点，保持复位前的播放 / 暂停状态
        act!(240, app => {
            assert!(app.is_paused(), "第 11 步应处于暂停");
            app.reset_engine();
            assert!(app.is_paused(), "暂停态复位后必须保持暂停");
            app.resume_engine();
            app.reset_engine();
            assert!(app.is_playing(), "播放态复位后必须保持播放");
        });
        shot!(320, "12_reset_playing");

        // 频谱放大窗与节点「显示模式」同步：把分析仪切到「时域图」，放大窗随节点显示同一模式
        act!(220, app => {
            if let Some(n) = app.project.nodes.iter_mut().find(|n| n.ty == "analyzer") {
                n.params.insert("mode".into(), serde_json::json!("time"));
            }
            app.touch_params();
            app.set_tool_place(DockWin::Spectrum, DockPlace::Bottom);
            if let Some(n) = app.project.nodes.iter().find(|n| n.ty == "analyzer") {
                let id = n.id.clone();
                app.open_spectrum_zoom(&id);
            }
        });
        shot!(420, "13_mode_sync_time");

        // 参数输入端口前移到对应参数行前（名称为属性名「频率」），并接入 LFO 控制信号：
        // 已连接的参数（波形发生器的「频率」）不可手动调节，未连接的「幅度」仍可调
        act!(240, app => {
            app.ctx_menu = None;
            app.set_tool_place(DockWin::Messages, DockPlace::Hidden);
            app.set_tool_place(DockWin::Spectrum, DockPlace::Hidden);
            if !app.project.nodes.iter().any(|n| n.id == "lfo_demo") {
                app.project.nodes.push(crate::engine::Node {
                    id: "lfo_demo".into(),
                    ty: "lfo".into(),
                    name: Some("LFO · 调制".into()),
                    x: 30.0,
                    y: 470.0,
                    bypassed: false,
                    params: serde_json::from_value(serde_json::json!({
                        "wave": "sine", "freq": 1.5, "depth": 1.0, "offset": 0.0, "phase": 0.0
                    }))
                    .unwrap(),
                    script: None,
                });
            }
            app.connect("lfo_demo", "out", "gen", "mod:freq");
            app.selected_nodes.clear();
            app.view_touched = false;
            app.frame_pending = true;
        });
        shot!(480, "14_mod_ports_locked");

        // 自由拖动：节点可以拖出画布边界（不再被强行限制在画面内）
        act!(240, app => {
            app.view_zoom = 1.0;
            app.view_pan = egui::vec2(0.0, 0.0);
            app.view_touched = true;
            if let Some(n) = app.project.nodes.iter_mut().find(|n| n.ty == "iir") {
                n.x = -170.0;
                n.y = 70.0;
            }
            app.selected_nodes.clear();
        });
        shot!(320, "15_drag_can_exceed");

        // 缩放锚点保边：缩放到 2.0 倍时 clamp_pan_for_node 仍把节点完整拉回画布内
        act!(240, app => {
            if let Some(n) = app.project.nodes.iter_mut().find(|n| n.ty == "iir") {
                n.x = 350.0;
                n.y = 100.0;
            }
            app.view_zoom = 2.0;
            app.view_pan = egui::vec2(-1400.0, -900.0);
            app.view_touched = true;
            let id = app
                .project
                .nodes
                .iter()
                .find(|n| n.ty == "iir")
                .map(|n| n.id.clone())
                .unwrap_or_default();
            app.view_pan = app.clamp_pan_for_node(app.view_pan, &id, 2.0);
            app.selected_nodes = vec![id];
        });
        shot!(360, "16_zoom_stays_in_view");

        // 图表显示范围：滚轮调节（梅尔频谱放大到 2.5 倍并平移），节点卡片与频谱放大窗共享同一范围
        act!(260, app => {
            app.selected_nodes.clear();
            if let Some(n) = app.project.nodes.iter_mut().find(|n| n.ty == "analyzer") {
                n.params.insert("mode".into(), serde_json::json!("mel"));
            }
            app.touch_params();
            if let Some(id) = app
                .project
                .nodes
                .iter()
                .find(|n| n.ty == "analyzer")
                .map(|n| n.id.clone())
            {
                let v = app.chart_views.entry(id.clone()).or_default();
                v.mode = "mel".into();
                v.zoom = 2.5;
                v.cx = 0.5;
                v.cy = 0.55;
                app.open_spectrum_zoom(&id);
            }
            app.set_tool_place(DockWin::Spectrum, DockPlace::Bottom);
            app.view_touched = false;
            app.frame_pending = true;
        });
        shot!(650, "17_chart_range_zoom");

        // 其余图表：瀑布 / 示波 / 星座 / 电平的坐标轴、折线与强度色标
        for (mode, name) in [
            ("waterfall", "18_waterfall_axes"),
            ("waveform", "19_waveform_line"),
            ("constellation", "20_constellation_axes"),
            ("levels", "21_levels_axes"),
        ] {
            act!(240, app => {
                if let Some(n) = app.project.nodes.iter_mut().find(|n| n.ty == "analyzer") {
                    n.params.insert("mode".into(), serde_json::json!(mode));
                }
                app.touch_params();
                if let Some(id) = app
                    .project
                    .nodes
                    .iter()
                    .find(|n| n.ty == "analyzer")
                    .map(|n| n.id.clone())
                {
                    let v = app.chart_views.entry(id).or_default();
                    v.mode = mode.to_string();
                    v.reset();
                }
                app.set_tool_place(DockWin::Spectrum, DockPlace::Hidden);
                app.view_touched = false;
                app.frame_pending = true;
            });
            shot!(360, name);
        }

        // 采样参数可调：梅尔频谱切到 4096 点 FFT / 64 频带 / 48 历史行（卡片内「采样」组随模式显示）
        act!(260, app => {
            if let Some(n) = app.project.nodes.iter_mut().find(|n| n.ty == "analyzer") {
                n.params.insert("mode".into(), serde_json::json!("mel"));
                n.params.insert("fft_size".into(), serde_json::json!(4096));
                n.params.insert("mel_bands".into(), serde_json::json!(64));
                n.params.insert("mel_rows".into(), serde_json::json!(48));
            }
            app.touch_params();
            if let Some(id) = app
                .project
                .nodes
                .iter()
                .find(|n| n.ty == "analyzer")
                .map(|n| n.id.clone())
            {
                let v = app.chart_views.entry(id).or_default();
                v.mode = "mel".into();
                v.reset();
            }
            app.view_touched = false;
            app.frame_pending = true;
        });
        shot!(650, "22_sampling_adjust");

        // 右键「滤波器」大类：直接列出低通 / 高通 / 带通 / 陷波 / 架式均衡与 FIR 预设
        act!(220, app => {
            app.open_ctx_menu(CtxMenu {
                pos: egui::pos2(app.canvas_rect.left() + 90.0, app.canvas_rect.top() + 70.0),
                target: MenuTarget::Canvas,
            });
            app.catalog_search.clear();
            app.catalog_top = super::taxonomy::TOP_GROUPS
                .iter()
                .position(|g| g.id == "filter")
                .unwrap_or(1);
        });
        shot!(240, "23_filter_menu");

        // 从「滤波器」大类创建高通（预设 type=highpass）：与工程里的「高通 90 Hz」是同一种 iir 节点
        act!(220, app => {
            app.ctx_menu = None;
            let at = egui::pos2(app.canvas_rect.left() + 320.0, app.canvas_rect.bottom() - 180.0);
            let wp = app.screen_to_world(at);
            app.add_node_preset_at("iir", Some(("type", "highpass")), Some("高通"), Some(wp));
        });
        shot!(260, "24_filter_preset_added");

        // 预设节点与新建节点行为一致：修改默认工程里已有节点的频率 / 增益后，标题实时同步（不再写死「440 Hz」「1.8 kHz」）
        act!(220, app => {
            if let Some(n) = app.project.nodes.iter_mut().find(|n| n.id == "gen") {
                n.params.insert("freq".into(), serde_json::json!(27000000.0));
            }
            if let Some(n) = app.project.nodes.iter_mut().find(|n| n.id == "flt") {
                n.params.insert("freq".into(), serde_json::json!(9000000.0));
                n.params.insert("q".into(), serde_json::json!(9.7));
            }
            if let Some(n) = app.project.nodes.iter_mut().find(|n| n.id == "gain") {
                n.params.insert("gain_db".into(), serde_json::json!(-68.0));
            }
            app.touch_params();
            app.view_touched = false;
            app.frame_pending = true;
        });
        shot!(300, "25_dynamic_titles");

        // 右键「合成器」大类：振荡器 / 扫频 / AM·FM·PM 合成 / LFO / 包络 / 音色塑形
        act!(220, app => {
            app.open_ctx_menu(CtxMenu {
                pos: egui::pos2(app.canvas_rect.left() + 90.0, app.canvas_rect.top() + 70.0),
                target: MenuTarget::Canvas,
            });
            app.catalog_search.clear();
            app.catalog_top = super::taxonomy::TOP_GROUPS
                .iter()
                .position(|g| g.id == "synth")
                .unwrap_or(1);
        });
        shot!(240, "26_synth_menu");

        // 从「合成器」大类创建锯齿振荡器（预设 waveform=saw）：仍是工程里同一种 wave_gen 节点
        act!(220, app => {
            app.ctx_menu = None;
            app.add_node_preset_at("wave_gen", Some(("waveform", "saw")), Some("锯齿振荡器"), Some(egui::pos2(30.0, 760.0)));
        });
        shot!(260, "27_synth_created");

        // 右键「运算器」大类：算术与增益 / 分量与路由 / 非线性与整流 / 频域与采样率 / 测量与成形
        act!(220, app => {
            app.open_ctx_menu(CtxMenu {
                pos: egui::pos2(app.canvas_rect.left() + 90.0, app.canvas_rect.top() + 70.0),
                target: MenuTarget::Canvas,
            });
            app.catalog_search.clear();
            app.catalog_top = super::taxonomy::TOP_GROUPS
                .iter()
                .position(|g| g.id == "ops")
                .unwrap_or(3);
        });
        shot!(240, "28_ops_menu");

        // 从「运算器」大类创建全波整流（预设 mode=rect_full）：仍是工程里同一种 nonlinear 节点
        act!(220, app => {
            app.ctx_menu = None;
            app.add_node_preset_at("nonlinear", Some(("mode", "rect_full")), Some("全波整流"), Some(egui::pos2(370.0, 760.0)));
        });
        shot!(260, "29_ops_created");

        // 右键添加菜单搜索状态：左侧仍为类别，右侧跨类列出匹配结果
        act!(220, app => {
            app.open_ctx_menu(CtxMenu {
                pos: egui::pos2(app.canvas_rect.left() + 90.0, app.canvas_rect.top() + 70.0),
                target: MenuTarget::Canvas,
            });
            app.catalog_top = super::taxonomy::TOP_GROUPS
                .iter()
                .position(|g| g.id == "ops")
                .unwrap_or(3);
            app.catalog_search = "整流".into();
        });
        shot!(240, "30_menu_search");

        // 右键「多波形合成」大类：相加 / 相乘 / 叠加 / 最大值 / 最小值 / FFT合成
        act!(220, app => {
            app.open_ctx_menu(CtxMenu {
                pos: egui::pos2(app.canvas_rect.left() + 90.0, app.canvas_rect.top() + 70.0),
                target: MenuTarget::Canvas,
            });
            app.catalog_search.clear();
            app.catalog_top = super::taxonomy::TOP_GROUPS
                .iter()
                .position(|g| g.id == "combine")
                .unwrap_or(2);
        });
        shot!(240, "31_combine_menu");

        // 从该分类创建「相加」节点，接入两路正弦波并送到时域分析仪显示合成结果
        act!(260, app => {
            app.ctx_menu = None;
            app.add_node_preset_at("wave_combine", Some(("mode", "sum")), None, None);
            let comb_id = app.project.nodes.last().unwrap().id.clone();
            app.add_node_preset_at("wave_gen", None, None, None);
            let g1 = app.project.nodes.last().unwrap().id.clone();
            app.add_node_preset_at("wave_gen", None, None, None);
            let g2 = app.project.nodes.last().unwrap().id.clone();
            app.add_node_preset_at("analyzer", Some(("mode", "time")), None, None);
            let an = app.project.nodes.last().unwrap().id.clone();
            if let Some(n) = app.node_by_id_mut(&comb_id) {
                n.x = 430.0; n.y = 1150.0;
            }
            if let Some(n) = app.node_by_id_mut(&g1) {
                n.x = 30.0; n.y = 1120.0;
                n.params.insert("amp".into(), serde_json::json!(0.4));
            }
            if let Some(n) = app.node_by_id_mut(&g2) {
                n.x = 30.0; n.y = 1360.0;
                n.params.insert("freq".into(), serde_json::json!(880.0));
                n.params.insert("amp".into(), serde_json::json!(0.3));
            }
            if let Some(n) = app.node_by_id_mut(&an) {
                n.x = 840.0; n.y = 1150.0;
            }
            app.connect(&g1, "out", &comb_id, "in1");
            app.connect(&g2, "out", &comb_id, "in2");
            app.connect(&comb_id, "out", &an, "in");
            app.touch_structure();
            app.view_zoom = 0.8;
            app.view_pan = egui::vec2(30.0, 30.0 - 1100.0 * 0.8);
            app.view_touched = true;
        });
        shot!(300, "32_combine_created");

        // 恢复默认视图
        act!(200, app => {
            if let Some(n) = app.project.nodes.iter_mut().find(|n| n.ty == "iir") {
                n.x = 350.0;
                n.y = 100.0;
            }
            app.project.connections.retain(|c| c.from.node != "lfo_demo" && c.to.node != "lfo_demo");
            app.project.nodes.retain(|n| n.id != "lfo_demo");
            app.selected_nodes.clear();
            app.view_touched = false;
            app.frame_pending = true;
        });

        // 载入「阿波罗通信混声」案例：完整信号链预览
        act!(200, app => {
            app.load_preset("阿波罗通信混声");
            app.start_engine();
        });
        shot!(650, "33_apollo_comm_mix");

        // 右键「运算器」大类：展示新增的峰值归一化节点
        act!(200, app => {
            app.open_ctx_menu(CtxMenu {
                pos: egui::pos2(app.canvas_rect.left() + 90.0, app.canvas_rect.top() + 70.0),
                target: MenuTarget::Canvas,
            });
            app.catalog_search.clear();
            app.catalog_top = super::taxonomy::TOP_GROUPS
                .iter()
                .position(|g| g.id == "ops")
                .unwrap_or(5);
        });
        shot!(240, "34_apollo_new_nodes");

        // 右键「输入」大类：新增的「脉冲发射器」节点
        act!(200, app => {
            app.open_ctx_menu(CtxMenu {
                pos: egui::pos2(app.canvas_rect.left() + 90.0, app.canvas_rect.top() + 70.0),
                target: MenuTarget::Canvas,
            });
            app.catalog_search.clear();
            app.catalog_top = super::taxonomy::TOP_GROUPS
                .iter()
                .position(|g| g.id == "input")
                .unwrap_or(0);
        });
        shot!(240, "35_pulse_emitter_menu");

        // 创建脉冲发射器 → 时域分析仪，观察真实发射波形
        act!(260, app => {
            app.ctx_menu = None;
            app.add_node_preset_at("pulse_emitter", None, None, Some(egui::pos2(50.0, 140.0)));
            let pe = app.project.nodes.last().unwrap().id.clone();
            app.add_node_preset_at("analyzer", Some(("mode", "time")), None, Some(egui::pos2(480.0, 140.0)));
            let an = app.project.nodes.last().unwrap().id.clone();
            app.connect(&pe, "out", &an, "in");
            app.touch_structure();
            app.start_engine();
        });
        shot!(450, "36_pulse_emitter_running");

        // 右键「编辑器」大类：新增的「音程编辑器」节点
        act!(200, app => {
            app.open_ctx_menu(CtxMenu {
                pos: egui::pos2(app.canvas_rect.left() + 90.0, app.canvas_rect.top() + 70.0),
                target: MenuTarget::Canvas,
            });
            app.catalog_search.clear();
            app.catalog_top = super::taxonomy::TOP_GROUPS
                .iter()
                .position(|g| g.id == "editor")
                .unwrap_or(9);
        });
        shot!(240, "37_editor_menu");

        // 创建 440 Hz 正弦 → 音程编辑器 → 时域分析仪，试听默认示例旋律
        act!(260, app => {
            app.ctx_menu = None;
            app.add_node_preset_at("wave_gen", Some(("waveform", "sine")), None, Some(egui::pos2(30.0, 140.0)));
            let gen = app.project.nodes.last().unwrap().id.clone();
            app.add_node_preset_at("melody_editor", None, None, Some(egui::pos2(350.0, 140.0)));
            let mel = app.project.nodes.last().unwrap().id.clone();
            app.add_node_preset_at("analyzer", Some(("mode", "time")), None, Some(egui::pos2(710.0, 140.0)));
            let an = app.project.nodes.last().unwrap().id.clone();
            if let Some(n) = app.node_by_id_mut(&gen) {
                n.params.insert("freq".into(), serde_json::json!(440.0));
                n.params.insert("amp".into(), serde_json::json!(0.5));
            }
            app.connect(&gen, "out", &mel, "in");
            app.connect(&mel, "out", &an, "in");
            app.touch_structure();
            app.start_engine();
        });
        shot!(350, "38_melody_editor_running");

        // 打开音程编辑器钢琴卷帘窗口
        act!(200, app => {
            if let Some(n) = app.project.nodes.iter().find(|n| n.ty == "melody_editor") {
                app.open_editor_win(DockWin::Melody, n.id.clone());
            }
        });
        shot!(300, "39_melody_piano_roll");

        // 音程编辑器最大化（窗口固定 id，编辑时不再跳位）
        act!(200, app => {
            app.set_win_maximized(DockWin::Melody, true);
        });
        shot!(260, "40_melody_maximized");

        // 还原并关闭音程窗口，打开编辑器分类查看音轨编辑器
        act!(200, app => {
            app.set_win_maximized(DockWin::Melody, false);
            app.close_win(DockWin::Melody);
            app.ctx_menu = Some(super::app::CtxMenu {
                pos: egui::pos2(420.0, 360.0),
                target: super::app::MenuTarget::Canvas,
            });
            app.catalog_search.clear();
            app.catalog_top = super::taxonomy::TOP_GROUPS
                .iter()
                .position(|g| g.id == "editor")
                .unwrap_or(9);
        });
        shot!(260, "41_track_editor_menu");

        // 创建 440 Hz 正弦 → 音轨编辑器 → 时域分析仪，试听默认三轨编曲
        act!(260, app => {
            app.ctx_menu = None;
            app.add_node_preset_at("wave_gen", Some(("waveform", "sine")), None, Some(egui::pos2(30.0, 140.0)));
            let gen = app.project.nodes.last().unwrap().id.clone();
            app.add_node_preset_at("track_editor", None, None, Some(egui::pos2(350.0, 140.0)));
            let tr = app.project.nodes.last().unwrap().id.clone();
            app.add_node_preset_at("analyzer", Some(("mode", "time")), None, Some(egui::pos2(710.0, 140.0)));
            let an = app.project.nodes.last().unwrap().id.clone();
            if let Some(n) = app.node_by_id_mut(&gen) {
                n.params.insert("freq".into(), serde_json::json!(440.0));
                n.params.insert("amp".into(), serde_json::json!(0.5));
            }
            app.connect(&gen, "out", &tr, "in");
            app.connect(&tr, "out", &an, "in");
            app.touch_structure();
            app.start_engine();
        });
        shot!(350, "42_track_editor_running");

        // 打开音轨编辑器多轨时间轴窗口
        act!(200, app => {
            if let Some(n) = app.project.nodes.iter().find(|n| n.ty == "track_editor") {
                app.open_editor_win(DockWin::Track, n.id.clone());
            }
        });
        shot!(300, "43_track_timeline");

        // 音轨编辑器最大化
        act!(200, app => {
            app.set_win_maximized(DockWin::Track, true);
        });
        shot!(260, "44_track_maximized");

        // 新建 Python 脚本节点：脚本编辑器语法高亮（浮空）
        act!(220, app => {
            app.set_win_maximized(DockWin::Track, false);
            app.close_win(DockWin::Track);
            app.ctx_menu = None;
            app.add_script_node("process");
        });
        shot!(320, "45_script_highlight");

        // 脚本编辑器最大化
        act!(200, app => {
            app.set_win_maximized(DockWin::Script, true);
        });
        shot!(260, "46_script_maximized");

        // 脚本编辑器停靠到右侧，同时消息输出停靠到底部：全部窗口统一停靠
        act!(200, app => {
            app.set_win_maximized(DockWin::Script, false);
            app.set_tool_place(DockWin::Script, DockPlace::Right);
            app.set_tool_place(DockWin::Messages, DockPlace::Bottom);
        });
        shot!(320, "47_all_windows_docked");

        // 直接关闭脚本编辑器：窗口栏中同步消失
        act!(200, app => {
            app.close_win(DockWin::Script);
        });
        shot!(260, "48_script_closed");

        // 音程编辑器停靠到左侧，验证编辑器窗口同样可停靠
        act!(200, app => {
            if let Some(n) = app.project.nodes.iter().find(|n| n.ty == "melody_editor") {
                app.open_editor_win(DockWin::Melody, n.id.clone());
            }
            app.set_tool_place(DockWin::Melody, DockPlace::Left);
        });
        shot!(300, "49_melody_docked_left");

        // 载入「16-QAM 星座观测」案例：理想星座与噪声+相位旋转星座对比
        act!(240, app => {
            for w in DockWin::ALL {
                app.close_win(w);
            }
            app.load_preset("16-QAM 星座观测");
            app.start_engine();
        });
        shot!(900, "50_constellation_case");

        // 星座图放大：点云簇更清晰
        act!(220, app => {
            let ids: Vec<String> = app
                .project
                .nodes
                .iter()
                .filter(|n| n.ty == "analyzer")
                .map(|n| n.id.clone())
                .collect();
            for id in ids {
                app.chart_views.entry(id).or_default().zoom = 1.35;
            }
            app.view_zoom = 1.25;
            app.view_pan = egui::vec2(40.0, 30.0);
            app.view_touched = true;
        });
        shot!(650, "51_constellation_zoomed");

        // 载入「AM 无线电图像传输」案例，等待一帧 SSTV（约 7.8 s）解码完成
        act!(240, app => {
            for w in DockWin::ALL {
                app.close_win(w);
            }
            app.load_preset("AM 无线电图像传输");
            app.start_engine();
        });
        shot!(1200, "52_am_radio_case");
        act!(7200, app => {
            if let Some(n) = app.project.nodes.iter().find(|n| n.ty == "radio_image_decoder") {
                app.open_editor_win(DockWin::Image, n.id.clone());
            }
        });
        shot!(500, "53_am_decoded_image");

        // 载入「FM 无线电图像传输」案例，展示解码图像并最大化
        act!(240, app => {
            for w in DockWin::ALL {
                app.close_win(w);
            }
            app.load_preset("FM 无线电图像传输");
            app.start_engine();
        });
        shot!(1200, "54_fm_radio_case");
        act!(7200, app => {
            if let Some(n) = app.project.nodes.iter().find(|n| n.ty == "radio_image_decoder") {
                app.open_editor_win(DockWin::Image, n.id.clone());
            }
            app.set_win_maximized(DockWin::Image, true);
        });
        shot!(500, "55_fm_decoded_image_maximized");

        // 李萨如图形：立体声 90° 相位差源 → 分析仪节点卡片显示 X/Y 轨迹（近似圆形）
        act!(240, app => {
            for w in DockWin::ALL {
                app.close_win(w);
            }
            app.project = crate::ui::presets::empty();
            app.project.name = "李萨如图形演示".into();
            app.project.nodes.push(crate::engine::Node {
                id: "liss_src".into(),
                ty: "hum_gen".into(),
                name: None,
                x: 140.0,
                y: 220.0,
                bypassed: false,
                params: serde_json::from_value(serde_json::json!({
                    "freq": 220.0, "level": 0.5, "h2": 0.2, "h3": 0.05, "h4": 0.0,
                    "phase_deg": 0.0, "lr_phase_deg": 90.0, "fs": 48000.0, "channels": 2
                }))
                .unwrap(),
                script: None,
            });
            app.project.nodes.push(crate::engine::Node {
                id: "liss_scope".into(),
                ty: "analyzer".into(),
                name: None,
                x: 520.0,
                y: 220.0,
                bypassed: false,
                params: serde_json::from_value(serde_json::json!({
                    "mode": "lissajous", "lissajous_points": 2048, "lissajous_delay": 64
                }))
                .unwrap(),
                script: None,
            });
            app.connect("liss_src", "out", "liss_scope", "in");
            app.start_engine();
            app.view_zoom = 1.0;
            app.view_pan = egui::vec2(0.0, 0.0);
            app.view_touched = false;
        });
        shot!(1200, "56_lissajous_node_card");

        // 频谱放大窗的「李萨如」快捷切换：浮空放大窗与节点模式同步展示完整 X/Y 轨迹
        act!(240, app => {
            app.open_spectrum_zoom("liss_scope");
            app.set_tool_place(DockWin::Spectrum, DockPlace::Float);
            let i = DockWin::Spectrum.idx();
            app.tool_float[i].pos =
                egui::pos2(app.canvas_rect.left() + 700.0, app.canvas_rect.top() + 90.0);
            app.tool_float[i].size = egui::vec2(560.0, 460.0);
            app.tool_float[i].force_pos = true;
            app.chart_views.entry("liss_scope".into()).or_default().zoom = 1.0;
        });
        shot!(600, "57_lissajous_zoom_window");

        // ---- 新节点与 AM/FM 四案例（58 ~ 66）----

        // 58：波形记录器节点：从播放开始持续记录扫频波形
        act!(240, app => {
            app.shutdown_engine();
            app.project = crate::ui::presets::empty();
            app.project.name = "波形记录器与 3D 频谱".into();
            app.project.nodes.push(crate::engine::Node {
                id: "sweep_src".into(), ty: "sweep_pulse".into(), name: None,
                x: 40.0, y: 60.0, bypassed: false,
                params: serde_json::from_value(serde_json::json!({
                    "kind": "linear", "f0": 200.0, "f1": 9000.0, "sweep_ms": 1400.0, "amp": 0.55
                })).unwrap(),
                script: None,
            });
            app.project.nodes.push(crate::engine::Node {
                id: "rec".into(), ty: "recorder".into(), name: None,
                x: 380.0, y: 40.0, bypassed: false,
                params: serde_json::from_value(serde_json::json!({
                    "record_rate": 8000.0, "capacity_s": 600.0, "fft_size": 1024, "wf_cols": 128
                })).unwrap(),
                script: None,
            });
            app.project.nodes.push(crate::engine::Node {
                id: "out".into(), ty: "device_output".into(), name: None,
                x: 380.0, y: 260.0, bypassed: false,
                params: serde_json::from_value(serde_json::json!({ "gain_db": -6.0 })).unwrap(),
                script: None,
            });
            app.connect("sweep_src", "out", "rec", "in");
            app.connect("sweep_src", "out", "out", "in");
            app.start_engine();
            app.view_zoom = 1.0;
            app.view_pan = egui::vec2(0.0, 0.0);
            app.view_touched = false;
        });
        shot!(1600, "58_recorder_node_card");

        // 59：波形记录器窗口（长时时域包络 + 瀑布图）
        act!(240, app => {
            app.open_editor_win(DockWin::Recorder, "rec".into());
            let i = DockWin::Recorder.idx();
            app.tool_float[i].pos = egui::pos2(app.canvas_rect.left() + 120.0, app.canvas_rect.top() + 90.0);
            app.tool_float[i].size = egui::vec2(760.0, 520.0);
        });
        shot!(1500, "59_recorder_window");

        // 60：放大细节波形并横向滚动查看
        act!(240, app => {
            let v = app.recorder_views.entry("rec".into()).or_default();
            v.zoom = 8.0;
            v.follow = false;
            v.start_s = 0.35;
        });
        shot!(900, "60_recorder_zoom_detail");

        // 61：3D 时域频谱图节点与浮空窗口
        act!(240, app => {
            app.project.nodes.push(crate::engine::Node {
                id: "spec3d".into(), ty: "spectrogram3d".into(), name: None,
                x: 720.0, y: 40.0, bypassed: false,
                params: serde_json::from_value(serde_json::json!({
                    "fft_size": 1024, "wf_cols": 128
                })).unwrap(),
                script: None,
            });
            app.connect("sweep_src", "out", "spec3d", "in");
            app.open_editor_win(DockWin::Spec3D, "spec3d".into());
            let i = DockWin::Spec3D.idx();
            app.tool_float[i].pos = egui::pos2(app.canvas_rect.left() + 160.0, app.canvas_rect.top() + 60.0);
            app.tool_float[i].size = egui::vec2(780.0, 520.0);
        });
        shot!(1500, "61_spectrogram3d_window");

        // 62：八度升降处理节点（升降八度参数与实时读数）
        act!(240, app => {
            app.load_preset("实时音频链");
            let out_id = app.project.nodes.iter().find(|n| n.ty == "device_output").map(|n| n.id.clone());
            app.project.nodes.push(crate::engine::Node {
                id: "oct_src".into(), ty: "wave_gen".into(), name: None,
                x: 40.0, y: 460.0, bypassed: false,
                params: serde_json::from_value(serde_json::json!({
                    "waveform": "sine", "freq": 440.0, "amp": 0.35
                })).unwrap(),
                script: None,
            });
            app.project.nodes.push(crate::engine::Node {
                id: "oct".into(), ty: "octave_shift".into(), name: None,
                x: 360.0, y: 460.0, bypassed: false,
                params: serde_json::from_value(serde_json::json!({
                    "direction": "up", "octaves": 1.0, "mix": 1.0, "gain": 1.0
                })).unwrap(),
                script: None,
            });
            app.connect("oct_src", "out", "oct", "in");
            if let Some(id) = out_id { app.connect("oct", "out", &id, "in"); }
            app.start_engine();
            app.view_zoom = 0.85;
            app.view_pan = egui::vec2(0.0, 0.0);
            app.view_touched = false;
        });
        shot!(1000, "62_octave_shift_node");

        // 63 ~ 66：AM / FM 调制与解调四个案例
        for (idx, case, probe) in [
            (63usize, "AM 调制（音频→已调信号）", "spec"),
            (64usize, "FM 调制（音频→已调信号）", "spec"),
            (65usize, "AM 解调（已调信号→声音）", "scope"),
            (66usize, "FM 解调（已调信号→声音）", "scope"),
        ] {
            let name = format!("{idx:02}_{}", match idx { 63 => "am_modulation", 64 => "fm_modulation", 65 => "am_demodulation", _ => "fm_demodulation" });
            let probe = probe.to_string();
            act!(240, app => {
                app.load_preset(case);
                app.start_engine();
                app.open_spectrum_zoom(&probe);
                app.set_tool_place(DockWin::Spectrum, DockPlace::Float);
                let i = DockWin::Spectrum.idx();
                app.tool_float[i].pos = egui::pos2(app.canvas_rect.left() + 760.0, app.canvas_rect.top() + 80.0);
                app.tool_float[i].size = egui::vec2(520.0, 380.0);
                app.view_zoom = 0.78;
                app.view_pan = egui::vec2(0.0, 0.0);
                app.view_touched = false;
            });
            shot!(1200, name.as_str());
        }

        // 67：3D 视图旋转后的视角（对应右键拖动旋转效果）
        act!(240, app => {
            app.shutdown_engine();
            app.project = crate::ui::presets::empty();
            app.project.name = "3D 旋转与长时录制".into();
            app.project.nodes.push(crate::engine::Node {
                id: "sweep_src".into(), ty: "sweep_pulse".into(), name: None,
                x: 40.0, y: 60.0, bypassed: false,
                params: serde_json::from_value(serde_json::json!({
                    "kind": "linear", "f0": 200.0, "f1": 9000.0, "sweep_ms": 1400.0, "amp": 0.55
                })).unwrap(),
                script: None,
            });
            app.project.nodes.push(crate::engine::Node {
                id: "rec".into(), ty: "recorder".into(), name: None,
                x: 380.0, y: 40.0, bypassed: false,
                params: serde_json::from_value(serde_json::json!({
                    "record_rate": 8000.0, "capacity_s": 600.0, "fft_size": 1024, "wf_cols": 128
                })).unwrap(),
                script: None,
            });
            app.project.nodes.push(crate::engine::Node {
                id: "spec3d".into(), ty: "spectrogram3d".into(), name: None,
                x: 720.0, y: 40.0, bypassed: false,
                params: serde_json::from_value(serde_json::json!({
                    "fft_size": 1024, "wf_cols": 128
                })).unwrap(),
                script: None,
            });
            app.connect("sweep_src", "out", "rec", "in");
            app.connect("sweep_src", "out", "spec3d", "in");
            app.start_engine();
            app.open_editor_win(DockWin::Spec3D, "spec3d".into());
            let i = DockWin::Spec3D.idx();
            app.tool_float[i].pos = egui::pos2(app.canvas_rect.left() + 160.0, app.canvas_rect.top() + 60.0);
            app.tool_float[i].size = egui::vec2(780.0, 520.0);
            let v = app.spec3d_views.entry("spec3d".into()).or_default();
            v.yaw = 138.0;
            v.pitch = 62.0;
            v.zoom = 1.12;
            v.depth_s = 1.0;
            app.view_zoom = 1.0;
            app.view_pan = egui::vec2(0.0, 0.0);
            app.view_touched = false;
        });
        shot!(1600, "67_spec3d_rotated");

        // 68：长时间录制后记录器窗口高度保持稳定（不随记录过程自动增高）
        act!(240, app => {
            app.open_editor_win(DockWin::Recorder, "rec".into());
            let i = DockWin::Recorder.idx();
            app.tool_float[i].pos = egui::pos2(app.canvas_rect.left() + 120.0, app.canvas_rect.top() + 90.0);
            app.tool_float[i].size = egui::vec2(760.0, 520.0);
        });
        shot!(3600, "68_recorder_stable_height");

        // 69：右键「输入」菜单，展示新增的「系统内部声音输入」节点
        act!(240, app => {
            app.shutdown_engine();
            app.project = crate::ui::presets::empty();
            app.project.name = "系统内部声音输入".into();
            app.set_tool_place(DockWin::Spectrum, DockPlace::Hidden);
            app.start_engine();
            app.view_zoom = 1.0;
            app.view_pan = egui::vec2(0.0, 0.0);
            app.view_touched = false;
            app.open_ctx_menu(CtxMenu {
                pos: egui::pos2(app.canvas_rect.left() + 90.0, app.canvas_rect.top() + 70.0),
                target: MenuTarget::Canvas,
            });
            app.catalog_search.clear();
            app.catalog_top = 0;
        });
        shot!(260, "69_system_audio_input_menu");

        // 70：「系统内部声音观测」案例：WASAPI 环回输入 → 频谱 / 波形记录器
        act!(240, app => {
            app.ctx_menu = None;
            app.load_preset("系统内部声音观测");
            app.start_engine();
            app.view_zoom = 0.85;
            app.view_pan = egui::vec2(0.0, 0.0);
            app.view_touched = false;
        });
        shot!(1200, "70_system_audio_capture");

        // 71：「五度图与音程检测」案例：乐谱音程输出 + YIN 基频检测 → 两张五度图
        act!(240, app => {
            app.load_preset("五度图与音程检测");
            app.start_engine();
            app.view_zoom = 0.72;
            app.view_pan = egui::vec2(0.0, 0.0);
            app.view_touched = false;
        });
        shot!(1600, "71_fifth_circle_canvas");

        // 72：五度图独立窗口（实时检测结果：E5 相对 A4 = 纯五度）
        act!(240, app => {
            if let Some(n) = app.project.nodes.iter().find(|n| n.id == "f_det") {
                app.open_editor_win(DockWin::Fifth, n.id.clone());
            }
        });
        shot!(700, "72_fifth_circle_window");

        // 73：五度图窗口最大化（乐谱音程）
        act!(240, app => {
            if let Some(n) = app.project.nodes.iter().find(|n| n.id == "f_editor") {
                app.open_editor_win(DockWin::Fifth, n.id.clone());
            }
            app.set_win_maximized(DockWin::Fifth, true);
        });
        shot!(900, "73_fifth_circle_maximized");

        // 74：「音程缓存与乐谱反算」案例画布（乐谱 → 检测 → 五度图弧线连线 + 音程缓存器）
        act!(240, app => {
            app.set_win_maximized(DockWin::Fifth, false);
            app.close_win(DockWin::Fifth);
            app.load_preset("音程缓存与乐谱反算");
            app.start_engine();
            app.view_zoom = 0.6;
            app.view_pan = egui::vec2(0.0, 0.0);
            app.view_touched = false;
        });
        shot!(2400, "74_interval_buffer_canvas");

        // 75：五度图独立窗口（暂留 + 弧线变化连线，连线保留 24 条）
        act!(240, app => {
            if let Some(n) = app.project.nodes.iter().find(|n| n.id == "fifth") {
                app.open_editor_win(DockWin::Fifth, n.id.clone());
            }
        });
        shot!(900, "75_fifth_circle_links");

        // 76：音程缓存器窗口（检测出的音符钢琴卷帘时间轴）
        act!(240, app => {
            app.close_win(DockWin::Fifth);
            if let Some(n) = app.project.nodes.iter().find(|n| n.id == "buf") {
                app.open_editor_win(DockWin::IntervalBuffer, n.id.clone());
            }
        });
        shot!(1200, "76_interval_buffer_window");

        // 77：「眼图观测（QPSK / 16-QAM）」案例画布（理想 / 加噪 / ISI 三路对比）
        act!(240, app => {
            app.close_win(DockWin::IntervalBuffer);
            app.load_preset("眼图观测（QPSK / 16-QAM）");
            app.start_engine();
            app.view_zoom = 0.56;
            app.view_pan = egui::vec2(0.0, 0.0);
            app.view_touched = false;
        });
        shot!(2400, "77_eye_diagram_canvas");

        // 78：眼图放大窗（理想 QPSK 单眼，判决点虚线与 UI 刻度）
        act!(240, app => {
            app.open_spectrum_zoom("eye_ideal");
            app.set_tool_place(DockWin::Spectrum, DockPlace::Float);
            let i = DockWin::Spectrum.idx();
            app.tool_float[i].pos = egui::pos2(app.canvas_rect.left() + 700.0, app.canvas_rect.top() + 80.0);
            app.tool_float[i].size = egui::vec2(620.0, 440.0);
        });
        shot!(1600, "78_eye_diagram_zoom");

        // 79：「示波器暂留叠加」案例画布（暂留 8 层逐次变淡 vs 仅最新单次采集）
        act!(240, app => {
            app.close_win(DockWin::Spectrum);
            app.load_preset("示波器暂留叠加");
            app.start_engine();
            app.view_zoom = 0.62;
            app.view_pan = egui::vec2(0.0, 0.0);
            app.view_touched = false;
        });
        shot!(2600, "79_oscilloscope_canvas");

        // 80：示波器独立窗口（放大查看多层叠加与渐淡、网格与坐标轴）
        act!(240, app => {
            app.open_editor_win(DockWin::Scope, "scope_p".into());
        });
        shot!(1600, "80_oscilloscope_window");

        steps.push_back(Step::Quit { wait_ms: 260 });
        Self {
            dir,
            steps,
            timer_ms: 0.0,
            pending: None,
            done: false,
        }
    }

    pub fn tick(&mut self, app: &mut App, ctx: &Context, dt_ms: f32) {
        if self.done {
            return;
        }
        ctx.request_repaint();

        // 上一帧请求的截图结果通过 Event::Screenshot 返回
        if let Some(name) = self.pending.clone() {
            let image = ctx.input(|i| {
                i.events.iter().find_map(|e| match e {
                    egui::Event::Screenshot { image, .. } => Some(image.clone()),
                    _ => None,
                })
            });
            if let Some(img) = image {
                let path = self.dir.join(format!("{name}.png"));
                let [w, h] = img.size;
                let mut bytes: Vec<u8> = Vec::with_capacity(w * h * 4);
                for c in &img.pixels {
                    bytes.extend_from_slice(&c.to_array());
                }
                match image::save_buffer(&path, &bytes, w as u32, h as u32, image::ExtendedColorType::Rgba8) {
                    Ok(()) => app.log(super::tools::LogLevel::Info, format!("自动截图：{}（{w}×{h}）", path.display())),
                    Err(e) => app.log(super::tools::LogLevel::Error, format!("自动截图保存失败：{e}")),
                }
                self.pending = None;
                self.timer_ms = 0.0;
            } else {
                return;
            }
        }

        self.timer_ms += dt_ms;
        loop {
            let Some(step) = self.steps.front() else {
                self.done = true;
                ctx.send_viewport_cmd(ViewportCommand::Close);
                return;
            };
            let wait = match step {
                Step::Do { wait_ms, .. } | Step::Shot { wait_ms, .. } | Step::Quit { wait_ms } => {
                    *wait_ms as f32
                }
            };
            if self.timer_ms < wait {
                break;
            }
            self.timer_ms -= wait;
            match self.steps.pop_front() {
                Some(Step::Do { action, .. }) => action(app),
                Some(Step::Shot { name, .. }) => {
                    ctx.send_viewport_cmd(ViewportCommand::Screenshot);
                    self.pending = Some(name);
                    break;
                }
                Some(Step::Quit { .. }) => {
                    self.done = true;
                    ctx.send_viewport_cmd(ViewportCommand::Close);
                    return;
                }
                None => break,
            }
        }
    }
}
