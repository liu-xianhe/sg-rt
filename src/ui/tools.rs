//! 全部窗口（消息输出 / 频谱放大 / Python 脚本编辑器 / 音程编辑器 / 音轨编辑器 / 无线图像解码 / 使用说明 / 波形记录器 / 3D 时域频谱图 / 五度图 / 音程缓存器 / 示波器）
//! 的统一停靠、最大化与直接关闭；操作日志与拖拽停靠。
//! 窗口位置：Hidden（直接关闭）/ Left / Right / Bottom（底边停靠，底栏上方）/ Float（浮空窗口）。
//! 停靠方式：按住窗口自绘标题栏拖动即浮空；拖动时显示左 / 右 / 底部停靠区，松开在对应区域即停靠，
//! 松开在其他位置则保持浮空；标题栏最大化按钮可铺满画布，关闭按钮直接关闭并从窗口栏消失；Esc 取消拖动。

use super::app::App;
use super::theme::*;
use super::widgets;
use crate::engine::AnalyzerData;
use egui::{Align2, Color32, FontId, Id, Pos2, Rect, RichText, Rounding, Sense, Stroke, Ui, Vec2};
use std::collections::HashSet;

/// 工作台内所有可停靠 / 可最大化 / 可直接关闭的窗口。
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum DockWin {
    Messages,
    Spectrum,
    Script,
    Melody,
    Track,
    Image,
    Help,
    Recorder,
    Spec3D,
    Fifth,
    IntervalBuffer,
    Scope,
}

impl DockWin {
    pub const ALL: [DockWin; 12] = [
        DockWin::Messages,
        DockWin::Spectrum,
        DockWin::Script,
        DockWin::Melody,
        DockWin::Track,
        DockWin::Image,
        DockWin::Help,
        DockWin::Recorder,
        DockWin::Spec3D,
        DockWin::Fifth,
        DockWin::IntervalBuffer,
        DockWin::Scope,
    ];

    pub fn id(self) -> &'static str {
        match self {
            DockWin::Messages => "messages",
            DockWin::Spectrum => "spectrum",
            DockWin::Script => "script",
            DockWin::Melody => "melody",
            DockWin::Track => "track",
            DockWin::Image => "image",
            DockWin::Help => "help",
            DockWin::Recorder => "recorder",
            DockWin::Spec3D => "spec3d",
            DockWin::Fifth => "fifth",
            DockWin::IntervalBuffer => "interval_buffer",
            DockWin::Scope => "scope",
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            DockWin::Messages => "消息输出",
            DockWin::Spectrum => "频谱放大",
            DockWin::Script => "Python 脚本编辑器",
            DockWin::Melody => "音程编辑器",
            DockWin::Track => "音轨编辑器",
            DockWin::Image => "无线图像解码",
            DockWin::Help => "使用说明",
            DockWin::Recorder => "波形记录器",
            DockWin::Spec3D => "3D 时域频谱图",
            DockWin::Fifth => "五度图",
            DockWin::IntervalBuffer => "音程缓存器",
            DockWin::Scope => "示波器",
        }
    }

    pub fn idx(self) -> usize {
        match self {
            DockWin::Messages => 0,
            DockWin::Spectrum => 1,
            DockWin::Script => 2,
            DockWin::Melody => 3,
            DockWin::Track => 4,
            DockWin::Image => 5,
            DockWin::Help => 6,
            DockWin::Recorder => 7,
            DockWin::Spec3D => 8,
            DockWin::Fifth => 9,
            DockWin::IntervalBuffer => 10,
            DockWin::Scope => 11,
        }
    }

    /// 与某个节点绑定的编辑窗口（节点删除或窗口关闭时一并清空绑定）。
    pub fn node_bound(self) -> bool {
        matches!(
            self,
            DockWin::Script | DockWin::Melody | DockWin::Track | DockWin::Image | DockWin::Recorder | DockWin::Spec3D | DockWin::Fifth | DockWin::IntervalBuffer | DockWin::Scope
        )
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum DockPlace {
    #[default]
    Hidden,
    Left,
    Right,
    Bottom,
    Float,
}

impl DockPlace {
    pub fn label(self) -> &'static str {
        match self {
            DockPlace::Hidden => "关闭",
            DockPlace::Left => "左侧",
            DockPlace::Right => "右侧",
            DockPlace::Bottom => "底部",
            DockPlace::Float => "浮空",
        }
    }
}

/// 浮空窗口的位置与尺寸（egui::Window 状态同步到此处，供拖动预览与重置使用）。
#[derive(Clone, Copy, Debug)]
pub struct ToolFloat {
    pub pos: Pos2,
    pub size: Vec2,
    /// 下一帧强制把窗口移到 pos（刚浮空 / 重置布局时）
    pub force_pos: bool,
}

impl ToolFloat {
    pub fn default_for(w: DockWin) -> Self {
        match w {
            DockWin::Messages => Self {
                pos: Pos2::new(160.0, 120.0),
                size: Vec2::new(680.0, 360.0),
                force_pos: true,
            },
            DockWin::Spectrum => Self {
                pos: Pos2::new(240.0, 110.0),
                size: Vec2::new(860.0, 560.0),
                force_pos: true,
            },
            DockWin::Script => Self {
                pos: Pos2::new(180.0, 90.0),
                size: Vec2::new(720.0, 700.0),
                force_pos: true,
            },
            DockWin::Melody => Self {
                pos: Pos2::new(60.0, 70.0),
                size: Vec2::new(880.0, 620.0),
                force_pos: true,
            },
            DockWin::Track => Self {
                pos: Pos2::new(90.0, 80.0),
                size: Vec2::new(1080.0, 680.0),
                force_pos: true,
            },
            DockWin::Image => Self {
                pos: Pos2::new(180.0, 90.0),
                size: Vec2::new(720.0, 640.0),
                force_pos: true,
            },
            DockWin::Help => Self {
                pos: Pos2::new(320.0, 140.0),
                size: Vec2::new(500.0, 620.0),
                force_pos: true,
            },
            DockWin::Recorder => Self {
                pos: Pos2::new(120.0, 90.0),
                size: Vec2::new(940.0, 620.0),
                force_pos: true,
            },
            DockWin::Spec3D => Self {
                pos: Pos2::new(160.0, 90.0),
                size: Vec2::new(860.0, 600.0),
                force_pos: true,
            },
            DockWin::Fifth => Self {
                pos: Pos2::new(200.0, 90.0),
                size: Vec2::new(820.0, 580.0),
                force_pos: true,
            },
            DockWin::IntervalBuffer => Self {
                pos: Pos2::new(260.0, 110.0),
                size: Vec2::new(860.0, 480.0),
                force_pos: true,
            },
            DockWin::Scope => Self {
                pos: Pos2::new(220.0, 100.0),
                size: Vec2::new(900.0, 520.0),
                force_pos: true,
            },
        }
    }
}

/// 拖动中的窗口：原停靠位置、浮空后的尺寸、指针在窗口内的抓取偏移与当前指针位置。
#[derive(Clone, Debug)]
pub struct ToolDrag {
    pub win: DockWin,
    pub from: DockPlace,
    pub size: Vec2,
    pub grab: Vec2,
    pub pointer: Pos2,
    /// 自动截图脚本模拟拖动时保持显示，不读取真实鼠标按键
    pub simulated: bool,
}

/// 画布上的三个停靠区（左侧 / 右侧 / 底部）；其余区域松开则保持浮空。
pub struct DockZones {
    pub canvas: Rect,
    pub left: Rect,
    pub right: Rect,
    pub bottom: Rect,
}

