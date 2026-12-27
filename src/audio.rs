//! 声卡 I/O（cpal）：音频回调里只做无锁环形缓冲的读写，DSP 全部在引擎线程完成。
//!
//! - 输出：引擎线程按声卡时钟把交织采样推进 `OutputFace`，回调从环形缓冲弹出送给声卡；
//! - 输入：采集回调把采样推进环形缓冲，`InputFace` 交给引擎线程里的 `audio_input` 节点。
//! 没有声卡或打开失败时，界面会退回到「空设备时钟」（由墙钟驱动，输出静音），实时图照常运行。

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, Sample, SampleFormat, SizedSample, StreamConfig};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

#[derive(Clone, Debug)]
pub struct DeviceInfo {
    pub name: String,
    pub sample_rate: u32,
    pub channels: u16,
}

impl DeviceInfo {
    pub fn summary(&self) -> String {
        format!("{} · {} Hz · {} 声道", self.name, self.sample_rate, self.channels)
    }
}

pub struct AudioOut {
    pub stream: cpal::Stream,
    pub info: DeviceInfo,
    pub underruns: Arc<AtomicU64>,
    pub latency_ms: f32,
}

pub struct OutputFace {
    pub producer: rtrb::Producer<f32>,
    pub info: DeviceInfo,
    pub capacity_frames: usize,
}

pub struct AudioIn {
    pub stream: cpal::Stream,
    pub info: DeviceInfo,
    pub overruns: Arc<AtomicU64>,
}

pub struct InputFace {
    pub consumer: rtrb::Consumer<f32>,
    pub info: DeviceInfo,
}

fn device_by_name(host: &cpal::Host, want: Option<&str>, input: bool) -> Result<cpal::Device, String> {
    let want = want.unwrap_or("").trim();
    if want.is_empty() {
        let dev = if input {
            host.default_input_device()
        } else {
            host.default_output_device()
        };
        return dev.ok_or_else(|| if input { "未检测到音频输入设备".to_string() } else { "未检测到音频输出设备".to_string() });
    }
    let mut list = if input {
        host.input_devices().map_err(|e| format!("无法枚举输入设备：{e}"))?
    } else {
        host.output_devices().map_err(|e| format!("无法枚举输出设备：{e}"))?
    };
    list.find(|d| d.name().map(|n| n == want).unwrap_or(false))
        .ok_or_else(|| format!("找不到音频{}设备：{want}", if input { "输入" } else { "输出" }))
}

/// 枚举所有输出设备名称（界面下拉框使用）。
pub fn list_output_devices() -> Vec<String> {
    let host = cpal::default_host();
    let mut names: Vec<String> = Vec::new();
    if let Ok(list) = host.output_devices() {
        for d in list {
            if let Ok(n) = d.name() {
                if !n.trim().is_empty() && !names.contains(&n) {
                    names.push(n);
                }
            }
        }
    }
    names
}

/// 系统内部声音（WASAPI 环回）可采集的设备：与输出设备一致，环回的是该渲染端点正在播放的混音。
pub fn list_loopback_devices() -> Vec<String> {
    #[cfg(windows)]
    {
        if let Ok(host) = cpal::host_from_id(cpal::HostId::Wasapi) {
            let mut names: Vec<String> = Vec::new();
            if let Ok(list) = host.output_devices() {
                for d in list {
                    if let Ok(n) = d.name() {
                        if !n.trim().is_empty() && !names.contains(&n) {
                            names.push(n);
                        }
                    }
                }
            }
            return names;
        }
    }
    list_output_devices()
}

fn build_output<T>(
    device: &cpal::Device,
    config: &StreamConfig,
    mut consumer: rtrb::Consumer<f32>,
    underruns: Arc<AtomicU64>,
) -> Result<cpal::Stream, cpal::BuildStreamError>
where
    T: SizedSample + FromSample<f32>,
{
    device.build_output_stream(
        config,
        move |data: &mut [T], _| {
            let mut missed = 0u64;
            for s in data.iter_mut() {
                match consumer.pop() {
                    Ok(x) => *s = T::from_sample(x),
                    Err(_) => {
                        *s = T::from_sample(0.0f32);
                        missed += 1;
                    }
                }
            }
            if missed > 0 {
                underruns.fetch_add(missed, Ordering::Relaxed);
            }
        },
        |err| eprintln!("[sg-rt] 输出流错误：{err}"),
        None,
    )
}

