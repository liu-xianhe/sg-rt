//! SG-RT：以 egui 原生界面驱动的实时节点式数字波处理工作台。
//!
//! 与旧版（Tauri + 离线预览渲染）不同：没有 WebView、没有「预览渲染」；
//! 图一旦运行，就由声卡时钟（或空设备时钟）持续驱动，从输入一直处理到输出。

pub mod audio;
pub mod bus;
pub mod engine;
pub mod nodes;
pub mod scripting;
pub mod ui;

/// 生成新的连接 id 用的短随机串（不引入额外依赖）。
pub fn short_id(prefix: &str) -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQ: AtomicU64 = AtomicU64::new(1);
    let n = SEQ.fetch_add(1, Ordering::Relaxed);
    let t = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    format!("{prefix}{:x}{:x}", (t & 0xfffff) as u32, n)
}