impl DockZones {
    pub fn at(&self, p: Pos2) -> Option<DockPlace> {
        if self.left.contains(p) {
            Some(DockPlace::Left)
        } else if self.right.contains(p) {
            Some(DockPlace::Right)
        } else if self.bottom.contains(p) {
            Some(DockPlace::Bottom)
        } else {
            None
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum LogLevel {
    Info,
    Warn,
    Error,
}

impl LogLevel {
    pub fn tag(&self) -> &'static str {
        match self {
            LogLevel::Info => "信息",
            LogLevel::Warn => "警告",
            LogLevel::Error => "错误",
        }
    }

    pub fn color(&self) -> Color32 {
        match self {
            LogLevel::Info => Color32::from_rgb(96, 188, 176),
            LogLevel::Warn => AMBER,
            LogLevel::Error => Color32::from_rgb(240, 120, 126),
        }
    }
}

#[derive(Clone, Debug)]
pub struct LogEntry {
    pub time: String,
    pub level: LogLevel,
    pub text: String,
}

/// 按文本自动判断日志级别（toast 消息共用）。
pub fn classify_message(msg: &str) -> LogLevel {
    const ERRORS: [&str; 10] = ["失败", "错误", "不可用", "不能", "异常", "无效", "缺少", "不支持", "不存在", "无法"];
    const WARNS: [&str; 5] = ["警告", "降级", "未信任", "需重新", "已改动"];
    if ERRORS.iter().any(|k| msg.contains(k)) {
        LogLevel::Error
    } else if WARNS.iter().any(|k| msg.contains(k)) {
        LogLevel::Warn
    } else {
        LogLevel::Info
    }
}

/// 频谱放大窗的视图状态：横向频率缩放 / 平移、频率轴刻度方式、峰值保持。
#[derive(Clone)]
pub struct SpectrumZoomState {
    /// 频率轴缩放倍数（1 = 全带 0..fs/2）
    pub zoom: f32,
    /// 可见窗口中心在 0..1（归一化频率）中的位置
    pub center: f32,
    /// 对数频率横轴
    pub log_freq: bool,
    /// 显示峰值保持包络
    pub show_hold: bool,
    /// 各频点的峰值保持（dBFS）
    pub hold: Vec<f32>,
    pub last_frames: u64,
}

impl Default for SpectrumZoomState {
    fn default() -> Self {
        Self {
            zoom: 1.0,
            center: 0.5,
            log_freq: false,
            show_hold: true,
            hold: Vec::new(),
            last_frames: 0,
        }
    }
}

impl SpectrumZoomState {
    pub fn reset(&mut self) {
        self.zoom = 1.0;
        self.center = 0.5;
        self.hold.clear();
        self.last_frames = 0;
    }

    pub fn bins<'a>(data: &'a AnalyzerData) -> &'a [f32] {
        if data.spectrum_fine.len() >= 2 {
            &data.spectrum_fine
        } else {
            &data.spectrum
        }
    }

    /// 每来一帧新快照更新一次峰值保持（慢速回落）。
    pub fn update_hold(&mut self, data: &AnalyzerData) {
        let vals = Self::bins(data);
        if vals.is_empty() {
            return;
        }
        if self.hold.len() != vals.len() {
            self.hold = vals.to_vec();
            self.last_frames = data.frames_seen;
            return;
        }
        if data.frames_seen == self.last_frames {
            return;
        }
        self.last_frames = data.frames_seen;
        for (h, &v) in self.hold.iter_mut().zip(vals.iter()) {
            *h = (*h - 0.8).max(v);
        }
    }
}

#[cfg(windows)]
fn now_hms() -> String {
    #[repr(C)]
    struct SystemTime {
        w_year: u16,
        w_month: u16,
        w_day_of_week: u16,
        w_day: u16,
        w_hour: u16,
        w_minute: u16,
        w_second: u16,
        w_milliseconds: u16,
    }
    extern "system" {
        fn GetLocalTime(st: *mut SystemTime);
    }
    unsafe {
        let mut st: SystemTime = std::mem::zeroed();
        GetLocalTime(&mut st);
        format!("{:02}:{:02}:{:02}", st.w_hour, st.w_minute, st.w_second)
    }
}

#[cfg(not(windows))]
fn now_hms() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    format!("{:02}:{:02}:{:02}Z", (secs / 3600) % 24, (secs / 60) % 60, secs % 60)
}

impl App {
    // ---- 消息输出 ----

    pub fn log(&mut self, level: LogLevel, msg: impl Into<String>) {
        let text = msg.into();
        if text.trim().is_empty() {
            return;
        }
        self.msg_log.push(LogEntry { time: now_hms(), level, text });
        if self.msg_log.len() > 800 {
            self.msg_log.drain(0..200);
        }
    }

    /// 把新出现的诊断错误 / 警告 / 节点运行错误写入消息输出窗（同一消息只记一次）。
    pub fn log_new_diagnostics(&mut self) {
        let mut current: Vec<(LogLevel, String)> = Vec::new();
        for d in &self.analysis.diagnostics {
            let lvl = if d.severity == "error" { LogLevel::Error } else { LogLevel::Warn };
            current.push((lvl, d.message.clone()));
        }
        for d in &self.tel.diagnostics {
            let lvl = if d.severity == "error" { LogLevel::Error } else { LogLevel::Warn };
            current.push((lvl, d.message.clone()));
        }
        let mut node_errs: Vec<(String, String)> = self
            .tel
            .node_errors
            .iter()
            .map(|(id, e)| (id.clone(), e.clone()))
            .collect();
        node_errs.sort_by(|a, b| a.0.cmp(&b.0));
        for (id, e) in node_errs {
            let title = self.node_by_id(&id).map(|n| self.node_title(n)).unwrap_or(id);
            current.push((LogLevel::Error, format!("节点「{title}」：{e}")));
        }
        let mut seen: HashSet<String> = HashSet::new();
        for (lvl, msg) in current {
            if !self.logged_issues.contains(&msg) {
                self.log(lvl, msg.clone());
            }
            seen.insert(msg);
        }
        self.logged_issues = seen;
    }

    // ---- 窗口位置管理 ----

    pub fn tool_place(&self, w: DockWin) -> DockPlace {
        match w {
            DockWin::Messages => self.tool_messages,
            DockWin::Spectrum => self.tool_spectrum,
            DockWin::Script => self.tool_script,
            DockWin::Melody => self.tool_melody,
            DockWin::Track => self.tool_track,
            DockWin::Image => self.tool_image,
            DockWin::Help => self.tool_help,
            DockWin::Recorder => self.tool_recorder,
            DockWin::Spec3D => self.tool_spec3d,
            DockWin::Fifth => self.tool_fifth,
            DockWin::IntervalBuffer => self.tool_interval_buffer,
            DockWin::Scope => self.tool_scope,
        }
    }

    fn tool_place_mut(&mut self, w: DockWin) -> &mut DockPlace {
        match w {
            DockWin::Messages => &mut self.tool_messages,
            DockWin::Spectrum => &mut self.tool_spectrum,
            DockWin::Script => &mut self.tool_script,
            DockWin::Melody => &mut self.tool_melody,
            DockWin::Track => &mut self.tool_track,
            DockWin::Image => &mut self.tool_image,
            DockWin::Help => &mut self.tool_help,
            DockWin::Recorder => &mut self.tool_recorder,
            DockWin::Spec3D => &mut self.tool_spec3d,
            DockWin::Fifth => &mut self.tool_fifth,
            DockWin::IntervalBuffer => &mut self.tool_interval_buffer,
            DockWin::Scope => &mut self.tool_scope,
        }
    }

    /// 与窗口绑定的节点 id（脚本 / 音程 / 音轨 / 无线图像解码窗口）。
    pub fn win_node_id(&self, w: DockWin) -> Option<&str> {
        match w {
            DockWin::Script => self.script_edit_node.as_deref(),
            DockWin::Melody => self.melody_edit_node.as_deref(),
            DockWin::Track => self.track_edit_node.as_deref(),
            DockWin::Image => self.image_dec_node.as_deref(),
            DockWin::Recorder => self.recorder_node.as_deref(),
            DockWin::Spec3D => self.spec3d_node.as_deref(),
            DockWin::Fifth => self.fifth_node.as_deref(),
            DockWin::IntervalBuffer => self.interval_buffer_node.as_deref(),
            DockWin::Scope => self.scope_node.as_deref(),
            _ => None,
        }
    }

