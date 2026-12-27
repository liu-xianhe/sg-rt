//! 电脑性能采集（底栏显示）：系统 CPU、系统内存、本进程 CPU / 内存，以及界面帧耗时 / 帧率。
//! Windows 走 kernel32 / psapi 的轻量查询（每 0.5 s 采样一次，几乎无额外开销）；其他平台降级为零值。

use std::time::Instant;

#[derive(Clone, Copy, Default)]
pub struct PerfInfo {
    /// 系统 CPU 占用（0..100%）
    pub sys_cpu_pct: f32,
    /// 系统内存占用（0..100%）
    pub mem_used_pct: f32,
    /// 系统已用内存（MB）
    pub mem_used_mb: f64,
    /// 系统总内存（MB）
    pub mem_total_mb: f64,
    /// 本进程 CPU 占用（单核百分比，多线程可超过 100%）
    pub proc_cpu_pct: f32,
    /// 本进程物理内存（工作集，MB）
    pub proc_mem_mb: f64,
    /// 界面帧率（仅运行中刷新时有意义）
    pub fps: f32,
    /// 界面帧耗时（毫秒）
    pub frame_ms: f32,
}

pub struct PerfMonitor {
    pub info: PerfInfo,
    last_sample: Instant,
    prev: Option<Raw>,
    fps_accum: f32,
    fps_frames: u32,
}

#[derive(Clone, Copy)]
struct Raw {
    idle: u64,
    kernel: u64,
    user: u64,
    proc_kernel: u64,
    proc_user: u64,
}

impl PerfMonitor {
    pub fn new() -> Self {
        Self {
            info: PerfInfo::default(),
            last_sample: Instant::now(),
            prev: sample_raw(),
            fps_accum: 0.0,
            fps_frames: 0,
        }
    }

    /// 每帧调用：`dt` 为距上一帧的真实秒数（未截断）。
    pub fn tick(&mut self, dt: f32) {
        if dt > 0.0 && dt < 0.35 {
            self.fps_accum += dt;
            self.fps_frames += 1;
        }
        if self.fps_accum >= 0.5 {
            let fps = self.fps_frames as f32 / self.fps_accum;
            self.info.fps = fps;
            self.info.frame_ms = 1000.0 / fps.max(0.01);
            self.fps_accum = 0.0;
            self.fps_frames = 0;
        }

        let now = Instant::now();
        let elapsed = now.duration_since(self.last_sample).as_secs_f64();
        if elapsed < 0.5 {
            return;
        }
        self.last_sample = now;
        if let Some(raw) = sample_raw() {
            if let Some(prev) = self.prev {
                let d_idle = raw.idle.saturating_sub(prev.idle) as f64;
                let d_k = raw.kernel.saturating_sub(prev.kernel) as f64;
                let d_u = raw.user.saturating_sub(prev.user) as f64;
                let total = d_k + d_u;
                if total > 0.0 {
                    self.info.sys_cpu_pct = ((1.0 - d_idle / total) * 100.0).clamp(0.0, 100.0) as f32;
                }
                let dp = raw.proc_kernel.saturating_sub(prev.proc_kernel)
                    + raw.proc_user.saturating_sub(prev.proc_user);
                let wall_ticks = elapsed * 1e7;
                if wall_ticks > 0.0 {
                    self.info.proc_cpu_pct = (dp as f64 / wall_ticks * 100.0).clamp(0.0, 6400.0) as f32;
                }
            }
            self.prev = Some(raw);
        }
        let (used_pct, used_mb, total_mb, proc_mb) = sample_memory();
        self.info.mem_used_pct = used_pct;
        self.info.mem_used_mb = used_mb;
        self.info.mem_total_mb = total_mb;
        self.info.proc_mem_mb = proc_mb;
    }
}

// ---------------------------------------------------------------------------
// Windows 实现
// ---------------------------------------------------------------------------

#[cfg(windows)]
mod win {
    use std::ffi::c_void;

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    pub struct FileTime {
        pub low: u32,
        pub high: u32,
    }

    impl FileTime {
        pub fn ticks(self) -> u64 {
            ((self.high as u64) << 32) | self.low as u64
        }
    }

