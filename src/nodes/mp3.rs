//! MP3 解码：基于 symphonia 的纯 Rust MP3 解码器。
//!
//! 两个入口：
//! - `probe_mp3`：只解析文件头/首帧与音轨信息，供编译期校验与描述符推导（采样率、通道数）；
//! - `decode_mp3`：完整解码为 f32 交错采样（已按 LAME/Xing 头做 gapless 裁剪），供文件输入节点使用。

use std::fs::File;
use std::io::ErrorKind;

use symphonia::core::audio::SampleBuffer;
use symphonia::core::codecs::{CodecParameters, DecoderOptions, CODEC_TYPE_MP3};
use symphonia::core::errors::Error as SymError;
use symphonia::core::formats::{FormatOptions, FormatReader};
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;
use symphonia::core::probe::{Hint, ProbeResult};

/// 文件头给出的音频参数。
#[derive(Clone, Debug)]
pub struct Mp3Info {
    pub sample_rate: u32,
    pub channels: usize,
}

/// 解码结果：参数 + f32 交错采样（帧 × 通道）。
pub struct Mp3Audio {
    pub info: Mp3Info,
    pub samples: Vec<f32>,
}

fn open_mp3(path: &str) -> Result<ProbeResult, String> {
    let file = File::open(path).map_err(|e| format!("无法打开 MP3 文件 {path}：{e}"))?;
    let mss = MediaSourceStream::new(Box::new(file), Default::default());
    let mut hint = Hint::new();
    hint.with_extension("mp3");
    let fmt_opts = FormatOptions {
        enable_gapless: true,
        ..Default::default()
    };
    let meta_opts = MetadataOptions::default();
    symphonia::default::get_probe()
        .format(&hint, mss, &fmt_opts, &meta_opts)
        .map_err(|e| format!("无法解析 MP3 文件 {path}：{e}"))
}

/// 读取默认音轨并校验确实为 MP3 编码；返回 (音轨 id, 采样率, 通道数, 编解码参数)。
fn track_params(path: &str, format: &mut Box<dyn FormatReader>) -> Result<(u32, u32, usize, CodecParameters), String> {
    let track = format
        .default_track()
        .ok_or_else(|| format!("MP3 文件中没有可解码的音轨：{path}"))?;
    let params = track.codec_params.clone();
    if params.codec != CODEC_TYPE_MP3 {
        return Err(format!("不是 MP3 音频流（codec = {:?}）：{path}", params.codec));
    }
    let sample_rate = params
        .sample_rate
        .ok_or_else(|| format!("MP3 文件缺少采样率信息：{path}"))?;
    let channels = params.channels.map(|c| c.count()).unwrap_or(1).max(1);
    Ok((track.id, sample_rate, channels, params))
}

/// 仅探测 MP3 的采样率与通道数（不完整解码）。
pub fn probe_mp3(path: &str) -> Result<Mp3Info, String> {
    let mut probed = open_mp3(path)?;
    let (_, sample_rate, channels, _) = track_params(path, &mut probed.format)?;
    Ok(Mp3Info { sample_rate, channels })
}

/// 完整解码 MP3 为实数 f32 交错采样。
pub fn decode_mp3(path: &str) -> Result<Mp3Audio, String> {
    let mut probed = open_mp3(path)?;
    let (track_id, sample_rate, track_channels, params) = track_params(path, &mut probed.format)?;
    let mut decoder = symphonia::default::get_codecs()
        .make(&params, &DecoderOptions::default())
        .map_err(|e| format!("无法创建 MP3 解码器：{e}"))?;

    let mut samples: Vec<f32> = Vec::new();
    let mut decoded_channels = 0usize;

    loop {
        let packet = match probed.format.next_packet() {
            Ok(p) => p,
            Err(SymError::IoError(ref e)) if e.kind() == ErrorKind::UnexpectedEof => break,
            Err(SymError::ResetRequired) => {
                decoder.reset();
                continue;
            }
            Err(e) => return Err(format!("读取 MP3 失败：{e}")),
        };
        if packet.track_id() != track_id {
            continue;
        }
        match decoder.decode(&packet) {
            Ok(decoded) => {
                let frames = decoded.frames();
                if frames == 0 {
                    continue;
                }
                let spec = *decoded.spec();
                let nch = spec.channels.count().max(1);
                if decoded_channels == 0 {
                    decoded_channels = nch;
                }
                let mut sbuf = SampleBuffer::<f32>::new(decoded.capacity() as u64, spec);
                sbuf.copy_interleaved_ref(decoded);
                let buf = sbuf.samples();
                if nch == decoded_channels {
                    samples.extend_from_slice(buf);
                } else {
                    // 极端情况：帧间声道数变化，按最小声道数映射，避免越界
                    let n = buf.len() / nch;
                    for f in 0..n {
                        for c in 0..decoded_channels {
                            samples.push(buf[f * nch + (c % nch)]);
                        }
                    }
                }
            }
            Err(SymError::DecodeError(_)) => continue, // 跳过损坏帧
            Err(SymError::IoError(ref e)) if e.kind() == ErrorKind::UnexpectedEof => break,
            Err(e) => return Err(format!("解码 MP3 失败：{e}")),
        }
    }

    let channels = if decoded_channels == 0 { track_channels } else { decoded_channels };
    Ok(Mp3Audio {
        info: Mp3Info {
            sample_rate,
            channels,
        },
        samples,
    })
}