fn build_input<T>(
    device: &cpal::Device,
    config: &StreamConfig,
    mut producer: rtrb::Producer<f32>,
    overruns: Arc<AtomicU64>,
) -> Result<cpal::Stream, cpal::BuildStreamError>
where
    T: SizedSample + Sample,
    f32: FromSample<T>,
{
    device.build_input_stream(
        config,
        move |data: &[T], _| {
            let mut dropped = 0u64;
            for s in data {
                let x: f32 = s.to_sample::<f32>();
                if producer.push(x).is_err() {
                    dropped += 1;
                }
            }
            if dropped > 0 {
                overruns.fetch_add(dropped, Ordering::Relaxed);
            }
        },
        |err| eprintln!("[sg-rt] 输入流错误：{err}"),
        None,
    )
}

/// 打开输出设备。`want == None` 表示系统默认输出设备。
pub fn open_output(want: Option<&str>) -> Result<(AudioOut, OutputFace), String> {
    let host = cpal::default_host();
    let device = device_by_name(&host, want, false)?;
    let name = device.name().unwrap_or_else(|_| "音频输出".into());
    let supported = device
        .default_output_config()
        .map_err(|e| format!("无法读取输出设备配置：{e}"))?;
    let sample_format = supported.sample_format();
    let config: StreamConfig = supported.config();
    let channels = config.channels.max(1);
    let rate = config.sample_rate.0.max(1);
    // 环形缓冲目标：约 25 ms 的余量（引擎会按「缓冲满」自然跟随时钟）
    let capacity_frames = ((rate as usize) / 40).clamp(480, 16384);
    let (producer, consumer) = rtrb::RingBuffer::<f32>::new(capacity_frames * channels as usize);
    let underruns = Arc::new(AtomicU64::new(0));
    let stream = match sample_format {
        SampleFormat::F32 => build_output::<f32>(&device, &config, consumer, underruns.clone()),
        SampleFormat::I16 => build_output::<i16>(&device, &config, consumer, underruns.clone()),
        SampleFormat::U16 => build_output::<u16>(&device, &config, consumer, underruns.clone()),
        SampleFormat::I32 => build_output::<i32>(&device, &config, consumer, underruns.clone()),
        SampleFormat::F64 => build_output::<f64>(&device, &config, consumer, underruns.clone()),
        other => return Err(format!("暂不支持的输出采样格式：{other:?}")),
    }
    .map_err(|e| format!("无法打开输出流：{e}"))?;
    stream.play().map_err(|e| format!("无法启动输出流：{e}"))?;
    let info = DeviceInfo {
        name,
        sample_rate: rate,
        channels,
    };
    let latency_ms = (capacity_frames as f32 / rate as f32) * 1000.0 + 12.0;
    Ok((
        AudioOut {
            stream,
            info: info.clone(),
            underruns,
            latency_ms,
        },
        OutputFace {
            producer,
            info,
            capacity_frames,
        },
    ))
}