    #[repr(C)]
    #[allow(non_snake_case)]
    pub struct MemoryStatusEx {
        pub dwLength: u32,
        pub dwMemoryLoad: u32,
        pub ullTotalPhys: u64,
        pub ullAvailPhys: u64,
        pub ullTotalPageFile: u64,
        pub ullAvailPageFile: u64,
        pub ullTotalVirtual: u64,
        pub ullAvailVirtual: u64,
        pub ullAvailExtendedVirtual: u64,
    }

    #[repr(C)]
    #[allow(non_snake_case)]
    pub struct ProcessMemoryCounters {
        pub cb: u32,
        pub PageFaultCount: u32,
        pub PeakWorkingSetSize: usize,
        pub WorkingSetSize: usize,
        pub QuotaPeakPagedPoolUsage: usize,
        pub QuotaPagedPoolUsage: usize,
        pub QuotaPeakNonPagedPoolUsage: usize,
        pub QuotaNonPagedPoolUsage: usize,
        pub PagefileUsage: usize,
        pub PeakPagefileUsage: usize,
    }

    extern "system" {
        pub fn GetCurrentProcess() -> *mut c_void;
        pub fn GetProcessTimes(
            h: *mut c_void,
            creation: *mut FileTime,
            exit: *mut FileTime,
            kernel: *mut FileTime,
            user: *mut FileTime,
        ) -> i32;
        pub fn GetSystemTimes(idle: *mut FileTime, kernel: *mut FileTime, user: *mut FileTime) -> i32;
        pub fn GlobalMemoryStatusEx(buf: *mut MemoryStatusEx) -> i32;
    }

    #[link(name = "psapi")]
    extern "system" {
        pub fn GetProcessMemoryInfo(
            h: *mut c_void,
            counters: *mut ProcessMemoryCounters,
            cb: u32,
        ) -> i32;
    }
}

#[cfg(windows)]
fn sample_raw() -> Option<Raw> {
    use win::*;
    unsafe {
        let (mut idle, mut kernel, mut user) = (FileTime::default(), FileTime::default(), FileTime::default());
        if GetSystemTimes(&mut idle, &mut kernel, &mut user) == 0 {
            return None;
        }
        let proc = GetCurrentProcess();
        let (mut creation, mut exit, mut pk, mut pu) =
            (FileTime::default(), FileTime::default(), FileTime::default(), FileTime::default());
        if GetProcessTimes(proc, &mut creation, &mut exit, &mut pk, &mut pu) == 0 {
            return None;
        }
        Some(Raw {
            idle: idle.ticks(),
            kernel: kernel.ticks(),
            user: user.ticks(),
            proc_kernel: pk.ticks(),
            proc_user: pu.ticks(),
        })
    }
}

/// 返回 (系统内存占用 %, 已用 MB, 总 MB, 本进程工作集 MB)
#[cfg(windows)]
fn sample_memory() -> (f32, f64, f64, f64) {
    use win::*;
    unsafe {
        let mut ms: MemoryStatusEx = std::mem::zeroed();
        ms.dwLength = std::mem::size_of::<MemoryStatusEx>() as u32;
        let ok_mem = GlobalMemoryStatusEx(&mut ms) != 0;
        let mut pmc: ProcessMemoryCounters = std::mem::zeroed();
        pmc.cb = std::mem::size_of::<ProcessMemoryCounters>() as u32;
        let ok_proc = GetProcessMemoryInfo(GetCurrentProcess(), &mut pmc, pmc.cb) != 0;
        let mb = 1024.0 * 1024.0;
        if ok_mem {
            let total = ms.ullTotalPhys as f64 / mb;
            let used = ms.ullTotalPhys.saturating_sub(ms.ullAvailPhys) as f64 / mb;
            let pct = if ms.ullTotalPhys > 0 {
                (ms.ullTotalPhys.saturating_sub(ms.ullAvailPhys) as f64 / ms.ullTotalPhys as f64 * 100.0) as f32
            } else {
                0.0
            };
            let proc_mb = if ok_proc { pmc.WorkingSetSize as f64 / mb } else { 0.0 };
            (pct, used, total, proc_mb)
        } else {
            (0.0, 0.0, 0.0, 0.0)
        }
    }
}

#[cfg(not(windows))]
fn sample_raw() -> Option<Raw> {
    None
}

#[cfg(not(windows))]
fn sample_memory() -> (f32, f64, f64, f64) {
    (0.0, 0.0, 0.0, 0.0)
}
