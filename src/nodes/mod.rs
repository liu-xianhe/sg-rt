//! 内置节点实现。每个节点是一个 `Processor`：每调度片调用一次，输入 / 输出均为统一 `Signal`。

pub mod audio_in;
pub mod combine;
pub mod dsp;
pub mod fifth_circle;
pub mod interval;
pub mod interval_buffer;
pub mod oscilloscope;
pub mod melody_editor;
pub mod mp3;
pub mod octave;
pub mod output;
pub mod process;
pub mod pulse_emitter;
pub mod qam_gen;
pub mod radio_image;
pub mod recorder;
pub mod rf;
pub mod script_node;
pub mod sources;
pub mod spectral;
pub mod track_editor;

use crate::engine::*;
use serde_json::Value;
use std::collections::HashMap;
use std::path::Path;

/// 每片执行上下文：所有速率域共享同一时间轴（slice_frames 由引擎按余数累加器算好）。
pub struct ProcessCtx<'a> {
    pub slice_index: u64,
    pub slice_frames: &'a HashMap<u64, usize>,
    pub slice_ms: f64,
    pub write_files: bool,
    pub project_dir: Option<&'a Path>,
}

impl ProcessCtx<'_> {
    pub fn frames_for(&self, rate: f64) -> usize {
        if let Some(n) = self.slice_frames.get(&rate.to_bits()) {
            return *n;
        }
        ((rate * self.slice_ms / 1000.0).round().max(0.0)) as usize
    }
}

pub trait Processor {
    fn process(&mut self, inputs: Vec<Option<Signal>>, ctx: &ProcessCtx) -> Result<Vec<Signal>, String>;
    /// 运行期更新可调制参数（由节点的 `mod:<key>` 控制输入驱动）。
    /// 实现方应把 `value` 视为该参数的生效值（引擎已按「基准值 + 控制量」并夹紧到目录范围）。
    fn set_param(&mut self, _key: &str, _value: f64) {}
    fn finish(&mut self, _ctx: &ProcessCtx) -> Result<(), String> {
        Ok(())
    }
    fn analyzer(&self) -> Option<AnalyzerData> {
        None
    }
    /// 无线图像解码节点回传的还原画面（供「无线图像解码」窗口显示）。
    fn image(&self) -> Option<std::sync::Arc<crate::engine::DecodedImage>> {
        None
    }
    /// 长时波形记录器 / 3D 时域频谱图回传的录制快照。
    fn recording(&self) -> Option<std::sync::Arc<crate::engine::RecorderData>> {
        None
    }
    /// 五度图输出节点回传的音程历史快照。
    fn fifth(&self) -> Option<std::sync::Arc<crate::engine::FifthData>> {
        None
    }
    /// 音程缓存器输出节点回传的音符序列快照。
    fn interval_buffer(&self) -> Option<std::sync::Arc<crate::engine::IntervalBufferData>> {
        None
    }
    /// 示波器输出节点回传的暂留叠加迹线快照。
    fn scope(&self) -> Option<std::sync::Arc<crate::engine::ScopeData>> {
        None
    }
    fn readings(&self) -> HashMap<String, f64> {
        HashMap::new()
    }
    fn vars(&self) -> HashMap<String, f64> {
        HashMap::new()
    }
    /// 输出节点最终写入/监听的音频（通道优先），用于离线预览混音。
    fn sink_samples(&mut self) -> Option<Vec<Vec<f32>>> {
        None
    }
    fn output_path(&self) -> Option<String> {
        None
    }
}

#[derive(Clone, Debug)]
pub struct Params(HashMap<String, Value>);

impl Params {
    pub fn from_node(node: &Node) -> Self {
        Self(merged_params(node))
    }
    pub fn f(&self, key: &str, default: f64) -> f64 {
        val_f64(&self.0, key, default)
    }
    pub fn i(&self, key: &str, default: i64) -> i64 {
        val_i64(&self.0, key, default)
    }
    pub fn b(&self, key: &str, default: bool) -> bool {
        val_bool(&self.0, key, default)
    }
    pub fn s(&self, key: &str, default: &str) -> String {
        val_str(&self.0, key, default)
    }
}

pub fn create_processor(
    node: &Node,
    input_descs: &[Option<Descriptor>],
    output_descs: &[Option<Descriptor>],
) -> Result<Box<dyn Processor>, String> {
    let params = Params::from_node(node);
    match node.ty.as_str() {
        "file_input" | "wave_gen" | "sweep_pulse" | "noise" | "hum_gen" => {
            sources::create(node, &params, output_descs)
        }
        "pulse_emitter" => pulse_emitter::PulseEmitter::new(&params, output_descs).map(|p| Box::new(p) as Box<dyn Processor>),
        "qam_gen" => qam_gen::QamGen::new(&params, output_descs).map(|p| Box::new(p) as Box<dyn Processor>),
        "sstv_gen" => radio_image::SstvGen::new(&params, output_descs).map(|p| Box::new(p) as Box<dyn Processor>),
        "radio_image_decoder" => radio_image::RadioImageDecoder::new(&params, input_descs, output_descs)
            .map(|p| Box::new(p) as Box<dyn Processor>),
        "melody_editor" => melody_editor::MelodyEditor::new(node, &params, output_descs).map(|p| Box::new(p) as Box<dyn Processor>),
        "nearest_interval" => interval::NearestInterval::new(&params, input_descs).map(|p| Box::new(p) as Box<dyn Processor>),
        "fifth_circle" => fifth_circle::FifthCircle::new(&params, input_descs).map(|p| Box::new(p) as Box<dyn Processor>),
        "interval_buffer" => interval_buffer::IntervalBuffer::new(&params, input_descs).map(|p| Box::new(p) as Box<dyn Processor>),
        "oscilloscope" => oscilloscope::Oscilloscope::new(&params, input_descs).map(|p| Box::new(p) as Box<dyn Processor>),
        "track_editor" => track_editor::TrackEditor::new(node, &params, output_descs).map(|p| Box::new(p) as Box<dyn Processor>),
        "audio_input" => audio_in::create(node, &params, output_descs),
        "system_audio_input" => audio_in::create_loopback(node, &params, output_descs),
        "wave_combine" => combine::create(node, &params, input_descs, output_descs),
        "fft" | "ifft" | "spectral_shaper" | "analyzer" => {
            spectral::create(node, &params, input_descs, output_descs)
        }
        "recorder" | "spectrogram3d" => recorder::RecorderNode::new(&params, input_descs)
            .map(|p| Box::new(p) as Box<dyn Processor>),
        "device_output" | "file_output" => output::create(node, &params, input_descs),
        "nco" | "analog_modem" | "agc" | "correlator" | "pulse_shaper" => {
            rf::create(node, &params, input_descs, output_descs)
        }
        "script" => script_node::create(node, input_descs, output_descs),
        _ => process::create(node, &params, input_descs, output_descs),
    }
}

// ---- 通用小工具 ----

pub(crate) fn desc_at(descs: &[Option<Descriptor>], idx: usize) -> Result<Descriptor, String> {
    descs
        .get(idx)
        .and_then(|d| d.clone())
        .ok_or_else(|| "缺少输入描述符".to_string())
}

pub(crate) fn out_desc_at(descs: &[Option<Descriptor>], idx: usize) -> Result<Descriptor, String> {
    descs
        .get(idx)
        .and_then(|d| d.clone())
        .ok_or_else(|| "缺少输出描述符".to_string())
}