    fn clear_win_node(&mut self, w: DockWin) {
        match w {
            DockWin::Script => self.script_edit_node = None,
            DockWin::Melody => self.melody_edit_node = None,
            DockWin::Track => self.track_edit_node = None,
            DockWin::Image => self.image_dec_node = None,
            DockWin::Recorder => self.recorder_node = None,
            DockWin::Spec3D => self.spec3d_node = None,
            DockWin::Fifth => self.fifth_node = None,
            DockWin::IntervalBuffer => self.interval_buffer_node = None,
            DockWin::Scope => self.scope_node = None,
            _ => {}
        }
    }

    pub fn win_maximized(&self, w: DockWin) -> bool {
        self.tool_maximized[w.idx()]
    }

    pub fn set_win_maximized(&mut self, w: DockWin, v: bool) {
        if v {
            self.tool_maximized = [false; 12];
        }
        self.tool_maximized[w.idx()] = v;
    }

    /// 窗口当前是否真的有内容可显示（已打开且绑定节点仍存在）。
    pub fn win_visible(&self, w: DockWin) -> bool {
        if self.tool_place(w) == DockPlace::Hidden {
            return false;
        }
        if w.node_bound() {
            let Some(id) = self.win_node_id(w) else { return false };
            let ty = match w {
                DockWin::Script => "script",
                DockWin::Melody => "melody_editor",
                DockWin::Track => "track_editor",
                DockWin::Image => "radio_image_decoder",
                DockWin::Recorder => "recorder",
                DockWin::Spec3D => "spectrogram3d",
                DockWin::Fifth => "fifth_circle",
                DockWin::IntervalBuffer => "interval_buffer",
                DockWin::Scope => "oscilloscope",
                _ => return true,
            };
            return self.node_by_id(id).map(|n| n.ty == ty).unwrap_or(false);
        }
        true
    }

    /// 自绘标题栏「✕」：直接关闭窗口（清空绑定节点与最大化状态），并从底栏窗口栏消失。
    pub fn close_win(&mut self, w: DockWin) {
        if self.tool_place(w) == DockPlace::Hidden {
            self.tool_maximized[w.idx()] = false;
            self.clear_win_node(w);
            return;
        }
        let title = self.tool_window_title(w);
        self.tool_maximized[w.idx()] = false;
        self.clear_win_node(w);
        *self.tool_place_mut(w) = DockPlace::Hidden;
        self.log(LogLevel::Info, format!("窗口已关闭：{title}"));
    }

    pub fn set_tool_place(&mut self, w: DockWin, place: DockPlace) {
        if place == DockPlace::Hidden {
            self.close_win(w);
            return;
        }
        let cur = self.tool_place(w);
        if cur == place {
            return;
        }
        *self.tool_place_mut(w) = place;
        let title = self.tool_window_title(w);
        match place {
            DockPlace::Hidden => unreachable!(),
            DockPlace::Left => self.log(LogLevel::Info, format!("窗口停靠到左侧：{title}")),
            DockPlace::Right => self.log(LogLevel::Info, format!("窗口停靠到右侧：{title}")),
            DockPlace::Bottom => {
                self.active_tool = w;
                self.log(LogLevel::Info, format!("窗口停靠到底部：{title}"));
            }
            DockPlace::Float => {
                self.active_tool = w;
                self.log(LogLevel::Info, format!("窗口已浮空：{title}"));
            }
        }
    }

    /// 顶栏「窗口」菜单重新打开已关闭的窗口；节点编辑窗自动选取同类首个节点。
    pub fn open_win(&mut self, w: DockWin) {
        if w.node_bound() && self.win_node_id(w).is_none() {
            let ty = match w {
                DockWin::Script => "script",
                DockWin::Melody => "melody_editor",
                DockWin::Track => "track_editor",
                DockWin::Image => "radio_image_decoder",
                    DockWin::Recorder => "recorder",
                    DockWin::Spec3D => "spectrogram3d",
                    DockWin::Fifth => "fifth_circle",
                    DockWin::IntervalBuffer => "interval_buffer",
                    DockWin::Scope => "oscilloscope",
                    _ => "",
                };
                if let Some(n) = self.project.nodes.iter().find(|n| n.ty == ty) {
                    let id = n.id.clone();
                    match w {
                        DockWin::Script => self.script_edit_node = Some(id),
                        DockWin::Melody => self.melody_edit_node = Some(id),
                        DockWin::Track => self.track_edit_node = Some(id),
                        DockWin::Image => self.image_dec_node = Some(id),
                        DockWin::Recorder => self.recorder_node = Some(id),
                        DockWin::Spec3D => self.spec3d_node = Some(id),
                        DockWin::Fifth => self.fifth_node = Some(id),
                        DockWin::IntervalBuffer => self.interval_buffer_node = Some(id),
                        DockWin::Scope => self.scope_node = Some(id),
                        _ => {}
                    }
            } else {
                self.toast(format!("当前工程没有「{}」节点，请先添加", w.title()));
                return;
            }
        }
        let place = match w {
            DockWin::Messages | DockWin::Spectrum => DockPlace::Bottom,
            _ => DockPlace::Float,
        };
        if self.tool_place(w) == DockPlace::Hidden {
            self.set_tool_place(w, place);
        } else {
            self.active_tool = w;
        }
    }

    /// 从节点卡片 / 右键菜单打开某个节点编辑窗口：绑定节点并以浮空显示（之后可停靠 / 最大化）。
    pub fn open_editor_win(&mut self, w: DockWin, id: String) {
        match w {
            DockWin::Script => self.script_edit_node = Some(id),
            DockWin::Melody => self.melody_edit_node = Some(id),
            DockWin::Track => self.track_edit_node = Some(id),
            DockWin::Image => self.image_dec_node = Some(id),
            DockWin::Recorder => self.recorder_node = Some(id),
            DockWin::Spec3D => self.spec3d_node = Some(id),
            DockWin::Fifth => self.fifth_node = Some(id),
            DockWin::IntervalBuffer => self.interval_buffer_node = Some(id),
            DockWin::Scope => self.scope_node = Some(id),
            _ => return,
        }
        self.set_tool_place(w, DockPlace::Float);
        self.tool_float[w.idx()].force_pos = true;
    }

    pub fn open_tool(&mut self, w: DockWin) {
        self.open_win(w);
    }

    /// 双击频谱输出节点或从菜单调用：在频谱放大窗中显示该节点的频谱。
    pub fn open_spectrum_zoom(&mut self, node_id: &str) {
        let switched = self.spectrum_zoom_node.as_deref() != Some(node_id);
        let was_hidden = self.tool_place(DockWin::Spectrum) == DockPlace::Hidden;
        if switched {
            self.spectrum_zoom_node = Some(node_id.to_string());
            self.spectrum_zoom.reset();
        }
        let place = self.tool_place(DockWin::Spectrum);
        if place == DockPlace::Hidden {
            self.set_tool_place(DockWin::Spectrum, DockPlace::Bottom);
        } else {
            self.active_tool = DockWin::Spectrum;
        }
        if switched || was_hidden {
            let name = self
                .node_by_id(node_id)
                .map(|n| self.node_title(n))
                .unwrap_or_else(|| node_id.to_string());
            self.log(LogLevel::Info, format!("频谱放大窗：{name}"));
        }
    }

