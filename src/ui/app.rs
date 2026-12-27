//! 应用状态、实时引擎生命周期、顶部 / 底部栏与工程文件操作。

use super::autoshot::AutoShot;
use super::perf::PerfMonitor;
use super::presets;
use super::tools::{classify_message, DockPlace, DockWin, LogEntry, LogLevel, SpectrumZoomState, ToolDrag, ToolFloat};
use super::theme;
use super::theme::*;
use super::widgets;
use egui::Color32;
use crate::audio::{self, AudioIn, AudioOut};
use crate::bus;
use crate::engine::catalog::{self, node_def, value_label};
use crate::engine::compile::{self, Analysis};
use crate::engine::rt::{self, EngineHandle, Telemetry};
use crate::engine::*;
use crate::scripting;
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::AtomicU64;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// 实时输出目标（在「音频输出（声卡）」节点卡片内选择）。
/// 目前只有声卡设备与空设备时钟；`Device(标识)` 由具体输出后端解释，
/// 后续接入网络推流 / 虚拟设备等非声卡输出时在此追加分支即可，界面无需改动。
#[derive(Clone, Debug, PartialEq)]
pub enum OutputChoice {
    /// 系统默认输出设备
    Default,
    /// 具名输出设备（当前为声卡名称，以后可扩展为其他后端的设备标识）
    Device(String),
    /// 空设备：仅墙钟时钟驱动、输出静音（无声卡环境调试）
    Null,
}

impl OutputChoice {
    pub fn label(&self) -> String {
        match self {
            OutputChoice::Default => "默认输出设备".into(),
            OutputChoice::Device(n) => n.clone(),
            OutputChoice::Null => "空设备（墙钟时钟，静音）".into(),
        }
    }
}

/// 输出设备下拉条目：选项、显示名、类型标签（声卡 / 空设备时钟 / 以后的其他后端）。
pub type OutputDeviceOption = (OutputChoice, String, &'static str);

#[derive(Default, Clone)]
pub enum Drag {
    #[default]
    None,
    /// 左键拖动选中的节点：记录按下时的世界坐标与各选中节点的原始位置（可同时移动多选节点）
    Node {
        press_world: egui::Pos2,
        origins: Vec<(String, f64, f64)>,
    },
    /// 左键从端口拖出 / 拖入连线
    Link {
        node: String,
        port: String,
        from_output: bool,
    },
    /// 左键在空白处拖动框选节点
    Marquee {
        start: egui::Pos2,
        current: egui::Pos2,
        additive: bool,
    },
}

/// 右键按下状态：右键拖动平移画布，未移动的右键单点则在松开时打开节点 / 连线 / 画布菜单。
#[derive(Clone, Debug)]
pub struct RightPress {
    pub start: egui::Pos2,
    pub start_pan: egui::Vec2,
    pub moved: bool,
}

#[derive(Clone, Debug)]
pub enum MenuTarget {
    Node(String),
    Link(String),
    Canvas,
}

#[derive(Clone, Debug)]
pub struct CtxMenu {
    pub pos: egui::Pos2,
    pub target: MenuTarget,
}

pub struct App {
    pub project: Project,
    pub project_path: Option<PathBuf>,
    pub analysis: Analysis,
    pub analysis_dirty: bool,
    pub saved: bool,

    /// 多选节点（左键框选 / Shift、Ctrl 点击累加）；最后一个为最近选中
    pub selected_nodes: Vec<String>,
    pub selected_conn: Option<String>,
    /// 单击一个已处于多选中的节点时，若松开时没有拖动则收敛为单选
    pub pending_single_select: Option<String>,
    pub right_press: Option<RightPress>,

    pub view_pan: egui::Vec2,
    pub view_zoom: f32,
    /// 用户是否手动平移/缩放过画布（手动操作后窗口尺寸变化不再自动重新取景）
    pub view_touched: bool,
    /// 上一次自动取景时的画布尺寸
    pub view_frame_size: egui::Vec2,
    pub view_initialized: bool,
    pub frame_pending: bool,
    pub canvas_rect: egui::Rect,
    /// 滚轮缩放累计量（按档位切换，避免连续缩放导致卡片内控件抖动）
    pub zoom_accum: f32,
    /// 电脑性能采样（底栏显示）
    pub perf: PerfMonitor,

    /// 全部窗口的停靠位置：直接关闭 / 左 / 右 / 底 / 浮空
    pub tool_messages: DockPlace,
    pub tool_spectrum: DockPlace,
    pub tool_script: DockPlace,
    pub tool_melody: DockPlace,
    pub tool_track: DockPlace,
    pub tool_image: DockPlace,
    pub tool_help: DockPlace,
    pub tool_recorder: DockPlace,
    pub tool_spec3d: DockPlace,
    pub tool_fifth: DockPlace,
    pub tool_interval_buffer: DockPlace,
    pub tool_scope: DockPlace,
    /// 与波形记录器 / 3D 时域频谱图 / 五度图 / 音程缓存器 / 示波器窗口绑定的节点 id
    pub recorder_node: Option<String>,
    pub spec3d_node: Option<String>,
    pub fifth_node: Option<String>,
    pub interval_buffer_node: Option<String>,
    pub scope_node: Option<String>,
    /// 波形记录器 / 3D 频谱图 / 音程缓存器 / 示波器各自的视图状态（缩放 / 滚动 / 视角）
    pub recorder_views: HashMap<String, super::recorder_ui::RecorderView>,
    pub spec3d_views: HashMap<String, super::spec3d_ui::Spec3DView>,
    pub interval_roll_views: HashMap<String, super::interval_buffer_ui::IntervalRollView>,
    pub scope_views: HashMap<String, super::oscilloscope_ui::ScopeView>,
    /// 底栏窗口开关 / 底部停靠面板当前显示的活动窗口
    pub active_tool: DockWin,
    /// 消息输出记录（操作与报错）
    pub msg_log: Vec<LogEntry>,
    /// 消息过滤：0 全部 / 1 信息 / 2 警告 / 3 错误
    pub msg_filter: usize,
    /// 频谱放大窗当前观测的节点 id 与视图状态
    pub spectrum_zoom_node: Option<String>,
    pub spectrum_zoom: SpectrumZoomState,
    /// 分析仪节点实时图表的显示范围（滚轮调节，节点卡片与频谱放大窗共享）
    pub chart_views: HashMap<String, widgets::ChartView>,
    /// 已写入消息窗的诊断信息（避免每帧重复记录）
    pub logged_issues: std::collections::HashSet<String>,
    /// 右键添加节点菜单当前选择的一级大类索引
    pub catalog_top: usize,
    /// 每次打开右键菜单递增，使菜单位置/尺寸不继承上一个菜单（避免滚动区域被旧高度限制）
    pub ctx_menu_serial: u32,
    /// 全部窗口的浮空位置 / 尺寸、最大化与拖动停靠状态
    pub tool_float: [ToolFloat; 12],
    pub tool_maximized: [bool; 12],
    pub tool_drag: Option<ToolDrag>,
    pub tool_bottom_h: f32,
    pub tool_side_w: f32,
    /// 自动截图模式（`--shots <目录>`）：一次启动内切换状态并保存多张截图
    pub autoshot: Option<AutoShot>,

    pub drag: Drag,
    pub ctx_menu: Option<CtxMenu>,
    /// 当前右键菜单浮层的屏幕区域（避免点击菜单内部被画布当作空白点击而关闭菜单）
    pub ctx_menu_rect: egui::Rect,

    pub engine: Option<EngineHandle>,
    pub telemetry: Arc<Mutex<Telemetry>>,
    pub tel: Telemetry,
    pub audio_out: Option<AudioOut>,
    pub audio_in: Option<AudioIn>,
    /// 系统内部声音环回采集流（WASAPI loopback）
    pub audio_loopback: Option<AudioIn>,
    pub output_choices: Vec<String>,
    pub output_choice: OutputChoice,
    pub device_note: String,
    pub pending_rebuild: Option<Instant>,
    pub rebuild_force: bool,
    /// 下次 start_engine 是否以暂停态启动（复位保持暂停时用，避免启动瞬间推进采样）
    pub launch_paused: bool,
    pub smooth: HashMap<String, (f32, f32)>,
    pub last_frame: Instant,

    pub catalog_search: String,
    /// 正在脚本编辑器窗口中编辑的脚本节点 id
    pub script_edit_node: Option<String>,
    /// 正在钢琴卷帘中编辑音程的「音程编辑器」节点 id
    pub melody_edit_node: Option<String>,
    /// 正在多轨时间轴中编辑的「音轨编辑器」节点 id
    pub track_edit_node: Option<String>,
    /// 正在查看还原画面的「无线图像解码器」节点 id
    pub image_dec_node: Option<String>,
    /// 解码图像纹理缓存（仅在图像版本变化时重新上传）
    pub image_tex: Option<(u64, egui::TextureHandle)>,
    pub toasts: Vec<(String, Instant)>,
    pub script_cat: HashMap<String, String>,
    pub script_msg: HashMap<String, (String, bool)>,
    /// Python 语法高亮布局缓存（源码与行宽未变时直接复用 Galley，避免每帧重复分词）
    pub py_hl_cache: Option<(String, f32, std::sync::Arc<egui::text::Galley>)>,
    pub add_serial: u32,
}

pub fn script_template(cat: &str) -> &'static str {
    match cat {
        "input" => {
            r#""""自定义信号源：线性调频啁啾"""
phase: float = 0.0

def chirp(f0: float = 100.0, f1: float = 4000.0, amp: float = 0.5, fs: SampleRate = 48000, n: Frames = 0) -> RealStream[1]:
    """生成本片的线性扫频信号"""
    import numpy as np
    global phase
    t = (phase + np.arange(n, dtype=np.float64)) / fs
    dur = 1.0
    k = (f1 - f0) / dur
    y = amp * np.sin(2.0 * np.pi * (f0 * t + 0.5 * k * t * t))
    phase = float((phase + n) % (fs * dur))
    return y.astype(np.float32).reshape(n, 1)
"#
        }
        "output" => {
            r#""""统计读数：RMS 与峰值"""
last_rms: float = 0.0

def stats_rms(x: RealStream[1]) -> dict[str, float]:
    """计算本片输入的 RMS 与峰值"""
    import numpy as np
    global last_rms
    a = np.asarray(x, dtype=np.float32).reshape(-1)
    rms = float(np.sqrt(np.mean(a * a)))
    peak = float(np.max(np.abs(a)))
    last_rms = rms
    return {"rms": rms, "peak": peak}
"#
        }
        _ => {
            r#""""软削波：tanh 饱和与峰值跟踪"""
meter: float = 0.0

def soft_clip(x: RealStream[1], drive: float = 1.5) -> RealStream[1]:
    """对输入做 tanh 软削波，并记录输出峰值"""
    import numpy as np
    global meter
    y = np.tanh(np.asarray(x, dtype=np.float32) * drive)
    meter = float(np.max(np.abs(y)))
    return y.astype(np.float32)
"#
        }
    }
}

