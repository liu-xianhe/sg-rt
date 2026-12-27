//! egui 原生界面：应用入口与模块组织。

pub mod app;
pub mod autoshot;
pub mod canvas_ui;
pub mod catalog_ui;
pub mod fifth_ui;
pub mod image_ui;
pub mod inspector_ui;
pub mod interval_buffer_ui;
pub mod melody_ui;
pub mod oscilloscope_ui;
pub mod perf;
pub mod presets;
pub mod recorder_ui;
pub mod spec3d_ui;
pub mod taxonomy;
pub mod theme;
pub mod tools;
pub mod track_ui;
pub mod widgets;

use app::App;
use std::path::PathBuf;

pub fn run() {
    let args: Vec<String> = std::env::args().collect();
    let autostart = args.iter().any(|a| a == "--autostart");
    let project_arg = args
        .iter()
        .position(|a| a == "--project")
        .and_then(|i| args.get(i + 1))
        .cloned();
    let shots_dir: Option<PathBuf> = args
        .iter()
        .position(|a| a == "--shots")
        .and_then(|i| args.get(i + 1))
        .map(PathBuf::from);
    let windowed = args.iter().any(|a| a == "--windowed");
    let fullscreen = args.iter().any(|a| a == "--fullscreen");
    let start_maximized = !windowed && !fullscreen;

    // 默认最大化打开（工作区铺满）；`--windowed` 固定 1500×940 便于脚本探针，`--fullscreen` 无边全屏。
    // 注意：Windows 上不要用 ViewportBuilder::with_maximized(true) —— winit 创建隐藏窗口时会先
    // ShowWindow(SW_MAXIMIZE) 再隐藏，启动瞬间会闪烁一次；也绝不能同时设置 inner_size（winit 的
    // request_inner_size 会清除 MAXIMIZED）。最大化改由 App::new 在窗口隐藏期间直接完成
    // （maximize_hidden_window），eframe 首帧即按最大化尺寸布局并只显示一次。
    let mut viewport = egui::ViewportBuilder::default()
        .with_min_inner_size([1120.0, 680.0])
        .with_title("SG-RT · 实时数字波处理工作台");
    if fullscreen {
        viewport = viewport.with_fullscreen(true);
    } else if windowed {
        viewport = viewport.with_inner_size([1500.0, 940.0]);
    } else {
        #[cfg(not(target_os = "windows"))]
        {
            viewport = viewport.with_maximized(true);
        }
    }
    let options = eframe::NativeOptions {
        viewport,
        // 每次都按默认（最大化）打开，不恢复上次保存的窗口尺寸
        persist_window: false,
        ..Default::default()
    };
    let res = eframe::run_native(
        "SG-RT",
        options,
        Box::new(move |cc| {
            Ok(Box::new(App::new(
                cc,
                autostart,
                project_arg.clone(),
                shots_dir.clone(),
                start_maximized,
            )) as Box<dyn eframe::App>)
        }),
    );
    if let Err(e) = res {
        eprintln!("SG-RT 启动失败：{e}");
    }
}
