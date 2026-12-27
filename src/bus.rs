//! 实时音频输入总线：声卡采集回调（生产者）→ 引擎线程里的输入节点（消费者）。
//!
//! 两条独立通道：
//! - `INPUT_RING`：麦克风 / 线路输入，供 `audio_input` 读取；
//! - `LOOPBACK_RING`：系统内部声音（WASAPI 环回），供 `system_audio_input` 读取。
//!
//! 只有引擎线程读取这里的数据；声卡回调只往无锁环形缓冲里写，从不会碰到这把锁。

use std::sync::Mutex;

pub struct InputRing {
    pub consumer: rtrb::Consumer<f32>,
    pub rate: f64,
    pub channels: usize,
}

static INPUT_RING: Mutex<Option<InputRing>> = Mutex::new(None);

/// 安装输入环（由界面线程在打开采集流后调用）。
pub fn install_input(consumer: rtrb::Consumer<f32>, rate: f64, channels: usize) {
    if let Ok(mut g) = INPUT_RING.lock() {
        *g = Some(InputRing {
            consumer,
            rate,
            channels: channels.max(1),
        });
    }
}

pub fn clear_input() {
    if let Ok(mut g) = INPUT_RING.lock() {
        *g = None;
    }
}

/// `audio_input` 节点使用：从设备采集环里取出已到达的采样（设备原采样率、交织）。
/// 返回 `(采样, 设备采样率, 设备通道数)`。
pub fn pop_input(max_samples: usize) -> (Vec<f32>, f64, usize) {
    let mut out = Vec::new();
    let mut rate = 48000.0;
    let mut ch = 1usize;
    if let Ok(mut g) = INPUT_RING.lock() {
        if let Some(ring) = g.as_mut() {
            rate = ring.rate;
            ch = ring.channels;
            let avail = ring.consumer.slots().min(max_samples);
            if avail > 0 {
                out.reserve(avail);
                for _ in 0..avail {
                    match ring.consumer.pop() {
                        Ok(x) => out.push(x),
                        Err(_) => break,
                    }
                }
            }
        }
    }
    (out, rate, ch)
}

/// 当前输入环信息（用于界面显示与诊断）。
pub fn input_status() -> Option<(f64, usize)> {
    INPUT_RING.lock().ok().and_then(|g| g.as_ref().map(|r| (r.rate, r.channels)))
}

static LOOPBACK_RING: Mutex<Option<InputRing>> = Mutex::new(None);

/// 安装环回输入环（系统内部声音采集流打开后调用）。
pub fn install_loopback(consumer: rtrb::Consumer<f32>, rate: f64, channels: usize) {
    if let Ok(mut g) = LOOPBACK_RING.lock() {
        *g = Some(InputRing {
            consumer,
            rate,
            channels: channels.max(1),
        });
    }
}

pub fn clear_loopback() {
    if let Ok(mut g) = LOOPBACK_RING.lock() {
        *g = None;
    }
}

/// `system_audio_input` 节点使用：从系统内部声音环回环取出已到达的采样。
/// 返回 `(采样, 设备采样率, 设备通道数)`。
pub fn pop_loopback(max_samples: usize) -> (Vec<f32>, f64, usize) {
    let mut out = Vec::new();
    let mut rate = 48000.0;
    let mut ch = 1usize;
    if let Ok(mut g) = LOOPBACK_RING.lock() {
        if let Some(ring) = g.as_mut() {
            rate = ring.rate;
            ch = ring.channels;
            let avail = ring.consumer.slots().min(max_samples);
            if avail > 0 {
                out.reserve(avail);
                for _ in 0..avail {
                    match ring.consumer.pop() {
                        Ok(x) => out.push(x),
                        Err(_) => break,
                    }
                }
            }
        }
    }
    (out, rate, ch)
}

/// 当前环回输入环信息（用于界面显示与诊断）。
pub fn loopback_status() -> Option<(f64, usize)> {
    LOOPBACK_RING
        .lock()
        .ok()
        .and_then(|g| g.as_ref().map(|r| (r.rate, r.channels)))
}