/// Win32 绑定：用于在窗口仍隐藏时直接切换最大化（见 `maximize_hidden_window`）。
#[cfg(target_os = "windows")]
mod win32 {
    use std::ffi::c_void;
    pub const SW_HIDE: i32 = 0;
    pub const SW_MAXIMIZE: i32 = 3;
    pub const DWMWA_CLOAK: u32 = 13;

    #[link(name = "user32")]
    extern "system" {
        pub fn GetCurrentProcessId() -> u32;
        pub fn EnumWindows(cb: unsafe extern "system" fn(*mut c_void, *mut c_void) -> i32, lparam: *mut c_void) -> i32;
        pub fn GetWindowThreadProcessId(hwnd: *mut c_void, pid: *mut u32) -> u32;
        pub fn IsWindowVisible(hwnd: *mut c_void) -> i32;
        pub fn GetWindowTextW(hwnd: *mut c_void, buf: *mut u16, max: i32) -> i32;
        pub fn IsWindow(hwnd: *mut c_void) -> i32;
        pub fn ShowWindow(hwnd: *mut c_void, cmd: i32) -> i32;
    }
    #[link(name = "dwmapi")]
    extern "system" {
        pub fn DwmSetWindowAttribute(hwnd: *mut c_void, attr: u32, val: *const c_void, size: u32) -> i32;
    }
}

/// 在窗口仍隐藏时（eframe 首帧才显示）切换为最大化，避免启动闪烁。
///
/// - `ViewportBuilder::with_maximized(true)` 在 winit 创建隐藏窗口时会先 `ShowWindow(SW_MAXIMIZE)`
///   再隐藏，启动瞬间会闪出一个空白窗口；
/// - 首帧再发 `ViewportCommand::Maximized` 则在窗口已显示之后才最大化，会先看到小窗口再跳大。
///
/// 这里在 `App::new` 期间（窗口已创建且隐藏、尚未绘制）直接最大化它：先用 DWM cloak 确保隐藏期
/// 完全不被合成器绘制，`SW_MAXIMIZE` 后立即隐藏，等 eframe 首帧按最大化尺寸画完自然显示一次。
#[cfg(target_os = "windows")]
fn maximize_hidden_window() {
    use std::ffi::c_void;

    struct Ctx {
        pid: u32,
        found: *mut c_void,
    }

    unsafe extern "system" fn find(hwnd: *mut c_void, lparam: *mut c_void) -> i32 {
        let ctx = &mut *(lparam as *mut Ctx);
        let mut wpid = 0u32;
        win32::GetWindowThreadProcessId(hwnd, &mut wpid);
        if wpid != ctx.pid || win32::IsWindowVisible(hwnd) != 0 {
            return 1;
        }
        let mut buf = [0u16; 64];
        let n = win32::GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32);
        let n = n.clamp(0, buf.len() as i32) as usize;
        let title = String::from_utf16_lossy(&buf[..n]);
        if title.starts_with("SG-RT") && win32::IsWindow(hwnd) != 0 {
            ctx.found = hwnd;
            return 0;
        }
        1
    }

    let mut ctx = Ctx { pid: unsafe { win32::GetCurrentProcessId() }, found: std::ptr::null_mut() };
    unsafe {
        win32::EnumWindows(find, &mut ctx as *mut Ctx as *mut c_void);
        let hwnd = ctx.found;
        if hwnd.is_null() {
            return;
        }
        let cloak: i32 = 1;
        let _ = win32::DwmSetWindowAttribute(hwnd, win32::DWMWA_CLOAK, &cloak as *const i32 as *const c_void, 4);
        win32::ShowWindow(hwnd, win32::SW_MAXIMIZE);
        win32::ShowWindow(hwnd, win32::SW_HIDE);
        let uncloak: i32 = 0;
        let _ = win32::DwmSetWindowAttribute(hwnd, win32::DWMWA_CLOAK, &uncloak as *const i32 as *const c_void, 4);
    }
}

#[cfg(not(target_os = "windows"))]
fn maximize_hidden_window() {}