    pub fn tool_window_title(&self, w: DockWin) -> String {
        match w {
            DockWin::Messages => "消息输出".to_string(),
            DockWin::Spectrum => match &self.spectrum_zoom_node {
                Some(id) => {
                    let name = self
                        .node_by_id(id)
                        .map(|n| self.node_title(n))
                        .unwrap_or_else(|| "已删除".into());
                    format!("频谱放大 · {name}")
                }
                None => "频谱放大".to_string(),
            },
            DockWin::Script => match self.win_node_id(w).map(|id| self.node_by_id(id).map(|n| self.node_title(n))) {
                Some(Some(name)) => format!("Python 脚本编辑器 · {name}"),
                _ => "Python 脚本编辑器".to_string(),
            },
            DockWin::Melody => match self.win_node_id(w).map(|id| self.node_by_id(id).map(|n| self.node_title(n))) {
                Some(Some(name)) => format!("音程编辑器 · {name}"),
                _ => "音程编辑器".to_string(),
            },
            DockWin::Track => match self.win_node_id(w).map(|id| self.node_by_id(id).map(|n| self.node_title(n))) {
                Some(Some(name)) => format!("音轨编辑器 · {name}"),
                _ => "音轨编辑器".to_string(),
            },
            DockWin::Image => match self.win_node_id(w).map(|id| self.node_by_id(id).map(|n| self.node_title(n))) {
                Some(Some(name)) => format!("无线图像解码 · {name}"),
                _ => "无线图像解码".to_string(),
            },
            DockWin::Help => "使用说明 · SG-RT 实时处理".to_string(),
            DockWin::Recorder => match self.win_node_id(w).map(|id| self.node_by_id(id).map(|n| self.node_title(n))) {
                Some(Some(name)) => format!("波形记录器 · {name}"),
                _ => "波形记录器".to_string(),
            },
            DockWin::Spec3D => match self.win_node_id(w).map(|id| self.node_by_id(id).map(|n| self.node_title(n))) {
                Some(Some(name)) => format!("3D 时域频谱图 · {name}"),
                _ => "3D 时域频谱图".to_string(),
            },
            DockWin::Fifth => match self.win_node_id(w).map(|id| self.node_by_id(id).map(|n| self.node_title(n))) {
                Some(Some(name)) => format!("五度图 · {name}"),
                _ => "五度图".to_string(),
            },
            DockWin::IntervalBuffer => match self.win_node_id(w).map(|id| self.node_by_id(id).map(|n| self.node_title(n))) {
                Some(Some(name)) => format!("音程缓存器 · {name}"),
                _ => "音程缓存器".to_string(),
            },
            DockWin::Scope => match self.win_node_id(w).map(|id| self.node_by_id(id).map(|n| self.node_title(n))) {
                Some(Some(name)) => format!("示波器 · {name}"),
                _ => "示波器".to_string(),
            },
        }
    }

    // ---- 拖拽停靠 ----

    pub fn dock_zones(&self) -> DockZones {
        let c = self.canvas_rect;
        let c = if c.width() < 120.0 || c.height() < 80.0 {
            Rect::from_min_size(Pos2::new(0.0, 52.0), Vec2::new(1280.0, 720.0))
        } else {
            c
        };
        let bottom_h = (c.height() * 0.40).clamp(130.0, 460.0);
        let bottom = Rect::from_min_max(Pos2::new(c.left(), c.bottom() - bottom_h), c.max);
        let upper_bottom = c.bottom() - bottom_h;
        let side_w = (c.width() * 0.26).clamp(180.0, 420.0).min(c.width() * 0.45);
        let left = Rect::from_min_max(c.min, Pos2::new(c.left() + side_w, upper_bottom));
        let right = Rect::from_min_max(Pos2::new(c.right() - side_w, c.top()), Pos2::new(c.right(), upper_bottom));
        DockZones { canvas: c, left, right, bottom }
    }

    fn clamp_float_pos(&self, pos: Pos2, size: Vec2) -> Pos2 {
        let c = self.dock_zones().canvas;
        let x = if size.x >= c.width() - 4.0 {
            c.left() + 2.0
        } else {
            pos.x.clamp(c.left() + 2.0, c.right() - size.x - 2.0)
        };
        let y = if size.y >= c.height() - 4.0 {
            c.top() + 2.0
        } else {
            pos.y.clamp(c.top() + 2.0, c.bottom() - size.y - 2.0)
        };
        Pos2::new(x, y)
    }

    pub fn begin_tool_drag(&mut self, w: DockWin, from: DockPlace, size: Vec2, origin: Pos2, pointer: Pos2) {
        self.tool_drag = Some(ToolDrag {
            win: w,
            from,
            size: Vec2::new(size.x.max(220.0), size.y.max(120.0)),
            grab: pointer - origin,
            pointer,
            simulated: false,
        });
    }

    pub fn tool_drag_update(&mut self, ctx: &egui::Context) {
        let Some(mut d) = self.tool_drag.take() else { return };
        if d.simulated {
            self.tool_drag = Some(d);
            return;
        }
        let (pointer, down, released, esc) = ctx.input(|i| {
            (
                i.pointer
                    .interact_pos()
                    .or_else(|| i.pointer.latest_pos())
                    .unwrap_or(d.pointer),
                i.pointer.primary_down(),
                i.pointer.primary_released(),
                i.key_pressed(egui::Key::Escape),
            )
        });
        d.pointer = pointer;
        if esc {
            self.log(LogLevel::Info, format!("已取消拖动窗口：{}", d.win.title()));
            return;
        }
        if released || !down {
            self.finish_tool_drag(d);
        } else {
            ctx.set_cursor_icon(egui::CursorIcon::Grabbing);
            self.tool_drag = Some(d);
        }
    }

    pub fn finish_tool_drag_at(&mut self, pointer: Pos2) {
        if let Some(mut d) = self.tool_drag.take() {
            d.pointer = pointer;
            self.finish_tool_drag(d);
        }
    }

    fn finish_tool_drag(&mut self, d: ToolDrag) {
        let pointer = d.pointer;
        if let Some(place) = self.dock_zones().at(pointer) {
            if place != self.tool_place(d.win) {
                self.set_tool_place(d.win, place);
            }
            return;
        }
        // 松开在停靠区之外：浮空并保持指针抓取位置
        let idx = d.win.idx();
        self.tool_float[idx].pos = self.clamp_float_pos(pointer - d.grab, d.size);
        self.tool_float[idx].size = d.size;
        self.tool_float[idx].force_pos = true;
        if self.tool_place(d.win) != DockPlace::Float {
            self.set_tool_place(d.win, DockPlace::Float);
        }
    }

    /// 拖动中：画布高亮停靠区 + 跟随指针的窗口预览 + 顶部提示。
    pub fn tool_drag_overlay(&mut self, ctx: &egui::Context) {
        let Some(d) = self.tool_drag.clone() else { return };
        ctx.set_cursor_icon(egui::CursorIcon::Grabbing);
        let zones = self.dock_zones();
        let hot = zones.at(d.pointer);
        let screen = ctx.screen_rect();
        let title = self.tool_window_title(d.win);
        egui::Area::new(Id::new("sg_tool_drag_overlay"))
            .order(egui::Order::Foreground)
            .fixed_pos(screen.min)
            .interactable(false)
            .show(ctx, |ui| {
                let (full, _) = ui.allocate_exact_size(screen.size(), Sense::hover());
                let p = ui.painter_at(full);
                let c = zones.canvas;
                p.rect_filled(c, Rounding::ZERO, Color32::from_rgba_unmultiplied(6, 8, 12, 110));

                for (place, r, label) in [
                    (DockPlace::Left, zones.left, "停靠左侧"),
                    (DockPlace::Right, zones.right, "停靠右侧"),
                    (DockPlace::Bottom, zones.bottom, "停靠底部"),
                ] {
                    let r = r.shrink(4.0);
                    if r.width() < 16.0 || r.height() < 16.0 {
                        continue;
                    }
                    let on = hot == Some(place);
                    p.rect_filled(r, Rounding::ZERO, alpha(ACCENT, if on { 72 } else { 20 }));
                    p.rect_stroke(
                        r,
                        Rounding::ZERO,
                        Stroke::new(
                            if on { 2.0_f32 } else { 1.0_f32 },
                            alpha(ACCENT, if on { 255 } else { 120 }),
                        ),
                    );
                    let col = if on { Color32::WHITE } else { alpha(ACCENT, 210) };
                    p.text(
                        r.center(),
                        Align2::CENTER_CENTER,
                        label,
                        FontId::proportional(if on { 16.0 } else { 13.0 }),
                        col,
                    );
                    if on {
                        p.text(
                            r.center() + Vec2::new(0.0, 21.0),
                            Align2::CENTER_CENTER,
                            "松开鼠标停靠",
                            FontId::proportional(11.0),
                            col,
                        );
                    }
                }

                // 顶部操作提示
                let hint = Rect::from_center_size(
                    Pos2::new(c.center().x, c.top() + 24.0),
                    Vec2::new(500.0, 28.0),
                );
                p.rect_filled(hint, Rounding::ZERO, Color32::from_rgba_unmultiplied(15, 19, 26, 235));
                p.rect_stroke(hint, Rounding::ZERO, Stroke::new(1.0_f32, alpha(ACCENT, 120)));
                p.text(
                    hint.center(),
                    Align2::CENTER_CENTER,
                    "拖动窗口：移到高亮区域松开即停靠 · 其他位置松开保持浮空（Esc 取消）",
                    FontId::proportional(12.0),
                    TEXT,
                );

                // 跟随指针的窗口预览
                let pw = d.size.x.min((c.width() * 0.60).max(240.0));
                let ph = d.size.y.min((c.height() * 0.58).max(130.0));
                let psize = Vec2::new(pw.max(220.0), ph.max(110.0));
                let raw = d.pointer - d.grab;
                let ppos = Pos2::new(
                    raw.x
                        .clamp(c.left() + 6.0, (c.right() - psize.x - 6.0).max(c.left() + 6.0)),
                    raw.y
                        .clamp(c.top() + 6.0, (c.bottom() - psize.y - 6.0).max(c.top() + 6.0)),
                );
                let pr = Rect::from_min_size(ppos, psize);
                p.rect_filled(pr, Rounding::ZERO, Color32::from_rgba_unmultiplied(24, 28, 36, 235));
                p.rect_stroke(pr, Rounding::ZERO, Stroke::new(1.5_f32, alpha(ACCENT, 200)));
                let hdr = Rect::from_min_size(pr.min, Vec2::new(psize.x, 30.0));
                p.rect_filled(hdr, Rounding::ZERO, Color32::from_rgb(35, 41, 52));
                p.text(
                    Pos2::new(hdr.left() + 12.0, hdr.center().y),
                    Align2::LEFT_CENTER,
                    title,
                    FontId::proportional(13.0),
                    TEXT,
                );
                let msg = match hot {
                    Some(pl) => format!("松开：停靠到{}", pl.label()),
                    None => "松开：浮空窗口".to_string(),
                };
                p.text(pr.center(), Align2::CENTER_CENTER, msg, FontId::proportional(13.0), alpha(TEXT, 190));
            });
    }