/// 打开输入（采集）设备。`want == None` 表示系统默认输入设备。
pub fn open_input(want: Option<&str>) -> Result<(AudioIn, InputFace), String> {
    let host = cpal::default_host();
    let device = device_by_name(&host, want, true)?;
    let name = device.name().unwrap_or_else(|_| "音频输入".into());
    let supported = device
        .default_input_config()
        .map_err(|e| format!("无法读取输入设备配置：{e}"))?;
    let sample_format = supported.sample_format();
    let config: StreamConfig = supported.config();
    let channels = config.channels.max(1);
    let rate = config.sample_rate.0.max(1);
    // 输入缓冲 1 秒：引擎线程短暂卡顿时不丢采集数据
    let capacity_frames = (rate as usize).clamp(1024, 192_000);
    let (producer, consumer) = rtrb::RingBuffer::<f32>::new(capacity_frames * channels as usize);
    let overruns = Arc::new(AtomicU64::new(0));
    let stream = match sample_format {
        SampleFormat::F32 => build_input::<f32>(&device, &config, producer, overruns.clone()),
        SampleFormat::I16 => build_input::<i16>(&device, &config, producer, overruns.clone()),
        SampleFormat::U16 => build_input::<u16>(&device, &config, producer, overruns.clone()),
        SampleFormat::I32 => build_input::<i32>(&device, &config, producer, overruns.clone()),
        SampleFormat::F64 => build_input::<f64>(&device, &config, producer, overruns.clone()),
        other => return Err(format!("暂不支持的输入采样格式：{other:?}")),
    }
    .map_err(|e| format!("无法打开输入流：{e}"))?;
    stream.play().map_err(|e| format!("无法启动输入流：{e}"))?;
    let info = DeviceInfo {
        name,
        sample_rate: rate,
        channels,
    };
    Ok((
        AudioIn {
            stream,
            info: info.clone(),
            overruns,
        },
        InputFace { consumer, info },
    ))
}

/// 打开系统内部声音采集（Windows WASAPI Loopback / 环回录音）。
///
/// cpal 的 WASAPI 后端在「以输出设备建立输入流」时会自动附加
/// `AUDCLNT_STREAMFLAGS_LOOPBACK`，可直接捕获该输出端点正在播放的混音
/// （系统提示音、音乐播放器、浏览器声音等），无需手动开启「立体声混音」。
/// 环回流须与渲染端格式一致，因此从 `default_output_config()` 取配置。
/// `want == None` 表示系统默认输出设备。
pub fn open_loopback(want: Option<&str>) -> Result<(AudioIn, InputFace), String> {
    #[cfg(not(windows))]
    {
        let _ = want;
        Err("系统内部声音输入需要 Windows WASAPI 环回（loopback）支持".into())
    }
    #[cfg(windows)]
    {
        let host = cpal::host_from_id(cpal::HostId::Wasapi)
            .map_err(|e| format!("无法初始化 WASAPI 主机：{e}"))?;
        let device = device_by_name(&host, want, false)?;
        let name = device.name().unwrap_or_else(|_| "系统输出".into());
        let supported = device
            .default_output_config()
            .map_err(|e| format!("无法读取环回设备渲染配置：{e}"))?;
        let sample_format = supported.sample_format();
        let config: StreamConfig = supported.config();
        let channels = config.channels.max(1);
        let rate = config.sample_rate.0.max(1);
        let capacity_frames = (rate as usize).clamp(1024, 192_000);
        let (producer, consumer) = rtrb::RingBuffer::<f32>::new(capacity_frames * channels as usize);
        let overruns = Arc::new(AtomicU64::new(0));
        let stream = match sample_format {
            SampleFormat::F32 => build_input::<f32>(&device, &config, producer, overruns.clone()),
            SampleFormat::I16 => build_input::<i16>(&device, &config, producer, overruns.clone()),
            SampleFormat::U16 => build_input::<u16>(&device, &config, producer, overruns.clone()),
            SampleFormat::I32 => build_input::<i32>(&device, &config, producer, overruns.clone()),
            SampleFormat::F64 => build_input::<f64>(&device, &config, producer, overruns.clone()),
            other => return Err(format!("暂不支持的环回采样格式：{other:?}")),
        }
        .map_err(|e| format!("无法打开环回输入流（系统内部声音）：{e}"))?;
        stream.play().map_err(|e| format!("无法启动环回输入流：{e}"))?;
        let info = DeviceInfo {
            name,
            sample_rate: rate,
            channels,
        };
        Ok((
            AudioIn {
                stream,
                info: info.clone(),
                overruns,
            },
            InputFace { consumer, info },
        ))
    }
}