impl App {
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        autostart: bool,
        project_arg: Option<String>,
        shots_dir: Option<PathBuf>,
        start_maximized: bool,
    ) -> Self {
        // 默认最大化启动：趁窗口仍隐藏（eframe 首帧才显示）把它切成最大化，首帧直接按最大化尺寸布局，
        // 只显示一次，避免“先闪一个小窗口 / 空白窗口再跳成最大化”。
        if start_maximized {
            maximize_hidden_window();
        }
        theme::setup(&cc.egui_ctx);
        let (project, path, note) = match project_arg.and_then(|p| load_project_file(&p).ok()) {
            Some((p, path)) => (p, Some(path), String::new()),
            None => (presets::audio_chain(), None, String::new()),
        };
        let analysis = compile::analyze(&project);
        let output_choices = audio::list_output_devices();
        let mut app = App {
            project,
            project_path: path,
            analysis,
            analysis_dirty: false,
            saved: true,
            selected_nodes: Vec::new(),
            selected_conn: None,
            pending_single_select: None,
            right_press: None,
            view_pan: egui::Vec2::ZERO,
            view_zoom: 1.0,
            view_touched: false,
            view_frame_size: egui::Vec2::ZERO,
            view_initialized: false,
            frame_pending: true,
            canvas_rect: egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1000.0, 600.0)),
            zoom_accum: 0.0,
            perf: PerfMonitor::new(),
            tool_messages: DockPlace::Hidden,
            tool_spectrum: DockPlace::Hidden,
            tool_script: DockPlace::Hidden,
            tool_melody: DockPlace::Hidden,
            tool_track: DockPlace::Hidden,
            tool_image: DockPlace::Hidden,
            tool_help: DockPlace::Hidden,
            tool_recorder: DockPlace::Hidden,
            tool_spec3d: DockPlace::Hidden,
            tool_fifth: DockPlace::Hidden,
            tool_interval_buffer: DockPlace::Hidden,
            tool_scope: DockPlace::Hidden,
            recorder_node: None,
            spec3d_node: None,
            fifth_node: None,
            interval_buffer_node: None,
            scope_node: None,
            recorder_views: HashMap::new(),
            spec3d_views: HashMap::new(),
            interval_roll_views: HashMap::new(),
            scope_views: HashMap::new(),
            active_tool: DockWin::Messages,
            msg_filter: 0,
            msg_log: Vec::new(),
            spectrum_zoom_node: None,
            spectrum_zoom: SpectrumZoomState::default(),
            chart_views: HashMap::new(),
            logged_issues: std::collections::HashSet::new(),
            catalog_top: 0,
            ctx_menu_serial: 0,
            tool_float: [
                ToolFloat::default_for(DockWin::Messages),
                ToolFloat::default_for(DockWin::Spectrum),
                ToolFloat::default_for(DockWin::Script),
                ToolFloat::default_for(DockWin::Melody),
                ToolFloat::default_for(DockWin::Track),
                ToolFloat::default_for(DockWin::Image),
                ToolFloat::default_for(DockWin::Help),
                ToolFloat::default_for(DockWin::Recorder),
                ToolFloat::default_for(DockWin::Spec3D),
                ToolFloat::default_for(DockWin::Fifth),
                ToolFloat::default_for(DockWin::IntervalBuffer),
                ToolFloat::default_for(DockWin::Scope),
            ],
            tool_maximized: [false; 12],
            tool_drag: None,
            tool_bottom_h: 252.0,
            tool_side_w: 340.0,
            autoshot: shots_dir.map(AutoShot::new),
            drag: Drag::None,
            ctx_menu: None,
            ctx_menu_rect: egui::Rect::NOTHING,
            engine: None,
            telemetry: Arc::new(Mutex::new(Telemetry::default())),
            tel: Telemetry::default(),
            audio_out: None,
            audio_in: None,
            audio_loopback: None,
            output_choices,
            output_choice: OutputChoice::Default,
            device_note: note,
            pending_rebuild: None,
            rebuild_force: false,
            launch_paused: false,
            smooth: HashMap::new(),
            last_frame: Instant::now(),
            catalog_search: String::new(),
            script_edit_node: None,
            melody_edit_node: None,
            track_edit_node: None,
            image_dec_node: None,
            image_tex: None,
            toasts: Vec::new(),
            script_cat: HashMap::new(),
            script_msg: HashMap::new(),
            py_hl_cache: None,
            add_serial: 0,
        };
        if autostart {
            app.start_engine();
        }
        app.log(
            LogLevel::Info,
            format!(
                "SG-RT 已就绪：工程「{}」，{} 个节点 / {} 条连线{}",
                app.project.name,
                app.project.nodes.len(),
                app.project.connections.len(),
                if app.project_path.is_some() { "（已载入工程文件）" } else { "" }
            ),
        );
        app
    }

    // ---- 提示 / 通知 ----

    pub fn toast(&mut self, msg: impl Into<String>) {
        let msg = msg.into();
        // 所有 Toast 同时写入「消息输出」窗（按文本自动判定信息 / 警告 / 错误）
        self.log(classify_message(&msg), msg.clone());
        self.toasts.push((msg, Instant::now()));
        if self.toasts.len() > 4 {
            self.toasts.remove(0);
        }
    }

    // ---- 图编辑通知 ----

    pub fn touch_params(&mut self) {
        self.analysis_dirty = true;
        self.saved = false;
        if self.engine.is_some() {
            self.pending_rebuild = Some(Instant::now() + Duration::from_millis(90));
        }
    }

    pub fn touch_structure(&mut self) {
        self.analysis_dirty = true;
        self.saved = false;
        if self.engine.is_some() {
            self.pending_rebuild = Some(Instant::now() + Duration::from_millis(35));
            self.rebuild_force = true;
        }
    }

    pub fn touch_view(&mut self) {
        self.saved = false;
    }

    // ---- 引擎 ----

    /// 引擎线程是否存活（播放或暂停都算运行中；用于热重建 / 设备流管理）。
    pub fn is_running(&self) -> bool {
        self.engine.is_some()
    }

    /// 是否处于暂停（引擎线程保留，图状态冻结，继续时从暂停处接着播）。
    pub fn is_paused(&self) -> bool {
        self.engine.as_ref().map(|h| h.is_paused()).unwrap_or(false)
    }

    /// 是否正在播放（引擎存活且未暂停）。
    pub fn is_playing(&self) -> bool {
        self.is_running() && !self.is_paused()
    }

    /// 「输出设备」节点内下拉框的全部候选项。
    /// 当前来源：系统默认声卡 + 枚举到的声卡 + 空设备时钟；
    /// 以后接入非声卡输出（网络端点、虚拟设备等）时只在这里追加，节点卡片里的下拉会自动列出。
    pub fn output_device_options(&self) -> Vec<OutputDeviceOption> {
        let mut out: Vec<OutputDeviceOption> = vec![(
            OutputChoice::Default,
            "默认输出设备（系统默认声卡）".to_string(),
            "声卡",
        )];
        for name in &self.output_choices {
            out.push((OutputChoice::Device(name.clone()), name.clone(), "声卡"));
        }
        out.push((
            OutputChoice::Null,
            "空设备（墙钟时钟，静音）".to_string(),
            "空设备",
        ));
        out
    }

    pub fn refresh_telemetry(&mut self) {
        if let Ok(g) = self.telemetry.lock() {
            self.tel = g.clone();
        }
    }

    fn apply_analysis(&mut self) {
        if self.analysis_dirty {
            self.analysis = compile::analyze(&self.project);
            self.analysis_dirty = false;
            // 如果选中的节点/连线已不存在则清除选择
            self.selected_nodes.retain(|id| self.project.nodes.iter().any(|n| &n.id == id));
            if let Some(id) = &self.selected_conn {
                if !self.project.connections.iter().any(|c| &c.id == id) {
                    self.selected_conn = None;
                }
            }
            if let Some(id) = &self.spectrum_zoom_node {
                if !self.project.nodes.iter().any(|n| &n.id == id && n.ty == "analyzer") {
                    self.spectrum_zoom_node = None;
                }
            }
        }
    }

    fn project_dir(&self) -> Option<PathBuf> {
        self.project_path
            .as_ref()
            .and_then(|p| p.parent().map(|x| x.to_path_buf()))
            .or_else(|| std::env::current_dir().ok())
    }

    pub fn start_engine(&mut self) {
        self.shutdown_engine();
        let needs_input = self.project.nodes.iter().any(|n| n.ty == "audio_input");
        let needs_loopback = self.project.nodes.iter().any(|n| n.ty == "system_audio_input");
        let mut notes: Vec<String> = Vec::new();

        // 输出设备
        let mut feed = None;
        let mut underruns = Arc::new(AtomicU64::new(0));
        let mut latency = 0.0f32;
        let mut label = "空设备（墙钟驱动，无音频输出）".to_string();
        match &self.output_choice {
            OutputChoice::Null => {}
            choice => {
                let want = match choice {
                    OutputChoice::Default => None,
                    OutputChoice::Device(n) => Some(n.as_str()),
                    OutputChoice::Null => None,
                };
                match audio::open_output(want) {
                    Ok((ao, face)) => {
                        label = format!(
                            "{} · {} Hz · {} 声道",
                            ao.info.name, ao.info.sample_rate, ao.info.channels
                        );
                        underruns = ao.underruns.clone();
                        latency = ao.latency_ms;
                        feed = Some(face);
                        self.audio_out = Some(ao);
                    }
                    Err(e) => {
                        notes.push(format!("声卡输出不可用（{e}），改用空设备时钟（输出静音）"));
                    }
                }
            }
        }

        // 输入设备（仅当图里有 audio_input 节点时打开，避免无谓占用麦克风）
        if needs_input {
            match audio::open_input(None) {
                Ok((ai, face)) => {
                    bus::install_input(
                        face.consumer,
                        face.info.sample_rate as f64,
                        face.info.channels as usize,
                    );
                    self.audio_in = Some(ai);
                }
                Err(e) => {
                    bus::clear_input();
                    notes.push(format!("输入设备不可用（{e}），音频输入节点将输出静音"));
                }
            }
        } else {
            bus::clear_input();
        }

        // 系统内部声音环回（仅当图里有 system_audio_input 节点时打开）
        if needs_loopback {
            match self.open_loopback_stream() {
                Ok(info) => notes.push(format!("系统内部声音环回：{}", info.summary())),
                Err(e) => notes.push(format!("{e}，系统内部声音输入节点将输出静音")),
            }
        } else {
            bus::clear_loopback();
        }
        let _ = &mut underruns;
        self.device_note = notes.join("；");

        let trusted = scripting::load_trusted();
        let dir = self.project_dir();
        let label_log = label.clone();
        let started_notes = notes.clone();
        let start_paused = self.launch_paused;
        self.launch_paused = false;
        let handle = rt::spawn_engine(
            self.project.clone(),
            trusted,
            dir,
            feed,
            underruns,
            latency,
            label,
            start_paused,
        );
        self.telemetry = handle.telemetry.clone();
        self.engine = Some(handle);
        self.refresh_telemetry();
        self.pending_rebuild = None;
        self.log(
            LogLevel::Info,
            format!(
                "实时引擎已{}：{label_log}（{:.1} kHz · 调度片 {:.1} ms）",
                if start_paused { "以暂停态启动" } else { "启动" },
                self.project.sample_rate() / 1000.0,
                self.project.slice_ms()
            ),
        );
        for n in started_notes {
            self.log(LogLevel::Warn, format!("设备提示：{n}"));
        }
    }

    /// 拆掉引擎线程与声卡流（不写日志）；返回之前是否存活。
    fn teardown_engine(&mut self) -> bool {
        self.pending_rebuild = None;
        let was_running = self.engine.is_some();
        if let Some(h) = self.engine.take() {
            let tel = h.telemetry.clone();
            h.shutdown();
            self.telemetry = tel;
        }
        self.audio_out = None;
        self.audio_in = None;
        self.audio_loopback = None;
        bus::clear_input();
        bus::clear_loopback();
        self.refresh_telemetry();
        self.smooth.clear();
        was_running
    }

    pub fn shutdown_engine(&mut self) {
        if self.teardown_engine() {
            self.log(LogLevel::Info, "实时引擎已停止");
        }
    }

    pub fn stop_engine(&mut self) {
        self.shutdown_engine();
    }

    /// 暂停：引擎线程与图状态保留（相位 / 文件进度 / 滤波状态冻结），输出静音。
    pub fn pause_engine(&mut self) {
        if let Some(h) = &self.engine {
            if !h.is_paused() {
                h.set_paused(true);
                self.log(LogLevel::Info, "已暂停（保留当前进度；开始 / 空格 继续播放，复位回到起点并保持暂停）");
            }
        }
    }

    /// 继续：从暂停处接着播（不重置节点状态）。
    pub fn resume_engine(&mut self) {
        if let Some(h) = &self.engine {
            if h.is_paused() {
                h.set_paused(false);
                self.log(LogLevel::Info, "继续播放（从暂停处继续）");
            }
        }
    }

    /// 开始 / 暂停切换（空格、F5、顶栏按钮）：
    /// 未开始 → 从头开始；播放中 → 暂停；暂停中 → 从暂停处继续。
    pub fn toggle_play_pause(&mut self) {
        if self.engine.is_none() {
            self.start_engine();
        } else if self.is_paused() {
            self.resume_engine();
        } else {
            self.pause_engine();
        }
    }

    /// 复位：丢弃当前进度与全部节点内部状态（相位 / 播放位置 / 滤波状态等清零）回到起点，
    /// 但保持复位前的运行状态——播放中复位后继续播放，暂停中复位后仍暂停，停止时仍保持停止。
    pub fn reset_engine(&mut self) {
        let was_running = self.is_running();
        let was_paused = self.is_paused();
        self.teardown_engine();
        if was_running {
            self.launch_paused = was_paused;
            self.start_engine();
            self.log(
                LogLevel::Info,
                if was_paused {
                    "已复位：回到起点并保持暂停（按开始 / 空格从起点继续）"
                } else {
                    "已复位：回到起点从头播放"
                },
            );
        } else {
            self.log(LogLevel::Info, "已复位：已清空全部状态（保持停止，按开始从起点播放）");
        }
    }

    pub fn restart_engine(&mut self) {
        self.reset_engine();
    }

    /// 环回流跟随当前选中的输出设备（默认输出或具名设备）。
    fn loopback_device_want(&self) -> Option<&str> {
        match &self.output_choice {
            OutputChoice::Device(n) => Some(n.as_str()),
            _ => None,
        }
    }

    /// 打开系统内部声音（WASAPI loopback）采集流并安装到独立环回总线。
    fn open_loopback_stream(&mut self) -> Result<audio::DeviceInfo, String> {
        match audio::open_loopback(self.loopback_device_want()) {
            Ok((ai, face)) => {
                let info = face.info.clone();
                bus::install_loopback(
                    face.consumer,
                    info.sample_rate as f64,
                    info.channels as usize,
                );
                self.audio_loopback = Some(ai);
                Ok(info)
            }
            Err(e) => {
                self.audio_loopback = None;
                bus::clear_loopback();
                Err(format!("系统内部声音环回不可用（{e}）"))
            }
        }
    }

    /// 运行时按需打开/关闭声卡输入流与系统内部声音环回流：
    /// 只动采集侧，不影响已在运行的输出流与引擎线程。
    fn sync_input_stream(&mut self, needs_input: bool, needs_loopback: bool) {
        if needs_input && self.audio_in.is_none() {
            match audio::open_input(None) {
                Ok((ai, face)) => {
                    bus::install_input(
                        face.consumer,
                        face.info.sample_rate as f64,
                        face.info.channels as usize,
                    );
                    self.audio_in = Some(ai);
                    self.clear_device_note("输入设备");
                }
                Err(e) => {
                    bus::clear_input();
                    self.set_note("输入设备", format!("输入设备不可用（{e}），音频输入节点将输出静音"));
                }
            }
        } else if !needs_input && self.audio_in.is_some() {
            self.audio_in = None;
            bus::clear_input();
            self.clear_device_note("输入设备");
        }

        if needs_loopback && self.audio_loopback.is_none() {
            match self.open_loopback_stream() {
                Ok(info) => {
                    self.clear_device_note("系统内部声音");
                    self.set_note("系统内部声音", format!("系统内部声音环回：{}", info.summary()));
                }
                Err(e) => {
                    self.set_note("系统内部声音", format!("{e}，相关节点将输出静音"));
                }
            }
        } else if !needs_loopback && self.audio_loopback.is_some() {
            self.audio_loopback = None;
            bus::clear_loopback();
            self.clear_device_note("系统内部声音");
        }
    }

    fn set_note(&mut self, key: &str, msg: String) {
        let mut parts: Vec<String> = self
            .device_note
            .split('；')
            .filter(|s| !s.is_empty() && !s.contains(key))
            .map(|s| s.to_string())
            .collect();
        parts.push(msg);
        self.device_note = parts.join("；");
    }

    fn clear_device_note(&mut self, key: &str) {
        let parts: Vec<&str> = self
            .device_note
            .split('；')
            .filter(|s| !s.is_empty() && !s.contains(key))
            .collect();
        self.device_note = parts.join("；");
    }

    fn apply_pending_rebuild(&mut self) {
        if self.engine.is_none() {
            self.pending_rebuild = None;
            self.rebuild_force = false;
            return;
        }
        let Some(at) = self.pending_rebuild else {
            return;
        };
        if Instant::now() < at {
            return;
        }
        // 输入节点增删只打开/关闭采集流，不重启输出流与引擎线程（保持连续实时）；
        // 只在真正提交重建时检查一次，避免采集设备不可用时每帧重复尝试。
        let needs_input = self.project.nodes.iter().any(|n| n.ty == "audio_input");
        let needs_loopback = self.project.nodes.iter().any(|n| n.ty == "system_audio_input");
        if needs_input != self.audio_in.is_some() || needs_loopback != self.audio_loopback.is_some() {
            self.sync_input_stream(needs_input, needs_loopback);
        }
        self.pending_rebuild = None;
        self.rebuild_force = false;
        if let Some(handle) = &self.engine {
            handle.rebuild(
                self.project.clone(),
                scripting::load_trusted(),
                self.project_dir(),
            );
        }
    }

    fn update_meters(&mut self, dt: f32) {
        // 平滑 RMS，峰值保持后慢衰减
        let mut seen: Vec<String> = Vec::new();
        for (id, m) in &self.tel.meters {
            seen.push(id.clone());
            let e = self.smooth.entry(id.clone()).or_insert((-120.0, -120.0));
            e.0 += (m.rms_db - e.0) * 0.45;
            if m.peak_db >= e.1 {
                e.1 = m.peak_db;
            } else {
                e.1 = (e.1 - 24.0 * dt.max(0.0)).max(m.peak_db).max(-120.0);
            }
        }
        for (id, e) in self.smooth.iter_mut() {
            if !seen.contains(id) {
                e.0 += (-120.0 - e.0) * 0.25;
                e.1 = (e.1 - 40.0 * dt.max(0.0)).max(-120.0);
            }
        }
    }

    // ---- 工程操作 ----

    fn reset_view_flags(&mut self) {
        self.selected_nodes.clear();
        self.selected_conn = None;
        self.pending_single_select = None;
        self.right_press = None;
        self.drag = Drag::None;
        self.ctx_menu = None;
        self.view_initialized = false;
        self.frame_pending = true;
        self.analysis_dirty = true;
        self.saved = true;
        self.smooth.clear();
        self.script_msg.clear();
        self.logged_issues.clear();
        self.spectrum_zoom_node = None;
        for w in DockWin::ALL {
            self.close_win(w);
        }
    }

    pub fn new_project(&mut self) {
        self.shutdown_engine();
        self.project = presets::audio_chain();
        self.project_path = None;
        self.reset_view_flags();
        self.toast("已新建工程：实时音频链");
    }

    pub fn load_preset(&mut self, name: &str) {
        self.shutdown_engine();
        self.project = presets::by_name(name);
        self.project_path = None;
        self.reset_view_flags();
        self.toast(format!("已载入预设：{}", self.project.name));
    }

    pub fn open_project_dialog(&mut self) {
        if let Some(path) = rfd::FileDialog::new()
            .add_filter("SG 工程 (*.json)", &["json"])
            .pick_file()
        {
            self.open_project_path(&path);
        }
    }

    pub fn open_project_path(&mut self, path: &std::path::Path) {
        match load_project_file(&path.to_string_lossy()) {
            Ok((p, pb)) => {
                self.shutdown_engine();
                self.project = p;
                self.project_path = Some(pb);
                self.reset_view_flags();
                self.toast(format!("已打开：{}", path.display()));
            }
            Err(e) => self.toast(format!("打开失败：{e}")),
        }
    }

    pub fn save_project(&mut self, save_as: bool) {
        let path = if save_as || self.project_path.is_none() {
            let mut dlg = rfd::FileDialog::new().add_filter("SG 工程 (*.json)", &["json"]);
            if let Some(p) = &self.project_path {
                if let Some(name) = p.file_name().and_then(|s| s.to_str()) {
                    dlg = dlg.set_file_name(name);
                }
            } else {
                dlg = dlg.set_file_name("project.sgr.json");
            }
            match dlg.save_file() {
                Some(p) => p,
                None => return,
            }
        } else {
            self.project_path.clone().unwrap()
        };
        match save_project_file(&self.project, &path) {
            Ok(()) => {
                self.project_path = Some(path.clone());
                self.saved = true;
                self.toast(format!("已保存：{}", path.display()));
            }
            Err(e) => self.toast(format!("保存失败：{e}")),
        }
    }

    // ---- 节点操作 ----

    pub fn node_by_id(&self, id: &str) -> Option<&Node> {
        self.project.nodes.iter().find(|n| n.id == id)
    }

    pub fn node_by_id_mut(&mut self, id: &str) -> Option<&mut Node> {
        self.project.nodes.iter_mut().find(|n| n.id == id)
    }

    /// 添加内置节点：`at_world` 为右键点击的世界坐标（None 时落在画布中心附近）。
    pub fn add_node_at(&mut self, ty: &str, at_world: Option<egui::Pos2>) {
        self.add_node_preset_at(ty, None, None, at_world);
    }

    /// 添加内置节点（可带一个枚举参数预设与显示名，例如 iir + type=lowpass）：
    /// 预设写入参数默认值之上，创建的仍是同一种目录节点，与工程预设里使用的节点完全一致。
    pub fn add_node_preset_at(
        &mut self,
        ty: &str,
        preset: Option<(&str, &str)>,
        label: Option<&str>,
        at_world: Option<egui::Pos2>,
    ) {
        let Some(def) = node_def(ty) else {
            self.toast(format!("未知节点类型：{ty}"));
            return;
        };
        let mut params = Map::new();
        for p in &def.params {
            if let Some(v) = &p.default {
                if !v.is_null() {
                    params.insert(p.key.clone(), v.clone());
                }
            }
        }
        if let Some((k, v)) = preset {
            params.insert(k.to_string(), Value::String(v.to_string()));
        }
        self.add_serial += 1;
        let (x, y) = match at_world {
            Some(p) => (p.x.max(10.0), p.y.max(10.0)),
            None => {
                let center = self.screen_to_world(self.canvas_rect.center());
                let offset = ((self.add_serial % 6) as f32) * 26.0;
                ((center.x - 144.0 + offset).max(10.0), (center.y - 50.0 + offset).max(10.0))
            }
        };
        let node = Node {
            id: crate::short_id("n"),
            ty: ty.to_string(),
            name: None,
            x: (x - 20.0).max(10.0) as f64,
            y: (y - 14.0).max(10.0) as f64,
            bypassed: false,
            params,
            script: None,
        };
        let id = node.id.clone();
        self.project.nodes.push(node);
        self.selected_nodes = vec![id.clone()];
        self.selected_conn = None;
        self.touch_structure();
        self.toast(format!("已添加节点：{}", label.unwrap_or(&def.name)));
        self.keep_node_in_view(&id);
    }

    /// 把刚添加的节点平移进当前可见画布范围，避免右键菜单贴近边缘时新节点落在视野之外。
    fn keep_node_in_view(&mut self, id: &str) {
        let Some(node) = self.node_by_id(id).cloned() else {
            return;
        };
        let g = self.node_geom(&node);
        let z = self.view_zoom.max(0.1);
        let origin = self.canvas_rect.min + self.view_pan;
        let tl = origin + g.rect.min.to_vec2() * z;
        let br = origin + g.rect.max.to_vec2() * z;
        let area = self.canvas_rect.shrink(10.0);
        let mut dx = 0.0f32;
        let mut dy = 0.0f32;
        if br.x > area.right() {
            dx = area.right() - br.x;
        }
        if tl.x + dx < area.left() {
            dx = area.left() - tl.x;
        }
        if br.y > area.bottom() {
            dy = area.bottom() - br.y;
        }
        if tl.y + dy < area.top() {
            dy = area.top() - tl.y;
        }
        if dx.abs() > 0.5 || dy.abs() > 0.5 {
            if let Some(n) = self.node_by_id_mut(id) {
                n.x += (dx / z) as f64;
                n.y += (dy / z) as f64;
            }
        }
    }

    pub fn add_node(&mut self, ty: &str) {
        self.add_node_at(ty, None);
    }

    pub fn add_script_node_at(&mut self, cat: &str, at_world: Option<egui::Pos2>) {
        let source = script_template(cat);
        let (x, y) = match at_world {
            Some(p) => (p.x.max(10.0), p.y.max(10.0)),
            None => {
                let center = self.screen_to_world(self.canvas_rect.center());
                ((center.x - 140.0 + ((self.add_serial % 6) as f32) * 26.0).max(10.0), (center.y - 50.0 + ((self.add_serial % 6) as f32) * 26.0).max(10.0))
            }
        };
        let node = Node {
            id: crate::short_id("py"),
            ty: "script".into(),
            name: Some(match cat {
                "input" => "脚本输入".into(),
                "output" => "脚本输出".into(),
                _ => "脚本处理".into(),
            }),
            x: (x - 20.0).max(10.0) as f64,
            y: (y - 14.0).max(10.0) as f64,
            bypassed: false,
            params: Map::new(),
            script: Some(ScriptDef {
                source: source.to_string(),
                entry: None,
                contract: None,
                buffer_slices: None,
                var_init: Map::new(),
            }),
        };
        self.add_serial += 1;
        let id = node.id.clone();
        self.script_cat.insert(id.clone(), cat.to_string());
        self.project.nodes.push(node);
        self.selected_nodes = vec![id.clone()];
        self.selected_conn = None;
        self.script_edit_node = Some(id.clone());
        self.set_tool_place(DockWin::Script, DockPlace::Float);
        self.tool_float[DockWin::Script.idx()].force_pos = true;
        self.touch_structure();
        self.toast("已添加 Python 脚本节点：在脚本编辑器窗口里编译并信任后运行");
        self.keep_node_in_view(&id);
    }

    pub fn add_script_node(&mut self, cat: &str) {
        self.add_script_node_at(cat, None);
    }

    pub fn connect(&mut self, from_node: &str, from_port: &str, to_node: &str, to_port: &str) {
        if from_node == to_node {
            self.toast("不能把节点接到自己");
            return;
        }
        // 同一输入端口只保留一条连线（新连线替换旧连线）
        self.project
            .connections
            .retain(|c| !(c.to.node == to_node && c.to.port == to_port));
        let conn = Connection {
            id: crate::short_id("c"),
            from: PortRef {
                node: from_node.into(),
                port: from_port.into(),
            },
            to: PortRef {
                node: to_node.into(),
                port: to_port.into(),
            },
        };
        self.selected_conn = Some(conn.id.clone());
        self.selected_nodes.clear();
        let from_title = self.node_by_id(from_node).map(|n| self.node_title(n)).unwrap_or_else(|| from_node.into());
        let to_title = self.node_by_id(to_node).map(|n| self.node_title(n)).unwrap_or_else(|| to_node.into());
        self.project.connections.push(conn);
        self.log(LogLevel::Info, format!("连线：{from_title}.{from_port} → {to_title}.{to_port}"));
        self.touch_structure();
    }

    pub fn delete_selected(&mut self) {
        if !self.selected_nodes.is_empty() {
            let ids = std::mem::take(&mut self.selected_nodes);
            let titles: Vec<String> = ids
                .iter()
                .filter_map(|id| self.node_by_id(id).map(|n| self.node_title(n)))
                .collect();
            self.project.nodes.retain(|n| !ids.contains(&n.id));
            self.project
                .connections
                .retain(|c| !ids.contains(&c.from.node) && !ids.contains(&c.to.node));
            for id in &ids {
                self.script_cat.remove(id);
                self.script_msg.remove(id);
                if self.spectrum_zoom_node.as_deref() == Some(id.as_str()) {
                    self.spectrum_zoom_node = None;
                }
                if self.script_edit_node.as_deref() == Some(id.as_str()) {
                    self.close_win(DockWin::Script);
                }
                if self.melody_edit_node.as_deref() == Some(id.as_str()) {
                    self.close_win(DockWin::Melody);
                }
                if self.track_edit_node.as_deref() == Some(id.as_str()) {
                    self.close_win(DockWin::Track);
                }
                if self.recorder_node.as_deref() == Some(id.as_str()) {
                    self.close_win(DockWin::Recorder);
                }
                if self.spec3d_node.as_deref() == Some(id.as_str()) {
                    self.close_win(DockWin::Spec3D);
                }
                if self.image_dec_node.as_deref() == Some(id.as_str()) {
                    self.close_win(DockWin::Image);
                }
            }
            self.log(LogLevel::Info, format!("已删除节点：{}", titles.join("、")));
            self.touch_structure();
        } else if let Some(cid) = self.selected_conn.take() {
            self.project.connections.retain(|c| c.id != cid);
            self.log(LogLevel::Info, "已删除连线");
            self.touch_structure();
        }
    }

    pub fn toggle_bypass_selected(&mut self) {
        let ids = self.selected_nodes.clone();
        if ids.is_empty() {
            return;
        }
        let mut done: Vec<(bool, String)> = Vec::new();
        for id in &ids {
            let title = self.node_by_id(id).map(|n| self.node_title(n)).unwrap_or_else(|| id.clone());
            if let Some(node) = self.node_by_id_mut(id) {
                node.bypassed = !node.bypassed;
                done.push((node.bypassed, title));
            }
        }
        for (bypassed, title) in &done {
            self.log(
                LogLevel::Info,
                format!("{}：{title}", if *bypassed { "旁路" } else { "取消旁路" }),
            );
        }
        if !done.is_empty() {
            self.touch_structure();
        }
    }

    // ---- 快捷键 ----

    fn handle_shortcuts(&mut self, ctx: &egui::Context) {
        let typing = ctx.wants_keyboard_input();
        let (save, open, toggle_run, delete, esc, space) = ctx.input(|i| {
            let ctrl = i.modifiers.ctrl || i.modifiers.command;
            (
                ctrl && i.key_pressed(egui::Key::S),
                ctrl && i.key_pressed(egui::Key::O),
                i.key_pressed(egui::Key::F5),
                !typing && (i.key_pressed(egui::Key::Delete) || i.key_pressed(egui::Key::Backspace)),
                i.key_pressed(egui::Key::Escape),
                !typing && !ctrl && i.key_pressed(egui::Key::Space),
            )
        });
        if ctx.input(|i| i.key_pressed(egui::Key::F11)) {
            let fs = ctx.input(|i| i.viewport().fullscreen.unwrap_or(false));
            ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(!fs));
        }
        if save {
            self.save_project(false);
        }
        if open {
            self.open_project_dialog();
        }
        if toggle_run || space {
            self.toggle_play_pause();
        }
        if delete {
            self.delete_selected();
        }
        if esc {
            if self.drag_not_link() {
                self.drag = Drag::None;
            }
            self.right_press = None;
            self.pending_single_select = None;
            self.ctx_menu = None;
            if !typing {
                self.selected_nodes.clear();
                self.selected_conn = None;
            }
        }
    }

    fn drag_not_link(&self) -> bool {
        matches!(self.drag, Drag::Link { .. })
    }

    // ---- 顶栏（无边框扁平按钮：文件 / 窗口 / 运行·停止） ----

    pub fn top_bar(&mut self, ui: &mut egui::Ui) {
        // 顶栏按钮不显示边框：仅悬停 / 展开时显示淡底色
        widgets::flat_bar_style(ui);
        ui.horizontal_centered(|ui| {
            ui.spacing_mut().item_spacing.x = 5.0;
            ui.add_space(2.0);
            // 文件菜单
            ui.menu_button(egui::RichText::new("文件").size(12.5).color(TEXT), |ui| {
                ui.set_min_width(190.0);
                if ui.button(egui::RichText::new("新建工程").size(12.5)).clicked() {
                    self.new_project();
                    ui.close_menu();
                }
                if ui.button(egui::RichText::new("打开工程…").size(12.5)).clicked() {
                    self.open_project_dialog();
                    ui.close_menu();
                }
                if ui.button(egui::RichText::new("保存").size(12.5)).clicked() {
                    self.save_project(false);
                    ui.close_menu();
                }
                if ui.button(egui::RichText::new("另存为…").size(12.5)).clicked() {
                    self.save_project(true);
                    ui.close_menu();
                }
                ui.separator();
                ui.menu_button(egui::RichText::new("载入示例").size(12.5), |ui| {
                    for (label, _) in presets::PRESETS.iter() {
                        if ui.button(*label).clicked() {
                            self.load_preset(label);
                            ui.close_menu();
                        }
                    }
                });
                ui.separator();
                if ui.button(egui::RichText::new("使用说明").size(12.5)).clicked() {
                    if self.tool_place(DockWin::Help) == DockPlace::Hidden {
                        self.open_win(DockWin::Help);
                    } else {
                        self.close_win(DockWin::Help);
                    }
                    ui.close_menu();
                }
                if ui.button(egui::RichText::new("退出").size(12.5)).clicked() {
                    ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
                }
            });
            // 窗口菜单：打开 / 关闭工具窗口与布局重置（停靠位置通过拖动窗口标题栏完成）
            ui.menu_button(egui::RichText::new("窗口").size(12.5).color(TEXT), |ui| {
                self.window_menu_ui(ui);
            });
            ui.add_space(8.0);

            // 播放控制（三种：开始 / 暂停 / 复位）：
            // 开始↔暂停由空格 / F5 切换（暂停保留进度，继续从暂停处接着播）；复位回到起点，并保持复位前的播放 / 暂停状态。
            let playing = self.is_playing();
            let paused = self.is_paused();
            let (label, txt, fill, tip) = if playing {
                (
                    "⏸  暂停",
                    Color32::from_rgb(255, 224, 180),
                    alpha(AMBER, 44),
                    "暂停实时处理（空格 / F5）：冻结当前进度，开始后从暂停处继续",
                )
            } else if paused {
                (
                    "▶  开始",
                    Color32::from_rgb(214, 255, 248),
                    alpha(ACCENT, 40),
                    "继续播放（空格 / F5）：从暂停处继续",
                )
            } else {
                (
                    "▶  开始",
                    Color32::from_rgb(214, 255, 248),
                    alpha(ACCENT, 40),
                    "开始实时处理（空格 / F5）：从头开始",
                )
            };
            if widgets::flat_action_button(ui, label, txt, fill)
                .on_hover_text(tip)
                .clicked()
            {
                self.toggle_play_pause();
            }
            if widgets::flat_action_button(
                ui,
                "↺  复位",
                Color32::from_rgb(200, 216, 244),
                alpha(BLUE, 34),
            )
            .on_hover_text("复位：回到起点并清空全部节点状态（相位 / 文件播放进度 / 滤波状态等），保持当前的播放 / 暂停状态")
            .clicked()
            {
                self.reset_engine();
            }

            // 播放状态灯（静态，不做呼吸动画，减少每帧绘制与视觉噪音）
            if playing {
                let (rect, _) = ui.allocate_exact_size(egui::vec2(12.0, 14.0), egui::Sense::hover());
                ui.painter().circle_filled(rect.center(), 4.0, GREEN);
                ui.label(egui::RichText::new("实时").size(12.0).color(GREEN));
            } else if paused {
                let (rect, _) = ui.allocate_exact_size(egui::vec2(12.0, 14.0), egui::Sense::hover());
                ui.painter().circle_filled(rect.center(), 4.0, AMBER);
                ui.label(egui::RichText::new("已暂停").size(12.0).color(AMBER));
            } else {
                ui.label(egui::RichText::new("已停止").size(12.0).color(MUTED));
            }

            // 右侧：实时统计
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.add_space(4.0);
                let t = &self.tel;
                let stat = |ui: &mut egui::Ui, v: String, label: &str, color: Color32| {
                    ui.horizontal(|ui| {
                        ui.label(egui::RichText::new(v).size(12.5).strong().color(color));
                        ui.label(egui::RichText::new(label).size(11.0).color(MUTED));
                    });
                };
                if playing {
                    stat(ui, format!("{}%", t.cpu_load.clamp(0.0, 999.0).round() as i32), "负载", if t.cpu_load > 85.0 { RED } else if t.cpu_load > 60.0 { AMBER } else { GREEN });
                    stat(ui, format!("{} ms", t.latency_ms.round() as i32), "延迟", TEXT);
                    stat(ui, format!("{}", t.underruns), "欠载", if t.underruns > 0 { AMBER } else { GREEN });
                    stat(ui, format!("{:.1} kHz", t.sample_rate / 1000.0), "采样率", TEXT);
                } else if paused {
                    stat(ui, "已暂停".into(), "进度保留", AMBER);
                    stat(ui, format!("{:.1} kHz", self.project.sample_rate() / 1000.0), "采样率", TEXT_DIM);
                } else {
                    stat(ui, format!("{:.1} kHz", self.project.sample_rate() / 1000.0), "采样率", TEXT_DIM);
                    stat(ui, format!("{} ms", self.project.slice_ms()), "调度片", TEXT_DIM);
                }
            });
        });
    }

    // ---- 底栏 ----

    pub fn bottom_bar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal_centered(|ui| {
            ui.add_space(8.0);
            let running = self.is_running();
            let playing = self.is_playing();
            let paused = self.is_paused();
            let dot = if playing { GREEN } else if paused { AMBER } else { MUTED };
            let (rect, _) = ui.allocate_exact_size(egui::vec2(10.0, 10.0), egui::Sense::hover());
            ui.painter().circle_filled(rect.center(), 3.5, dot);
            let status = if paused {
                "已暂停（进度保留）".to_string()
            } else if self.tel.status.is_empty() {
                "空闲".to_string()
            } else {
                self.tel.status.clone()
            };
            ui.label(egui::RichText::new(status).size(12.0).color(if playing { TEXT_DIM } else if paused { AMBER } else { MUTED }));

            if !self.device_note.is_empty() {
                ui.label(egui::RichText::new("·").color(MUTED));
                ui.label(egui::RichText::new(&self.device_note).size(12.0).color(AMBER));
            }

            // 窗口栏：仅列出已打开的窗口；标题栏「✕」直接关闭后会从此处消失，可从顶栏「窗口」菜单重新打开
            let open_wins: Vec<DockWin> = DockWin::ALL.iter().copied().filter(|w| self.win_visible(*w)).collect();
            if !open_wins.is_empty() {
                ui.label(egui::RichText::new("·").color(MUTED));
                ui.label(egui::RichText::new("窗口").size(10.5).color(MUTED));
                for w in open_wins {
                    let place = self.tool_place(w);
                    let active = self.active_tool == w;
                    let shown = place != DockPlace::Bottom || active;
                    let acc = match w {
                        DockWin::Messages => ACCENT,
                        DockWin::Spectrum => PINK,
                        DockWin::Script => Color32::from_rgb(130, 190, 255),
                        DockWin::Melody => BLUE,
                        DockWin::Track => Color32::from_rgb(186, 148, 255),
                        DockWin::Image => Color32::from_rgb(110, 225, 175),
                        DockWin::Help => AMBER,
                        DockWin::Recorder => Color32::from_rgb(96, 210, 245),
                        DockWin::Spec3D => Color32::from_rgb(220, 130, 255),
                        DockWin::Fifth => Color32::from_rgb(255, 195, 110),
                        DockWin::IntervalBuffer => Color32::from_rgb(150, 220, 255),
                        DockWin::Scope => Color32::from_rgb(252, 200, 96),
                    };
                    let max_tag = if self.win_maximized(w) { " · 最大化" } else { "" };
                    let label = format!("● {}{}", w.title(), max_tag);
                    let resp = widgets::chip_button(ui, &label, shown, acc).on_hover_text(format!(
                        "{}（{}{}）\n点击切换到底部停靠；已停靠在底部且活动时再次点击关闭",
                        self.tool_window_title(w),
                        place.label(),
                        max_tag
                    ));
                    if resp.clicked() {
                        match place {
                            DockPlace::Bottom if active && !self.win_maximized(w) => {
                                self.close_win(w);
                            }
                            _ => {
                                self.set_win_maximized(w, false);
                                self.set_tool_place(w, DockPlace::Bottom);
                                self.active_tool = w;
                            }
                        }
                    }
                }
            }

            // 诊断（静态校验错误 + 引擎警告/运行错误）
            let mut errors: Vec<String> = Vec::new();
            for d in &self.analysis.diagnostics {
                if d.severity == "error" {
                    errors.push(d.message.clone());
                }
            }
            for d in &self.tel.diagnostics {
                if d.severity == "error" && !errors.contains(&d.message) {
                    errors.push(d.message.clone());
                }
            }
            if !errors.is_empty() {
                ui.label(egui::RichText::new("·").color(MUTED));
                let chip = egui::Button::new(
                    egui::RichText::new(format!("⚠ {} 个错误：{}", errors.len(), errors[0]))
                        .size(12.0)
                        .color(Color32::from_rgb(255, 214, 216)),
                )
                .fill(Color32::from_rgb(64, 28, 34))
                .stroke(egui::Stroke::NONE)
                .rounding(egui::Rounding::same(4.0));
                let resp = ui.add(chip);
                if resp.clicked() {
                    // 定位到第一个出错的节点
                    let err_node = self
                        .analysis
                        .diagnostics
                        .iter()
                        .find(|d| d.severity == "error" && d.node_id.is_some())
                        .and_then(|d| d.node_id.clone())
                        .or_else(|| self.tel.node_errors.keys().next().cloned());
                    if let Some(id) = err_node {
                        self.selected_nodes = vec![id];
                    }
                }
                resp.on_hover_text(errors.join("\n"));
            } else if !self.tel.diagnostics.is_empty() {
                ui.label(egui::RichText::new("·").color(MUTED));
                ui.label(
                    egui::RichText::new(format!("提示：{}", self.tel.diagnostics[0].message))
                        .size(12.0)
                        .color(AMBER),
                );
            }

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.add_space(6.0);
                let path_txt = self
                    .project_path
                    .as_ref()
                    .map(|p| p.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_default())
                    .unwrap_or_else(|| "未保存的工程".into());
                ui.label(
                    egui::RichText::new(format!(
                        "{}{} · {} 节点 / {} 连线",
                        if self.saved { "" } else { "● " },
                        path_txt,
                        self.project.nodes.len(),
                        self.project.connections.len()
                    ))
                    .size(11.0)
                    .color(if self.saved { MUTED } else { AMBER }),
                );
                ui.label(egui::RichText::new("·").color(MUTED));

                // ---- 电脑性能信息：系统 CPU / 内存、本进程 CPU / 内存、界面帧率 ----
                let p = self.perf.info;
                if running && p.fps > 0.0 {
                    let fps_col = if p.fps >= 50.0 {
                        TEXT_DIM
                    } else if p.fps >= 30.0 {
                        AMBER
                    } else {
                        RED
                    };
                    ui.label(
                        egui::RichText::new(format!("{:.1} ms · {:.0} fps", p.frame_ms, p.fps))
                            .size(11.0)
                            .color(fps_col),
                    )
                    .on_hover_text("界面刷新耗时 / 帧率：运行中每 16 ms 重绘一帧，频谱、时域图与电表随之刷新。");
                    ui.label(egui::RichText::new("·").color(MUTED));
                }
                let proc_col = if p.proc_cpu_pct > 80.0 { AMBER } else { TEXT_DIM };
                ui.label(
                    egui::RichText::new(format!("本进程 {:.0}% {:.0}M", p.proc_cpu_pct, p.proc_mem_mb))
                        .size(11.0)
                        .color(proc_col),
                )
                .on_hover_text("本软件进程的 CPU 占用（单核百分比，多线程可超过 100%）与工作集内存。");
                ui.label(egui::RichText::new("·").color(MUTED));
                let (mem_col, mem_txt) = if p.mem_total_mb > 0.0 {
                    let col = if p.mem_used_pct > 90.0 {
                        RED
                    } else if p.mem_used_pct > 75.0 {
                        AMBER
                    } else {
                        TEXT_DIM
                    };
                    (
                        col,
                        format!(
                            "内存 {:.0}% ({:.1}/{:.0}G)",
                            p.mem_used_pct,
                            p.mem_used_mb / 1024.0,
                            p.mem_total_mb / 1024.0
                        ),
                    )
                } else {
                    (MUTED, "内存 —".to_string())
                };
                ui.label(egui::RichText::new(mem_txt).size(11.0).color(mem_col))
                    .on_hover_text("电脑物理内存占用（系统已用 / 总内存，每 0.5 s 采样）。");
                ui.label(egui::RichText::new("·").color(MUTED));
                let cpu_col = if p.sys_cpu_pct > 85.0 {
                    RED
                } else if p.sys_cpu_pct > 60.0 {
                    AMBER
                } else {
                    TEXT_DIM
                };
                ui.label(egui::RichText::new(format!("CPU {:.0}%", p.sys_cpu_pct)).size(11.0).color(cpu_col))
                    .on_hover_text("电脑 CPU 总占用（每 0.5 s 采样）。");
                ui.label(egui::RichText::new("电脑性能").size(10.5).color(MUTED));
            });
        });
    }

    // ---- 浮层：toasts / 帮助 ----

    fn show_toasts(&mut self, ctx: &egui::Context) {
        let now = Instant::now();
        self.toasts.retain(|(_, t)| now.duration_since(*t).as_secs_f32() < 3.6);
        if self.toasts.is_empty() {
            return;
        }
        egui::Area::new(egui::Id::new("sg_toasts"))
            .anchor(egui::Align2::RIGHT_BOTTOM, egui::vec2(-16.0, -74.0))
            .order(egui::Order::Foreground)
            .interactable(false)
            .show(ctx, |ui| {
                for (msg, t) in self.toasts.iter().rev() {
                    let age = now.duration_since(*t).as_secs_f32();
                    let a = if age > 3.0 { ((3.6 - age) / 0.6).clamp(0.0, 1.0) } else { 1.0 };
                    egui::Frame::none()
                        .fill(alpha(Color32::from_rgb(27, 33, 44), (235.0 * a) as u8))
                        .stroke(egui::Stroke::new(1.0_f32, alpha(BORDER, (255.0 * a) as u8)))
                        .rounding(egui::Rounding::same(8.0))
                        .inner_margin(egui::Margin::symmetric(12.0, 7.0))
                        .show(ui, |ui| {
                            ui.label(egui::RichText::new(msg).size(12.5).color(alpha(TEXT, (255.0 * a) as u8)));
                        });
                    ui.add_space(4.0);
                }
            });
    }

    /// 「使用说明」窗口内容（由统一窗口框架绘制标题栏、停靠与最大化）。
    pub fn help_content(&mut self, ui: &mut egui::Ui) {
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.label(egui::RichText::new("实时工作方式").strong().color(ACCENT));
                ui.label("• 没有「预览渲染 / 导出」：点击「▶ 开始」后，引擎线程由声卡时钟持续驱动，从输入一路处理到输出，界面、电表、示波器与频谱都是实时刷新的。");
                ui.label("• 播放控制三种：「▶ 开始」开始 / 从暂停处继续，「⏸ 暂停」冻结当前进度（不丢状态），「↺ 复位」清空全部节点状态回到起点并保持复位前的播放 / 暂停状态（暂停时复位仍暂停，播放时复位继续播放）；空格 / F5 切换开始与暂停。");
                ui.label("• 播放或暂停中修改参数或连线都会自动热重建图（约 0.1 s 内生效），无需手动停止。");
                ui.label("• 声卡不可用或在「音频输出（声卡）」节点内把输出设备选为「空设备」时，使用墙钟按实时节拍驱动，输出静音，方便无声卡环境调试。");
                ui.add_space(6.0);
                ui.label(egui::RichText::new("画布操作").strong().color(ACCENT));
                ui.label("• 左键在空白处拖动框选节点（Shift / Ctrl 累加）；左键拖动标题栏移动节点；右键拖动平移画布；右键单点弹出菜单（空白处按输入 / 合成器 / 多波形合成 / 滤波器 / 运算器 / 通用 / 音频 / 射频 / 输出两级分类添加节点；「合成器」直接列出正弦 / 方波 / 锯齿 / 三角 / 脉冲振荡器、扫频、AM / FM / PM 合成、LFO、包络、音色塑形等预设，「多波形合成」直接列出多路波形相加 / 相乘 / 错时叠加 / 最大值 / 最小值 / FFT合成等预设，「滤波器」直接列出低通 / 高通 / 带通 / 陷波 / 架式均衡等预设，「运算器」直接列出增益 / 混音、I/Q 分路与取模 / 取相位、软硬削波与全半波整流、FFT 加窗、重采样、包络与脉冲成形等预设，创建出的与默认工程里使用的 wave_gen / wave_combine / analog_modem / IIR / FIR / nonlinear / routing 是同一种节点）。");
                ui.label("• 从输出端口 (右) 按住左键拖到输入端口 (左) 建立连线；点击连线选中，右键可删除连线。\n• 节点卡片内直接调节参数；带绿色调制端口（如 gain_db、freq）的参数可接入控制信号（LFO / 包络等）实时调制。");
                ui.label("• 滚轮缩放；Delete / Backspace 删除选中节点或连线；节点右键可旁路/删除/编辑脚本；双击频谱输出节点打开频谱放大窗。");
                ui.label("• 空格 / F5 开始 / 暂停；Ctrl+S 保存；Ctrl+O 打开；F11 全屏。全部窗口（消息输出 / 频谱放大 / Python 脚本编辑器 / 音程编辑器 / 音轨编辑器 / 无线图像解码 / 使用说明 / 波形记录器 / 3D 时域频谱图 / 五度图 / 音程缓存器 / 示波器）统一支持左 / 右 / 底部停靠与浮空、拖动切换、标题栏最大化 / 还原，标题栏「✕」直接关闭并从底栏窗口栏消失（可从顶栏「窗口」菜单重新打开）。脚本编辑器支持 Python 语法高亮。频谱放大窗与节点「显示模式」同步，工具栏可直接切换「李萨如」X/Y 轨迹。分析仪节点的「采样」组按显示模式给出该图表的采样参数（FFT 点数 / 频谱分桶 / 示波与时域样点 / 梅尔频带与历史行 / 瀑布频点与历史行 / 星座点数 / 李萨如点数与延迟），「眼图」组提供符号率 / 叠加轨迹数 / 采样相位 / 观测分量（I 或 Q），按符号周期折叠多段波形显示判决点张开度，改动后实时重建生效。");
                ui.label("• 画布为无限工作区，节点可自由拖出可视范围；缩放时会尽量保持指针下的节点完整可见；双击画布空白处、右键菜单「适应画布」可让全部节点重新完整显示。");
                ui.add_space(6.0);
                ui.label(egui::RichText::new("实时节点").strong().color(ACCENT));
                ui.label("• 声卡输入 / 声卡输出：真实设备采集与播放；输出设备在「音频输出（声卡）」节点卡片内的下拉中选择（默认设备 / 各声卡 / 空设备，切换后运行中立即重启输出；输入节点存在时才打开麦克风）。");
                ui.label("• 文件输入 / 文件输出：载入音频后在实时时钟下播放 / 逐块录制 WAV、CSV、RAW。");
                ui.label("• 波形、噪声、扫频、工频哼声（基频 + 2/3/4 次谐波 + 左右相位差）等源在实时时钟下连续产生；「脉冲发射器」按波宽/间隔/数量/半波/边沿发射完整脉冲序列（改总时长可反推数量）；「编辑器」大类的「音程编辑器」输入一路声音后，在钢琴卷帘中编辑不同时间的音调即可变调演奏成乐曲，「音轨编辑器」按多轨时间轴编排片段、静音/独奏与声像并混合输出；两个编辑窗口均支持最大化 / 还原且编辑时位置稳定；频域输出（分析仪）是输出类汇点节点，在节点卡片内实时显示频谱 / 时域图 / 梅尔频谱 / 瀑布 / 星座 / 电平。");
                ui.label("• 输入节点「音频输入（声卡）」采集麦克风 / 线路输入；「系统内部声音输入」通过 Windows WASAPI 环回（Loopback）采集当前输出设备正在播放的系统内部混音（系统提示音、播放器、浏览器音频等，无需开启「立体声混音」），环回跟随声卡输出设备下拉选择，与麦克风输入各用独立采集环、可同时在同一图里使用；不支持环回的平台或打开失败时输出静音并在底栏提示。");
                ui.label("• 峰值归一化：按目标 dBFS 缩放峰值，「累计峰值」无延迟且整段结束即达到全局目标峰值（不越界），「逐片精确归一」按每片峰值归一。");
                ui.label("• 案例「阿波罗通信混声」（文件 → 载入示例）：300 Hz 二阶高通 → 2.5 kHz 四阶低通 → 峰值归一 → 12/18/24 dB 硬削波三档 → 2.5 kHz 低通 → 58 Hz 哼声 + 180 Hz–9 kHz 嘶嘶声 → −1 dBFS 归一 → 48 kHz 立体声 WAV 录制。");
                ui.label("• 案例「16-QAM 星座观测」（文件 → 载入示例）：两路「数字调制源」输出复基带 I/Q，接入星座图对比理想 4×4 点云与噪声 + 相位旋转后的扩散效果；可实时调调制方式、符号率、噪声、相位旋转、载波频偏并滚轮缩放星座图。");
                ui.label("• 案例「眼图观测（QPSK / 16-QAM）」（文件 → 载入示例）：2400 Bd 下三路对比眼图——理想 QPSK 清晰单眼、加噪 QPSK 眼图模糊、16-QAM 经理想带宽受限低通产生码间干扰（ISI）使四电平三只眼收窄；眼图按符号周期折叠叠加，可在节点「眼图」组调符号率、叠加轨迹数、采样相位与 I/Q 分量。");
                ui.label("• 案例「AM 无线电图像传输」/「FM 无线电图像传输」（文件 → 载入示例）：「无线图像源」生成 SSTV 副载波，经 AM 调幅或 FM 调频 + 信道噪声后由包络检波 / NCO 下变频 + 鉴频还原，接入「无线图像解码器」逐行还原彩色画面；双击解码器节点打开「无线图像解码」窗口（可停靠 / 最大化 / 保存 PNG）。");
                ui.label("• 「波形记录器」输出节点：从播放开始持续记录波形，按「↺ 复位」清空；窗口内时间轴一直增长，支持滚轮 / 按钮缩放、拖动与滚动条左右滚动，同时显示长时时域图与无限历史瀑布图（横轴时间、纵轴频率），放大到最近 0.68 s 自动切换原始样点细节；点击节点标题栏「打开窗口」按钮即可打开对应窗口，窗口尺寸只随手动调整而不自动增高。「3D 时域频谱图」输出节点以伪 3D 透视曲面呈现时间 × 频率 × 幅度（dBFS），可在 3D 视图上按住右键拖动旋转视角，或用滑块调视角 / 俯仰 / 高度 / 行数。音频处理「八度升降」节点按周期锁定的双读头 Hann 交叉淡变实现升 / 降八度变调（保持时长不变、纯音无深幅度调制），支持干湿混合。");
                ui.label("• 案例「AM 调制 / FM 调制」（输入音频 → 已调信号）与「AM 解调 / FM 解调」（已调信号 → 声音）：四组开箱即用的模拟无线电收发链路，可把声卡输入或文件输入接到调制端，也可把已调信号送入解调端还原声音。");
                ui.label("• 音程数据链路：统一信号模型在「采样流 / 谱帧 / 控制量」之外新增「音程数据」（粉色端口），承载最接近的 MIDI 音高、相对参考音的半音数、音分偏差与置信度。「音程编辑器」在变调声音的「出」端口之外新增「音程」输出，随钢琴卷帘同步吐出当前音符的音程数据；「最接近音程」处理节点输入任意声音，用降采样 YIN 基频检测算出与参考音最接近的音程；「五度图」输出节点接收音程数据，以五度圈（顺时针每格 +7 半音 = 纯五度）显示当前音程、音分偏差、置信度与十二音级历史强度，可点标题栏「打开窗口」查看大图；「暂留」开关控制历史余辉与连线是否保留，开启「变化连线」（直线 / 弧线）后每次音程变化都会从前一音程画连线到下一音程，并用「连线保留数量」限制最多显示多少条。「音程缓存器」输出节点接收音程数据，把持续算出的接近音程按时间与时长合并记为音符片段（钢琴卷帘时间轴，可缩放滚动，最短音符 / 置信门限 / 缓存上限可调），点击「反算为乐谱」可把缓存的音符写回音程编辑器，实现音程编辑器的反算。案例「五度图与音程检测」与「音程缓存与乐谱反算」分别演示乐谱驱动、实时检测与反算闭环。");
                ui.label("• 示波器（输出类汇点）：按触发条件（自动 / 上升沿 / 下降沿 / 自由扫描）一次采集一段波形；开启「波形暂留」后，新采集与历史采集叠加，且每来一次新采集旧波形按「淡出系数」逐次变淡（第 2 次采集时第 1 次变淡，第 3 次采集时第 2 次变淡、第 1 次更淡），「暂留深度」控制最多叠加多少条采集。可设采样时长、触发电平、采集间隔与幅度范围；案例「示波器暂留叠加」并排对比暂留叠加与仅最新单次采集。");
                ui.label("• Python 脚本节点：右键添加脚本节点后在浮动编辑窗口里保存 .py / 加载 .py，再「编译为节点」→「信任并运行」后加入实时图（脚本经隔离工作进程执行）。");
                ui.add_space(6.0);
                ui.label(egui::RichText::new("实时延迟说明").strong().color(ACCENT));
                ui.label("• 延迟 ≈ 输出环余量（约 25 ms） + 声卡硬件缓冲 + 一个调度片（默认 5 ms）。顶部栏显示的是估算值。");
            });
    }
}