    // ---- 统一窗口标题栏（拖动即浮空 / 停靠，最大化 / 还原，直接关闭） ----

    fn win_header(&mut self, ui: &mut Ui, w: DockWin, place: DockPlace, origin: Pos2, win_size: Vec2, title: &str) {
        let maximized = self.win_maximized(w);
        let width = ui.available_width().max(80.0);
        let (rect, _) = ui.allocate_exact_size(Vec2::new(width, 28.0), Sense::hover());
        let close_rect = Rect::from_min_size(Pos2::new(rect.right() - 24.0, rect.top() + 2.0), Vec2::new(24.0, 24.0));
        let max_rect = Rect::from_min_size(Pos2::new(close_rect.left() - 26.0, rect.top() + 2.0), Vec2::new(26.0, 24.0));
        let drag_rect = Rect::from_min_max(rect.min, Pos2::new(max_rect.left(), rect.bottom()));
        let drag_resp = ui.interact(drag_rect, ui.id().with(("sg_win_header", w.id())), Sense::click_and_drag());
        let max_resp = ui.interact(max_rect, ui.id().with(("sg_win_max", w.id())), Sense::click());
        let close_resp = ui.interact(close_rect, ui.id().with(("sg_win_close", w.id())), Sense::click());

        let p = ui.painter();
        if drag_resp.hovered() || drag_resp.dragged() {
            p.rect_filled(rect, Rounding::ZERO, Color32::from_rgb(28, 33, 42));
        }
        // 六点拖动手柄
        for row in 0..3 {
            for col in 0..2 {
                let dot = Pos2::new(rect.left() + 6.0 + col as f32 * 5.0, rect.top() + 9.0 + row as f32 * 5.0);
                p.circle_filled(dot, 1.2, MUTED);
            }
        }
        let title_clip = Rect::from_min_max(
            Pos2::new(rect.left() + 18.0, rect.top()),
            Pos2::new(max_rect.left() - 4.0, rect.bottom()),
        );
        p.with_clip_rect(title_clip).text(
            Pos2::new(title_clip.left(), rect.center().y),
            Align2::LEFT_CENTER,
            title,
            FontId::proportional(13.0),
            TEXT,
        );
        // 最大化 / 还原矢量图标（避免默认字体缺字方框）
        let max_hover = max_resp.hovered();
        if max_hover {
            p.rect_filled(max_rect.shrink(1.0), Rounding::ZERO, alpha(ACCENT, 40));
        }
        let mc = max_rect.center();
        let mi = if max_hover { TEXT } else { MUTED };
        if maximized {
            // 还原：两个错位的方框
            p.rect_stroke(
                Rect::from_center_size(mc + Vec2::new(-2.0, 2.0), Vec2::new(9.0, 8.0)),
                Rounding::ZERO,
                Stroke::new(1.4_f32, mi),
            );
            p.rect_stroke(
                Rect::from_center_size(mc + Vec2::new(2.0, -2.0), Vec2::new(9.0, 8.0)),
                Rounding::ZERO,
                Stroke::new(1.4_f32, mi),
            );
        } else {
            p.rect_stroke(
                Rect::from_center_size(mc, Vec2::new(11.0, 10.0)),
                Rounding::ZERO,
                Stroke::new(1.4_f32, mi),
            );
            p.line_segment(
                [Pos2::new(mc.x - 5.5, mc.y - 3.0), Pos2::new(mc.x + 5.5, mc.y - 3.0)],
                Stroke::new(1.4_f32, mi),
            );
        }
        // 关闭图标用两条矢量线绘制：egui 默认字体不含「✕」等字形，直接写文字会渲染成缺字方框
        let close_hover = close_resp.hovered();
        if close_hover {
            p.rect_filled(close_rect.shrink(1.0), Rounding::ZERO, alpha(RED, 46));
        }
        let ic = if close_hover { Color32::from_rgb(255, 224, 226) } else { MUTED };
        let cc = close_rect.center();
        let r: f32 = 4.5;
        let sw: f32 = 1.7;
        p.line_segment(
            [Pos2::new(cc.x - r, cc.y - r), Pos2::new(cc.x + r, cc.y + r)],
            Stroke::new(sw, ic),
        );
        p.line_segment(
            [Pos2::new(cc.x + r, cc.y - r), Pos2::new(cc.x - r, cc.y + r)],
            Stroke::new(sw, ic),
        );

        let drag_resp = drag_resp.on_hover_text("按住拖动：拖动即浮空；移到左 / 右 / 底部高亮区松开即可停靠");
        if !maximized && drag_resp.on_hover_cursor(egui::CursorIcon::Grab).drag_started() {
            let pointer = ui
                .ctx()
                .input(|i| i.pointer.interact_pos().or_else(|| i.pointer.press_origin()))
                .unwrap_or(rect.center());
            self.begin_tool_drag(w, place, win_size, origin, pointer);
        }
        if max_resp
            .on_hover_text(if maximized { "还原窗口" } else { "最大化窗口，铺满工作区" })
            .clicked()
        {
            self.set_win_maximized(w, !maximized);
        }
        if close_resp.on_hover_text("直接关闭窗口（同时从窗口栏移除）").clicked() {
            self.close_win(w);
        }
    }

    /// 该窗口在指定停靠位置上是否需要渲染（已打开、有内容且未最大化）。
    fn win_renderable(&self, w: DockWin, place: DockPlace) -> bool {
        self.win_visible(w) && self.tool_place(w) == place && !self.win_maximized(w)
    }

    // ---- 底部停靠内容面板（位于底栏正上方） ----