pub fn load_project_file(path: &str) -> Result<(Project, PathBuf), String> {
    let pb = PathBuf::from(path);
    let text = std::fs::read_to_string(&pb).map_err(|e| format!("无法读取工程文件：{e}"))?;
    let project: Project = serde_json::from_str(&text).map_err(|e| format!("工程文件格式错误：{e}"))?;
    Ok((project, pb))
}

pub fn save_project_file(project: &Project, path: &std::path::Path) -> Result<(), String> {
    let text = serde_json::to_string_pretty(project).map_err(|e| e.to_string())?;
    std::fs::write(path, text).map_err(|e| format!("写入失败：{e}"))
}

impl eframe::App for App {
    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        // 不透明深色清屏：首帧 / 隐藏绘制阶段任何未覆盖区域都是主题底色，不出现白屏或半透明闪烁
        let c = theme::CANVAS;
        [c.r() as f32 / 255.0, c.g() as f32 / 255.0, c.b() as f32 / 255.0, 1.0]
    }

    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        let now = Instant::now();
        let dt_raw = now.duration_since(self.last_frame).as_secs_f32();
        let dt = dt_raw.clamp(0.0, 0.2);
        self.last_frame = now;
        // 工具窗口拖动：松开时决定停靠 / 浮空
        self.tool_drag_update(ctx);
        // 内置自动截图（`--shots <目录>`）
        if let Some(mut shots) = self.autoshot.take() {
            shots.tick(self, ctx, dt_raw * 1000.0);
            if !shots.is_done() {
                self.autoshot = Some(shots);
            }
        }
        self.apply_analysis();
        self.apply_pending_rebuild();
        self.refresh_telemetry();
        self.perf.tick(dt_raw);
        self.log_new_diagnostics();
        self.update_meters(dt);
        self.handle_shortcuts(ctx);

        egui::TopBottomPanel::top("top_bar")
            .exact_height(38.0)
            .frame(
                egui::Frame::none()
                    .fill(Color32::from_rgb(17, 20, 26))
                    .inner_margin(egui::Margin::symmetric(8.0, 0.0))
                    .stroke(egui::Stroke::new(1.0_f32, BORDER)),
            )
            .show(ctx, |ui| self.top_bar(ui));

        // 底栏（最底部）
        egui::TopBottomPanel::bottom("status_bar")
            .exact_height(28.0)
            .frame(
                egui::Frame::none()
                    .fill(Color32::from_rgb(16, 19, 25))
                    .inner_margin(egui::Margin::symmetric(4.0, 0.0))
                    .stroke(egui::Stroke::new(1.0_f32, BORDER)),
            )
            .show(ctx, |ui| self.bottom_bar(ui));

        // 停靠到底部的工具窗口内容（紧贴底栏上方，与常见工作软件一致；可拖动上沿调整高度）
        self.tool_bottom_content(ctx);
        // 停靠到左 / 右侧的工具窗口
        self.tool_side_panels(ctx);

        // 画布占满剩余中央区域；节点参数内嵌在节点卡片内，右键空画布弹出分层节点菜单
        egui::CentralPanel::default()
            .frame(egui::Frame::none().fill(CANVAS))
            .show(ctx, |ui| self.canvas_ui(ui));

        // 全部浮空窗口（含脚本 / 音程 / 音轨 / 使用说明）
        self.tool_float_windows(ctx);
        // 最大化窗口（铺满可用工作区）
        self.win_maximized_overlay(ctx);
        // 拖动窗口时的停靠区高亮与浮空预览
        self.tool_drag_overlay(ctx);
        self.show_toasts(ctx);

        // 实时刷新：播放中 16 ms 一帧；暂停 / 停止时低频刷新（通知淡出 / 底栏性能数值更新）
        if self.is_playing() {
            ctx.request_repaint_after(Duration::from_millis(16));
        } else if self.pending_rebuild.is_some() {
            // 暂停中编辑参数 / 连线：仍需按防抖时间唤醒界面提交热重建
            ctx.request_repaint_after(Duration::from_millis(40));
        } else if !self.toasts.is_empty() {
            ctx.request_repaint_after(Duration::from_millis(50));
        } else {
            ctx.request_repaint_after(Duration::from_millis(500));
        }
    }
}

impl Drop for App {
    fn drop(&mut self) {
        self.shutdown_engine();
    }
}

/// 用于错误/提示中展示参数默认值（保留给检查器调用）。
pub fn param_default_text(p: &catalog::CatalogParam) -> String {
    p.default.as_ref().map(value_label).unwrap_or_default()
}

#[allow(dead_code)]
fn _keep_json_macro(_: Value) {
    let _ = json!(null);
}