    pub fn tool_bottom_content(&mut self, ctx: &egui::Context) {
        let dragged = self.tool_drag.as_ref().map(|d| d.win);
        let w = if self.win_renderable(self.active_tool, DockPlace::Bottom) && dragged != Some(self.active_tool) {
            Some(self.active_tool)
        } else {
            DockWin::ALL
                .iter()
                .copied()
                .find(|w| self.win_renderable(*w, DockPlace::Bottom) && dragged != Some(*w))
        };
        let Some(w) = w else { return };
        let max_h = (ctx.screen_rect().height() * 0.55).max(160.0);
        let resp = egui::TopBottomPanel::bottom("sg_tool_bottom")
            .resizable(true)
            .default_height(252.0)
            // egui 的可缩放 TopBottomPanel 会把「内容高度」记为下一帧的面板高度，
            // 内容较少的消息窗会越缩越矮；给一个合理的下限，保证日志与频谱图都有足够可视区域
            .min_height(190.0)
            .max_height(max_h)
            .frame(
                egui::Frame::none()
                    .fill(PANEL)
                    .inner_margin(egui::Margin::symmetric(10.0, 6.0))
                    .stroke(Stroke::new(1.0_f32, BORDER)),
            )
            .show(ctx, |ui| {
                let origin = ui.max_rect().min - Vec2::new(10.0, 6.0);
                // 从底部拖出浮空时给一个适中的窗口尺寸（而不是整条底栏的宽度/高度）
                let size = Vec2::new(
                    (self.canvas_rect.width() * 0.58).clamp(440.0, 860.0),
                    match w {
                        DockWin::Spectrum => 440.0,
                        DockWin::Script | DockWin::Help | DockWin::Image | DockWin::Recorder | DockWin::Spec3D | DockWin::Fifth | DockWin::Scope => {
                            (self.tool_bottom_h + 50.0).clamp(340.0, 620.0)
                        }
                        _ => (self.tool_bottom_h + 50.0).clamp(280.0, 420.0),
                    },
                );
                self.win_content_ui(ui, w, DockPlace::Bottom, origin, size);
            });
        self.tool_bottom_h = resp.response.rect.height();
    }

    // ---- 左右停靠侧栏 ----

    pub fn tool_side_panels(&mut self, ctx: &egui::Context) {
        let dragged = self.tool_drag.as_ref().map(|d| d.win);
        for left in [true, false] {
            let want = if left { DockPlace::Left } else { DockPlace::Right };
            let ids: Vec<DockWin> = DockWin::ALL
                .iter()
                .copied()
                .filter(|w| self.win_renderable(*w, want) && dragged != Some(*w))
                .collect();
            if ids.is_empty() {
                continue;
            }
            let panel = if left {
                egui::SidePanel::left("sg_tool_left")
            } else {
                egui::SidePanel::right("sg_tool_right")
            };
            let resp = panel
                .resizable(true)
                .default_width(340.0)
                .width_range(220.0..=680.0)
                .frame(
                    egui::Frame::none()
                        .fill(PANEL)
                        .inner_margin(egui::Margin::symmetric(10.0, 6.0))
                        .stroke(Stroke::new(1.0_f32, BORDER)),
                )
                .show(ctx, |ui| {
                    let origin = ui.max_rect().min - Vec2::new(10.0, 6.0);
                    // 从侧栏拖出浮空时高度取画布的一半左右，避免浮空窗口比屏幕还高
                    let size = Vec2::new(
                        self.tool_side_w.max(260.0),
                        (self.canvas_rect.height() * 0.56).clamp(320.0, 560.0),
                    );
                    for (i, w) in ids.iter().enumerate() {
                        if i > 0 {
                            ui.add_space(8.0);
                            ui.separator();
                            ui.add_space(6.0);
                        }
                        self.win_content_ui(ui, *w, want, origin, size);
                    }
                });
            self.tool_side_w = resp.response.rect.width();
        }
    }

    // ---- 浮空窗口（自定义无边框标题栏，可拖回停靠区 / 最大化 / 直接关闭） ----

    pub fn tool_float_windows(&mut self, ctx: &egui::Context) {
        let dragged = self.tool_drag.as_ref().map(|d| d.win);
        for w in DockWin::ALL {
            if !self.win_renderable(w, DockPlace::Float) || dragged == Some(w) {
                continue;
            }
            let idx = w.idx();
            let f = self.tool_float[idx];
            let title = self.tool_window_title(w);
            let mut win = egui::Window::new(title)
                .id(Id::new(("sg_dock_float", w.id())))
                .title_bar(false)
                .collapsible(false)
                .resizable(true)
                .frame(
                    egui::Frame::none()
                        .fill(PANEL)
                        .stroke(Stroke::new(1.0_f32, BORDER))
                        .rounding(Rounding::same(8.0))
                        .inner_margin(egui::Margin::symmetric(10.0, 6.0)),
                )
                .default_size(f.size);
            win = if f.force_pos { win.current_pos(f.pos) } else { win.default_pos(f.pos) };
            let resp = win.show(ctx, |ui| {
                self.win_content_ui(ui, w, DockPlace::Float, f.pos, f.size);
            });
            if let Some(inner) = resp {
                let r = inner.response.rect;
                let tf = &mut self.tool_float[idx];
                tf.pos = r.min;
                tf.size = r.size();
                tf.force_pos = false;
            }
        }
    }

    /// 最大化窗口：铺满可用工作区（顶栏与底栏之间），标题栏仍可还原 / 直接关闭。
    pub fn win_maximized_overlay(&mut self, ctx: &egui::Context) {
        let dragged = self.tool_drag.as_ref().map(|d| d.win);
        let scr = ctx.available_rect();
        for w in DockWin::ALL {
            if !self.win_visible(w) || !self.win_maximized(w) || dragged == Some(w) {
                continue;
            }
            let title = self.tool_window_title(w);
            egui::Window::new(title)
                .id(Id::new(("sg_dock_max", w.id())))
                .title_bar(false)
                .collapsible(false)
                .resizable(false)
                .fixed_pos(scr.min)
                .fixed_size(scr.size())
                .frame(
                    egui::Frame::none()
                        .fill(PANEL)
                        .stroke(Stroke::new(1.0_f32, BORDER))
                        .inner_margin(egui::Margin::symmetric(10.0, 6.0)),
                )
                .show(ctx, |ui| {
                    self.win_content_ui(ui, w, DockPlace::Float, scr.min, scr.size());
                });
        }
    }

    // ---- 窗口内容 ----

    fn win_content_ui(&mut self, ui: &mut Ui, w: DockWin, place: DockPlace, origin: Pos2, win_size: Vec2) {
        let title = self.tool_window_title(w);
        self.win_header(ui, w, place, origin, win_size, &title);
        ui.add_space(2.0);
        ui.separator();
        ui.add_space(3.0);
        self.win_content_inner(ui, w);
    }

    fn win_content_inner(&mut self, ui: &mut Ui, w: DockWin) {
        match w {
            DockWin::Messages => self.messages_content(ui),
            DockWin::Spectrum => self.spectrum_content(ui),
            DockWin::Script => {
                if let Some(id) = self.script_edit_node.clone() {
                    self.script_content(ui, &id);
                }
            }
            DockWin::Melody => {
                if let Some(id) = self.melody_edit_node.clone() {
                    self.melody_content(ui, &id);
                }
            }
            DockWin::Track => {
                if let Some(id) = self.track_edit_node.clone() {
                    self.track_content(ui, &id);
                }
            }
            DockWin::Image => {
                if let Some(id) = self.image_dec_node.clone() {
                    self.image_content(ui, &id);
                }
            }
            DockWin::Help => self.help_content(ui),
            DockWin::Recorder => {
                if let Some(id) = self.recorder_node.clone() {
                    self.recorder_content(ui, &id);
                }
            }
            DockWin::Spec3D => {
                if let Some(id) = self.spec3d_node.clone() {
                    self.spec3d_content(ui, &id);
                }
            }
            DockWin::Fifth => {
                if let Some(id) = self.fifth_node.clone() {
                    self.fifth_content(ui, &id);
                }
            }
            DockWin::IntervalBuffer => {
                if let Some(id) = self.interval_buffer_node.clone() {
                    self.interval_buffer_content(ui, &id);
                }
            }
            DockWin::Scope => {
                if let Some(id) = self.scope_node.clone() {
                    self.scope_content(ui, &id);
                }
            }
        }
    }

    fn messages_content(&mut self, ui: &mut egui::Ui) {
        let total = self.msg_log.len();
        let mut filter = self.msg_filter;
        let mut clear = false;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 5.0;
            for (i, label) in [(0usize, "全部"), (1, "信息"), (2, "警告"), (3, "错误")] {
                let col = match i {
                    1 => ACCENT,
                    2 => AMBER,
                    3 => RED,
                    _ => TEXT,
                };
                if widgets::chip_button(ui, label, filter == i, col).clicked() {
                    filter = i;
                }
            }
            ui.label(RichText::new(format!("共 {total} 条")).size(11.0).color(MUTED));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if widgets::chip_button(ui, "清空", false, ACCENT)
                    .on_hover_text("清空消息记录")
                    .clicked()
                {
                    clear = true;
                }
            });
        });
        self.msg_filter = filter;
        if clear {
            self.msg_log.clear();
        }
        ui.add_space(4.0);

        // 面板可缩放：面板高度取自内容矩形，而内容高度又由可用高度推出。
        // 这里的 +2 抵消下方 Frame 12px 内边距与 set_min_size 留白之差，使高度稳定在默认值/用户拖拽值，
        // 否则每帧会收缩 2px（或内容多出行时持续膨胀）。
        let avail_h = (ui.available_height() + 2.0).max(80.0);
        egui::Frame::none()
            .fill(Color32::from_rgb(13, 15, 20))
            .stroke(Stroke::new(1.0_f32, BORDER))
            .rounding(Rounding::same(5.0))
            .inner_margin(egui::Margin::symmetric(8.0, 6.0))
            .show(ui, |ui| {
                ui.set_min_size(egui::vec2(ui.available_width(), avail_h - 14.0));
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .max_height(avail_h - 16.0)
                    .stick_to_bottom(true)
                    .show(ui, |ui| {
                        if self.msg_log.is_empty() {
                            ui.label(
                                RichText::new("暂无消息。软件操作、引擎启停与报错信息会显示在这里。")
                                    .size(11.5)
                                    .color(MUTED),
                            );
                        }
                        for e in &self.msg_log {
                            let show = match filter {
                                0 => true,
                                1 => matches!(e.level, LogLevel::Info),
                                2 => matches!(e.level, LogLevel::Warn),
                                _ => matches!(e.level, LogLevel::Error),
                            };
                            if !show {
                                continue;
                            }
                            ui.horizontal_wrapped(|ui| {
                                ui.spacing_mut().item_spacing.x = 6.0;
                                ui.label(RichText::new(&e.time).size(10.5).color(MUTED).monospace());
                                ui.label(RichText::new(e.level.tag()).size(10.5).strong().color(e.level.color()));
                                let tcol = match e.level {
                                    LogLevel::Error => Color32::from_rgb(255, 184, 188),
                                    LogLevel::Warn => Color32::from_rgb(244, 208, 150),
                                    LogLevel::Info => TEXT,
                                };
                                ui.label(RichText::new(&e.text).size(11.5).color(tcol));
                            });
                        }
                    });
            });
    }

    fn spectrum_content(&mut self, ui: &mut egui::Ui) {
        let Some(id) = self.spectrum_zoom_node.clone() else {
            self.spectrum_placeholder(ui, "尚未选择频谱输出节点", "双击画布中的「频域输出（分析仪）」节点，即可在这里放大显示更精细的频谱。");
            return;
        };
        let Some(node) = self.node_by_id(&id).cloned() else {
            self.spectrum_zoom_node = None;
            self.spectrum_placeholder(ui, "频谱输出节点已被删除", "双击画布中的「频域输出（分析仪）」节点重新选择。");
            return;
        };
        if node.ty != "analyzer" {
            self.spectrum_placeholder(ui, "所选节点不是频谱输出节点", "双击画布中的「频域输出（分析仪）」节点重新选择。");
            return;
        }
        let title = self.node_title(&node);
        // 与节点「显示模式」同步：节点参数 mode 改变后，这里立即按同一种模式显示
        let mode = node
            .params
            .get("mode")
            .and_then(|v| v.as_str())
            .unwrap_or("spectrum")
            .to_string();
        let mode_label = analyzer_mode_label(&mode);
        let is_spectrum = mode == "spectrum";
        let is_lissajous = mode == "lissajous";
        let fs = if self.tel.sample_rate > 1.0 {
            self.tel.sample_rate as f32
        } else {
            self.project.sample_rate() as f32
        };
        let data = self.tel.analyzers.get(&id).cloned();
        if let Some(d) = &data {
            self.spectrum_zoom.update_hold(d);
        }
        let peak = if is_spectrum {
            data.as_ref().and_then(|d| widgets::spectrum_peak(d, fs))
        } else {
            None
        };

        let mut reset = false;
        let mut tog_log = false;
        let mut tog_hold = false;
        let mut tog_liss = false;
        let zoomv = self.spectrum_zoom.zoom;
        let log_freq = self.spectrum_zoom.log_freq;
        let show_hold = self.spectrum_zoom.show_hold;
        let narrow = ui.available_width() < 540.0;
        let mode_chip = if is_spectrum || is_lissajous {
            None
        } else {
            Some(format!("显示模式：{}（与节点同步）", mode_label))
        };
        if narrow {
            // 侧栏较窄时分两行：标题 + 模式/主峰 / 操作按钮，避免文字与按钮重叠
            ui.horizontal(|ui| {
                ui.label(RichText::new(&title).size(12.5).strong().color(TEXT));
                if let Some((f, db)) = peak {
                    ui.label(
                        RichText::new(format!("主峰 {} · {:.1} dB", widgets::fmt_freq(f), db))
                            .size(11.0)
                            .color(ACCENT),
                    );
                }
                if let Some(m) = &mode_chip {
                    ui.label(RichText::new(m).size(11.0).color(ACCENT));
                }
            });
            if is_spectrum || is_lissajous {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        spectrum_toolbar(
                            ui, zoomv, log_freq, show_hold, is_lissajous,
                            &mut reset, &mut tog_log, &mut tog_hold, &mut tog_liss,
                        );
                    });
                });
            }
        } else {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                ui.label(RichText::new(&title).size(12.5).strong().color(TEXT));
                ui.label(RichText::new(format!("采样率 {:.1} kHz", fs / 1000.0)).size(11.0).color(TEXT_DIM));
                if let Some((f, db)) = peak {
                    ui.label(
                        RichText::new(format!("主峰 {} · {:.1} dB", widgets::fmt_freq(f), db))
                            .size(11.0)
                            .color(ACCENT),
                    );
                }
                if let Some(m) = &mode_chip {
                    ui.label(RichText::new(m).size(11.0).color(ACCENT));
                }
                if is_spectrum || is_lissajous {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        spectrum_toolbar(
                            ui, zoomv, log_freq, show_hold, is_lissajous,
                            &mut reset, &mut tog_log, &mut tog_hold, &mut tog_liss,
                        );
                    });
                }
            });
        }
        if reset {
            self.spectrum_zoom.zoom = 1.0;
            self.spectrum_zoom.center = 0.5;
        }
        if tog_hold {
            self.spectrum_zoom.show_hold = !self.spectrum_zoom.show_hold;
        }
        if tog_log {
            self.spectrum_zoom.log_freq = !self.spectrum_zoom.log_freq;
        }
        if tog_liss {
            let next = if is_lissajous { "spectrum" } else { "lissajous" };
            if let Some(n) = self.project.nodes.iter_mut().find(|n| n.id == id) {
                n.params.insert("mode".into(), serde_json::json!(next));
                self.touch_params();
            }
        }
        ui.add_space(4.0);

        // 为下方操作提示留出 20px，避免提示文字被面板底部裁掉
        let avail_h = (ui.available_height() - 20.0).max(120.0);
        match data {
            Some(d) => {
                if mode == "spectrum" {
                    widgets::draw_spectrum_zoom(ui, &d, fs, &mut self.spectrum_zoom, avail_h);
                } else {
                    // 与节点「显示模式」同步：非频谱模式时用同样的模式绘制（放大显示），
                    // 显示范围与节点卡片共享（滚轮调节 / 拖动平移 / 双击复位）
                    let z = (avail_h / 210.0).clamp(1.0, 1.6);
                    let view = self.chart_views.entry(id.clone()).or_default();
                    widgets::draw_analyzer(ui, &mode, &d, avail_h, z, view);
                }
            }
            None => {
                egui::Frame::none()
                    .fill(Color32::from_rgb(13, 15, 20))
                    .stroke(Stroke::new(1.0_f32, BORDER))
                    .rounding(Rounding::same(5.0))
                    .show(ui, |ui| {
                        ui.set_min_size(egui::vec2(ui.available_width(), avail_h - 4.0));
                        ui.centered_and_justified(|ui| {
                            ui.label(
                                RichText::new(if self.is_playing() {
                                    "等待实时频谱数据…"
                                } else if self.is_paused() {
                                    "引擎已暂停：按空格或「▶ 开始」继续播放"
                                } else {
                                    "引擎未运行：点击「▶ 开始」后实时刷新"
                                })
                                .size(12.0)
                                .color(MUTED),
                            );
                        });
                    });
            }
        }
        ui.add_space(2.0);
        let hint = if is_spectrum {
            "滚轮缩放频率轴 · 按住左键拖动平移 · 双击复位".to_string()
        } else {
            format!(
                "显示模式与节点同步：{} · 滚轮调节显示范围 / 拖动平移 / 双击复位",
                mode_label
            )
        };
        ui.label(RichText::new(hint).size(10.5).color(MUTED));
    }

    fn spectrum_placeholder(&self, ui: &mut egui::Ui, title: &str, hint: &str) {
        egui::Frame::none()
            .fill(Color32::from_rgb(13, 15, 20))
            .stroke(Stroke::new(1.0_f32, BORDER))
            .rounding(Rounding::same(5.0))
            .inner_margin(egui::Margin::symmetric(14.0, 12.0))
            .show(ui, |ui| {
                ui.set_min_size(egui::vec2(ui.available_width(), ui.available_height().max(120.0)));
                ui.vertical_centered(|ui| {
                    ui.add_space(18.0);
                    ui.label(RichText::new(title).size(13.0).color(TEXT_DIM));
                    ui.add_space(4.0);
                    ui.label(RichText::new(hint).size(11.5).color(MUTED));
                });
            });
    }
}

impl App {
    /// 顶栏「窗口」菜单：打开 / 关闭全部窗口、指定停靠位置、最大化与重置布局。
    /// 关闭的窗口直接从窗口栏消失，可在此重新打开。
    pub fn window_menu_ui(&mut self, ui: &mut egui::Ui) {
        ui.set_min_width(276.0);
        for w in DockWin::ALL {
            let place = self.tool_place(w);
            let label = if place == DockPlace::Hidden {
                format!("打开 {}", w.title())
            } else {
                let max_tag = if self.win_maximized(w) { " · 最大化" } else { "" };
                format!("关闭 {}（{}）{max_tag}", w.title(), place.label())
            };
            if ui
                .add(egui::Button::new(RichText::new(label).size(12.5).color(TEXT)).frame(false))
                .clicked()
            {
                if place == DockPlace::Hidden {
                    self.open_win(w);
                } else {
                    self.close_win(w);
                }
                ui.close_menu();
            }
            if place != DockPlace::Hidden {
                ui.menu_button(RichText::new(format!("  {} · 停靠 / 最大化", w.title())).size(11.0).color(MUTED), |ui| {
                    for (pl, txt) in [
                        (DockPlace::Left, "停靠左侧"),
                        (DockPlace::Right, "停靠右侧"),
                        (DockPlace::Bottom, "停靠底部"),
                        (DockPlace::Float, "浮空窗口"),
                    ] {
                        let selected = place == pl && !self.win_maximized(w);
                        if ui.selectable_label(selected, txt).clicked() {
                            self.set_win_maximized(w, false);
                            self.set_tool_place(w, pl);
                            ui.close_menu();
                        }
                    }
                    ui.separator();
                    if ui
                        .selectable_label(self.win_maximized(w), if self.win_maximized(w) { "还原窗口" } else { "最大化窗口" })
                        .clicked()
                    {
                        self.set_win_maximized(w, !self.win_maximized(w));
                        ui.close_menu();
                    }
                });
            }
        }
        ui.separator();
        if let Some(id) = self.spectrum_zoom_node.clone() {
            let name = self
                .node_by_id(&id)
                .map(|n| self.node_title(n))
                .unwrap_or_else(|| "（已删除）".into());
            ui.label(RichText::new(format!("频谱观测节点：{name}")).size(11.0).color(TEXT_DIM));
        } else {
            ui.label(RichText::new("频谱观测节点：未选择").size(11.0).color(MUTED));
        }
        ui.label(RichText::new("双击画布中的频谱输出节点即可放大显示").size(10.5).color(MUTED));
        ui.label(
            RichText::new("拖动窗口标题栏即浮空，拖到左侧 / 右侧 / 底部高亮区松开即停靠")
                .size(10.5)
                .color(MUTED),
        );
        ui.separator();
        if ui
            .add(egui::Button::new(RichText::new("重置窗口布局").size(12.5)).frame(false))
            .clicked()
        {
            self.reset_tool_layout();
            ui.close_menu();
        }
    }

    pub fn reset_tool_layout(&mut self) {
        for w in DockWin::ALL {
            *self.tool_place_mut(w) = DockPlace::Hidden;
            self.tool_maximized[w.idx()] = false;
        }
        self.clear_win_node(DockWin::Script);
        self.clear_win_node(DockWin::Melody);
        self.clear_win_node(DockWin::Track);
        self.clear_win_node(DockWin::Image);
        self.clear_win_node(DockWin::Recorder);
        self.clear_win_node(DockWin::Spec3D);
        self.clear_win_node(DockWin::Fifth);
        self.clear_win_node(DockWin::IntervalBuffer);
        self.clear_win_node(DockWin::Scope);
        self.active_tool = DockWin::Messages;
        self.tool_drag = None;
        let mut floats = Vec::new();
        for w in DockWin::ALL {
            floats.push(ToolFloat::default_for(w));
        }
        self.tool_float = floats.try_into().unwrap_or_else(|_| [ToolFloat::default_for(DockWin::Messages); 12]);
        self.tool_bottom_h = 252.0;
        self.tool_side_w = 340.0;
        self.log(LogLevel::Info, "已重置窗口布局");
    }
}

/// 分析仪节点的显示模式中文名（与节点卡片「显示模式」下拉选项一致）。
fn analyzer_mode_label(mode: &str) -> &'static str {
    match mode {
        "spectrum" => "频谱（频域）",
        "waveform" => "示波（时域）",
        "time" => "时域图",
        "mel" => "梅尔频谱",
        "waterfall" => "瀑布图",
        "constellation" => "星座图",
        "lissajous" => "李萨如图形",
        "eye" => "眼图",
        "levels" => "电平表",
        _ => "频谱（频域）",
    }
}

/// 频谱放大窗右上角操作：李萨如切换 / 复位 / 峰值保持 / 对数频率 / 缩放倍率（按 right_to_left 布局追加）。
fn spectrum_toolbar(
    ui: &mut Ui,
    zoom: f32,
    log_freq: bool,
    show_hold: bool,
    lissajous: bool,
    reset: &mut bool,
    tog_log: &mut bool,
    tog_hold: &mut bool,
    tog_liss: &mut bool,
) {
    if widgets::chip_button(ui, "李萨如", lissajous, ACCENT)
        .on_hover_text("切换频谱与李萨如图形（X/Y 相位轨迹）")
        .clicked()
    {
        *tog_liss = true;
    }
    if widgets::chip_button(ui, "复位", zoom <= 1.001, ACCENT)
        .on_hover_text("恢复全频带显示（也可在图上双击）")
        .clicked()
    {
        *reset = true;
    }
    if widgets::chip_button(ui, "峰值保持", show_hold, AMBER)
        .on_hover_text("叠加显示各频点历史峰值包络")
        .clicked()
    {
        *tog_hold = true;
    }
    if widgets::chip_button(ui, "对数频率", log_freq, ACCENT)
        .on_hover_text("切换线性 / 对数频率横轴")
        .clicked()
    {
        *tog_log = true;
    }
    ui.label(RichText::new(format!("{:.1}×", zoom)).size(11.0).color(TEXT_DIM));
}
