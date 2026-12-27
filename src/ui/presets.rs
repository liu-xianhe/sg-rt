//! 工程预设：打开软件即可运行的实时处理链。

use crate::engine::*;
use serde_json::{json, Map, Value};

/// 预设节点不写死静态显示名（`name: None`）：标题由目录 `summary` 与当前参数动态生成，
/// 与右键新建的同种节点完全一致，修改参数后标题会同步更新。
/// `_label` 仅保留为预设设计时的可读注释。
fn node(id: &str, ty: &str, _label: &str, x: f32, y: f32, params: Value) -> Node {
    let mut map = Map::new();
    if let Value::Object(o) = params {
        for (k, v) in o {
            map.insert(k, v);
        }
    }
    Node {
        id: id.into(),
        ty: ty.into(),
        name: None,
        x: x as f64,
        y: y as f64,
        bypassed: false,
        params: map,
        script: None,
    }
}

fn conn(from: &str, fp: &str, to: &str, tp: &str) -> Connection {
    Connection {
        id: format!("c_{from}_{fp}_{to}_{tp}"),
        from: PortRef {
            node: from.into(),
            port: fp.into(),
        },
        to: PortRef {
            node: to.into(),
            port: tp.into(),
        },
    }
}

fn base(name: &str) -> Project {
    Project {
        format: Some("sg-rt-project".into()),
        version: Some(2),
        name: name.into(),
        settings: Settings::default(),
        nodes: Vec::new(),
        connections: Vec::new(),
        view: Value::Null,
    }
}

/// 默认工程：正弦源 → 低通 → 增益 → 声卡输出，并接频谱分析器。
pub fn audio_chain() -> Project {
    let mut p = base("实时音频链");
    p.nodes = vec![
        node(
            "gen",
            "wave_gen",
            "正弦 440 Hz",
            30.0,
            100.0,
            json!({
                "waveform": "sine", "freq": 440.0, "amp": 0.35, "offset": 0.0, "phase": 0.0, "duty": 0.5,
                "format": "real", "fs": 48000.0, "channels": 1
            }),
        ),
        node(
            "flt",
            "iir",
            "低通 1.8 kHz",
            350.0,
            100.0,
            json!({ "type": "lowpass", "freq": 1800.0, "q": 0.707, "gain_db": 0.0, "stages": 2 }),
        ),
        node(
            "gain",
            "gain_bias",
            "增益 -6 dB",
            670.0,
            100.0,
            json!({ "gain_db": -6.0, "bias": 0.0, "invert": false, "clamp": false }),
        ),
        node(
            "out",
            "device_output",
            "声卡输出",
            990.0,
            110.0,
            json!({ "gain_db": -3.0 }),
        ),
        node(
            "scope",
            "analyzer",
            "频域输出 · 频谱",
            670.0,
            440.0,
            json!({ "mode": "spectrum" }),
        ),
    ];
    p.connections = vec![
        conn("gen", "out", "flt", "in"),
        conn("flt", "out", "gain", "in"),
        conn("gain", "out", "out", "in"),
        conn("gain", "out", "scope", "in"),
    ];
    p
}

/// 麦克风实时处理：声卡输入 → 高通 → 压缩 → 声卡输出，并接示波器。
pub fn mic_chain() -> Project {
    let mut p = base("麦克风实时处理");
    p.nodes = vec![
        node(
            "mic",
            "audio_input",
            "声卡输入",
            20.0,
            100.0,
            json!({ "gain_db": 6.0, "fs": 48000.0, "channels": 1 }),
        ),
        node(
            "hp",
            "iir",
            "高通 90 Hz",
            320.0,
            100.0,
            json!({ "type": "highpass", "freq": 90.0, "q": 0.707, "gain_db": 0.0, "stages": 1 }),
        ),
        node(
            "comp",
            "compressor",
            "压缩器",
            620.0,
            100.0,
            json!({
                "threshold_db": -20.0, "ratio": 3.0, "attack_ms": 5.0, "release_ms": 120.0,
                "knee_db": 6.0, "makeup_db": 3.0
            }),
        ),
        node(
            "out",
            "device_output",
            "声卡输出",
            930.0,
            110.0,
            json!({ "gain_db": -3.0 }),
        ),
        node(
            "scope",
            "analyzer",
            "频域输出 · 时域图",
            600.0,
            500.0,
            json!({ "mode": "time" }),
        ),
    ];
    p.connections = vec![
        conn("mic", "out", "hp", "in"),
        conn("hp", "out", "comp", "in"),
        conn("comp", "out", "out", "in"),
        conn("comp", "out", "scope", "in"),
    ];
    p
}

/// 扫频观测：周期线性扫频 → 频谱分析 → 声卡输出。
pub fn sweep_chain() -> Project {
    let mut p = base("扫频观测");
    p.nodes = vec![
        node(
            "sweep",
            "sweep_pulse",
            "线性扫频",
            30.0,
            100.0,
            json!({
                "kind": "linear", "f0": 100.0, "f1": 12000.0, "sweep_ms": 600.0,
                "period_ms": 10.0, "width_ms": 0.5, "amp": 0.6, "fs": 48000.0, "channels": 1
            }),
        ),
        node(
            "out",
            "device_output",
            "声卡输出",
            400.0,
            110.0,
            json!({ "gain_db": -14.0 }),
        ),
        node(
            "scope",
            "analyzer",
            "频域输出 · 梅尔频谱",
            400.0,
            380.0,
            json!({ "mode": "mel" }),
        ),
    ];
    p.connections = vec![
        conn("sweep", "out", "out", "in"),
        conn("sweep", "out", "scope", "in"),
    ];
    p
}

/// 阿波罗通信混声：复刻 apollo_vintage_fx.py 的老式通信话音链。
/// 300 Hz 二阶高通 → 2.5 kHz 四阶低通 → 输入峰值归一 → 12 / 18 / 24 dB 前级增益硬削波（三档
/// 同时计算，默认选中 18 dB，可在「削波档位选择」里静音/取消静音切换）→ 2.5 kHz 四阶低通 →
/// 叠加 58 Hz 哼声（2/3/4 次谐波，左右相位差 12°）与 180 Hz–9 kHz 带通白噪声嘶嘶声 →
/// 输出峰值归一至 −1 dBFS → 声卡监听 + 48 kHz 立体声 24-bit WAV 录制 + 频谱/时域观测。
/// 默认以「声卡输入」作为实时源以便载入即可运行；若要处理 4:09.07 的原始文件，
/// 把「文件输入」节点接入 300 Hz 高通（替换声卡输入）并选择 WAV / MP3 文件即可。
pub fn apollo_comm_mix() -> Project {
    let mut p = base("阿波罗通信混声");
    p.nodes = vec![
        node(
            "src",
            "audio_input",
            "声卡输入（可换成文件输入）",
            20.0,
            40.0,
            json!({ "gain_db": 0.0, "fs": 48000.0, "channels": 2 }),
        ),
        node(
            "hp300",
            "iir",
            "300 Hz 二阶高通",
            370.0,
            40.0,
            json!({ "type": "highpass", "freq": 300.0, "q": 0.707, "gain_db": 0.0, "stages": 1 }),
        ),
        node(
            "lp_pre",
            "iir",
            "2.5 kHz 四阶低通",
            720.0,
            40.0,
            json!({ "type": "lowpass", "freq": 2500.0, "q": 0.707, "gain_db": 0.0, "stages": 2 }),
        ),
        node(
            "pn_in",
            "peak_norm",
            "输入峰值归一",
            1070.0,
            40.0,
            json!({ "target_db": 0.0, "mode": "running", "max_gain_db": 60.0 }),
        ),
        node(
            "clip12",
            "gain_bias",
            "+12 dB 硬削波",
            1420.0,
            20.0,
            json!({ "gain_db": 12.0, "bias": 0.0, "invert": false, "clamp": true }),
        ),
        node(
            "clip18",
            "gain_bias",
            "+18 dB 硬削波",
            1420.0,
            300.0,
            json!({ "gain_db": 18.0, "bias": 0.0, "invert": false, "clamp": true }),
        ),
        node(
            "clip24",
            "gain_bias",
            "+24 dB 硬削波",
            1420.0,
            580.0,
            json!({ "gain_db": 24.0, "bias": 0.0, "invert": false, "clamp": true }),
        ),
        node(
            "drive_sel",
            "mixer",
            "削波档位选择（默认 18 dB）",
            1770.0,
            300.0,
            json!({
                "gain1": 0.0, "gain2": 0.0, "gain3": 0.0, "gain4": 0.0,
                "mute1": true, "mute2": false, "mute3": true, "mute4": true,
                "master_db": 0.0
            }),
        ),
        node(
            "lp_post",
            "iir",
            "削波后 2.5 kHz 低通",
            2120.0,
            300.0,
            json!({ "type": "lowpass", "freq": 2500.0, "q": 0.707, "gain_db": 0.0, "stages": 2 }),
        ),
        node(
            "mix_all",
            "mixer",
            "通信混声（话音 + 哼声 + 嘶嘶声）",
            2470.0,
            300.0,
            json!({
                "gain1": 0.0, "gain2": 0.0, "gain3": 0.0, "gain4": 0.0,
                "mute1": false, "mute2": false, "mute3": false, "mute4": true,
                "master_db": 0.0
            }),
        ),
        node(
            "pn_out",
            "peak_norm",
            "输出峰值归一 −1 dBFS",
            2820.0,
            300.0,
            json!({ "target_db": -1.0, "mode": "running", "max_gain_db": 60.0 }),
        ),
        node("dev_out", "device_output", "声卡监听", 3170.0, 240.0, json!({ "gain_db": 0.0 })),
        node(
            "rec",
            "file_output",
            "48 kHz 立体声 WAV 录制",
            3170.0,
            520.0,
            json!({ "path": "render/apollo_comm_mix.wav", "format": "wav", "bit_depth": "24" }),
        ),
        node(
            "hiss_noise",
            "noise",
            "左右独立白噪声",
            720.0,
            900.0,
            json!({
                "dist": "gaussian", "color": "white", "level": 0.08, "seed": 1969,
                "format": "real", "fs": 48000.0, "channels": 2
            }),
        ),
        node(
            "hiss_hp",
            "iir",
            "嘶嘶声 180 Hz 高通",
            1070.0,
            900.0,
            json!({ "type": "highpass", "freq": 180.0, "q": 0.707, "gain_db": 0.0, "stages": 1 }),
        ),
        node(
            "hiss_lp",
            "iir",
            "嘶嘶声 9 kHz 低通",
            1420.0,
            900.0,
            json!({ "type": "lowpass", "freq": 9000.0, "q": 0.707, "gain_db": 0.0, "stages": 1 }),
        ),
        node(
            "hum",
            "hum_gen",
            "58 Hz 哼声 + 谐波",
            1770.0,
            900.0,
            json!({
                "freq": 58.0, "level": 0.035, "h2": 0.5, "h3": 0.3, "h4": 0.2,
                "phase_deg": 0.0, "lr_phase_deg": 12.0, "fs": 48000.0, "channels": 2
            }),
        ),
        node("spec", "analyzer", "频谱观测", 2470.0, 900.0, json!({ "mode": "spectrum" })),
        node("scope", "analyzer", "时域观测", 2820.0, 900.0, json!({ "mode": "time" })),
    ];
    p.connections = vec![
        conn("src", "out", "hp300", "in"),
        conn("hp300", "out", "lp_pre", "in"),
        conn("lp_pre", "out", "pn_in", "in"),
        conn("pn_in", "out", "clip12", "in"),
        conn("pn_in", "out", "clip18", "in"),
        conn("pn_in", "out", "clip24", "in"),
        conn("clip12", "out", "drive_sel", "in1"),
        conn("clip18", "out", "drive_sel", "in2"),
        conn("clip24", "out", "drive_sel", "in3"),
        conn("drive_sel", "out", "lp_post", "in"),
        conn("lp_post", "out", "mix_all", "in1"),
        conn("hiss_noise", "out", "hiss_hp", "in"),
        conn("hiss_hp", "out", "hiss_lp", "in"),
        conn("hiss_lp", "out", "mix_all", "in3"),
        conn("hum", "out", "mix_all", "in2"),
        conn("mix_all", "out", "pn_out", "in"),
        conn("pn_out", "out", "dev_out", "in"),
        conn("pn_out", "out", "rec", "in"),
        conn("pn_out", "out", "spec", "in"),
        conn("pn_out", "out", "scope", "in"),
    ];
    p
}

/// 16-QAM 星座观测：两路复基带数字调制源分别接入「星座图」分析仪。
/// 上路由理想 16-QAM（升余弦符号过渡 + 轻微噪声）呈现 4×4 离散星座点云；
/// 下路加大信道噪声并旋转 22.5°，对比观察星座扩散与相位旋转效果。
/// 载入即可运行（无需外部文件或脚本信任），调节「信道噪声 / 相位旋转 / 载波频偏」可实时改变点云。
pub fn constellation_demo() -> Project {
    let mut p = base("16-QAM 星座观测");
    p.nodes = vec![
        node(
            "qam_clean",
            "qam_gen",
            "16-QAM 理想星座源",
            30.0,
            40.0,
            json!({
                "modulation": "16qam", "symbol_rate": 2400.0, "rolloff": 0.35,
                "noise_db": -30.0, "phase_deg": 0.0, "freq_offset": 0.0,
                "amp": 0.9, "fs": 48000.0, "seed": 7
            }),
        ),
        node(
            "const_clean",
            "analyzer",
            "16-QAM 星座图（理想）",
            380.0,
            40.0,
            json!({ "mode": "constellation", "const_points": 8192 }),
        ),
        node(
            "qam_channel",
            "qam_gen",
            "16-QAM 受损信道源",
            30.0,
            440.0,
            json!({
                "modulation": "16qam", "symbol_rate": 2400.0, "rolloff": 0.35,
                "noise_db": -22.0, "phase_deg": 22.5, "freq_offset": 0.0,
                "amp": 0.9, "fs": 48000.0, "seed": 19
            }),
        ),
        node(
            "const_channel",
            "analyzer",
            "16-QAM 星座图（噪声 + 相位旋转）",
            380.0,
            440.0,
            json!({ "mode": "constellation", "const_points": 8192 }),
        ),
    ];
    p.connections = vec![
        conn("qam_clean", "out", "const_clean", "in"),
        conn("qam_channel", "out", "const_channel", "in"),
    ];
    p
}

/// 数字调制眼图观测：统一符号率 2400 Bd（48 kHz / 2400 = 20 样点每符号），
/// 三路对比眼图张开程度：理想 QPSK 清晰单眼 → 强噪声 QPSK 眼图变模糊 →
/// 16-QAM 经 2.2 kHz 低通引入码间干扰（ISI），四电平三只眼明显收窄。
/// 三路均为输出类观测链，载入即运行；调节「符号率 / 叠加轨迹数 / 采样相位」可观察判决时刻变化。
pub fn eye_diagram_demo() -> Project {
    let mut p = base("眼图观测（QPSK / 16-QAM）");
    let eye_params = |traces: i64| {
        json!({
            "mode": "eye", "eye_symbol_rate": 2400.0, "eye_traces": traces,
            "eye_phase": 0.0, "eye_component": "i"
        })
    };
    p.nodes = vec![
        node(
            "qpsk_ideal",
            "qam_gen",
            "QPSK 理想源",
            30.0,
            40.0,
            json!({
                "modulation": "qpsk", "symbol_rate": 2400.0, "rolloff": 0.35,
                "noise_db": -34.0, "phase_deg": 0.0, "freq_offset": 0.0,
                "amp": 0.9, "fs": 48000.0, "seed": 11
            }),
        ),
        node("eye_ideal", "analyzer", "眼图 · 理想 QPSK", 390.0, 40.0, eye_params(64)),
        node(
            "qpsk_noisy",
            "qam_gen",
            "QPSK 加噪源",
            30.0,
            460.0,
            json!({
                "modulation": "qpsk", "symbol_rate": 2400.0, "rolloff": 0.35,
                "noise_db": -16.0, "phase_deg": 0.0, "freq_offset": 0.0,
                "amp": 0.9, "fs": 48000.0, "seed": 23
            }),
        ),
        node("eye_noisy", "analyzer", "眼图 · 信道噪声", 390.0, 460.0, eye_params(64)),
        node(
            "qam16",
            "qam_gen",
            "16-QAM 源",
            30.0,
            880.0,
            json!({
                "modulation": "16qam", "symbol_rate": 2400.0, "rolloff": 0.35,
                "noise_db": -40.0, "phase_deg": 0.0, "freq_offset": 0.0,
                "amp": 0.9, "fs": 48000.0, "seed": 37
            }),
        ),
        node(
            "isi_lpf",
            "iir",
            "带宽受限低通",
            330.0,
            880.0,
            json!({ "type": "lowpass", "freq": 2200.0, "q": 0.707, "stages": 2 }),
        ),
        node("eye_isi", "analyzer", "眼图 · 16-QAM + ISI", 690.0, 880.0, eye_params(64)),
    ];
    p.connections = vec![
        conn("qpsk_ideal", "out", "eye_ideal", "in"),
        conn("qpsk_noisy", "out", "eye_noisy", "in"),
        conn("qam16", "out", "isi_lpf", "in"),
        conn("isi_lpf", "out", "eye_isi", "in"),
    ];
    p
}

/// AM 无线电图像传输：SSTV 图像副载波 → AM 调幅（12 kHz 载波）→ 信道噪声
/// → 包络检波 → 无线图像解码器还原彩色画面；并观测已调频谱与解调副载波波形。
/// 载入后双击「无线图像解码器」或点卡片「查看解码图像…」即可看到逐行还原的测试卡。
pub fn am_radio_image() -> Project {
    let mut p = base("AM 无线电图像传输");
    p.nodes = vec![
        node(
            "src",
            "sstv_gen",
            "SSTV 无线图像源",
            20.0,
            40.0,
            json!({ "mode": "fast", "picture": "bars", "amp": 0.5, "fs": 48000.0 }),
        ),
        node(
            "am_mod",
            "analog_modem",
            "AM 调幅发射（12 kHz）",
            340.0,
            40.0,
            json!({
                "direction": "mod", "mode": "am", "carrier_hz": 12000.0,
                "mod_index": 1.2, "bandwidth_hz": 4000.0
            }),
        ),
        node(
            "spec_tx",
            "analyzer",
            "AM 已调频谱",
            340.0,
            340.0,
            json!({ "mode": "spectrum", "fft_size": 4096 }),
        ),
        node(
            "noise",
            "noise",
            "信道噪声",
            340.0,
            640.0,
            json!({
                "dist": "gaussian", "color": "white", "level": 0.008, "seed": 1969,
                "format": "real", "fs": 48000.0, "channels": 1
            }),
        ),
        node(
            "channel",
            "mixer",
            "无线信道（叠加噪声）",
            660.0,
            80.0,
            json!({
                "gain1": 0.0, "gain2": -6.0, "gain3": 0.0, "gain4": 0.0,
                "mute1": false, "mute2": false, "mute3": true, "mute4": true,
                "master_db": 0.0
            }),
        ),
        node(
            "am_demod",
            "analog_modem",
            "AM 包络检波",
            980.0,
            40.0,
            json!({
                "direction": "demod", "mode": "am", "carrier_hz": 12000.0,
                "bandwidth_hz": 4000.0
            }),
        ),
        node(
            "am_lpf",
            "iir",
            "检波后低通 3 kHz",
            1300.0,
            40.0,
            json!({ "type": "lowpass", "freq": 3000.0, "q": 0.707, "gain_db": 0.0, "stages": 2 }),
        ),
        node(
            "decoder",
            "radio_image_decoder",
            "无线图像解码器",
            1620.0,
            40.0,
            json!({ "protocol": "fast", "picture_mode": "sstv", "gain": 1.0, "lpf_hz": 700.0 }),
        ),
        node(
            "scope_rx",
            "analyzer",
            "解调副载波波形",
            1300.0,
            340.0,
            json!({ "mode": "time", "time_points": 1024 }),
        ),
    ];
    p.connections = vec![
        conn("src", "out", "am_mod", "in"),
        conn("am_mod", "out", "spec_tx", "in"),
        conn("am_mod", "out", "channel", "in1"),
        conn("noise", "out", "channel", "in2"),
        conn("channel", "out", "am_demod", "in"),
        conn("am_demod", "out", "am_lpf", "in"),
        conn("am_lpf", "out", "decoder", "in"),
        conn("am_lpf", "out", "scope_rx", "in"),
    ];
    p
}

/// FM 无线电图像传输：SSTV 图像副载波 → FM 调频（32 kHz 载波 / 2.4 kHz 频偏）
/// → 信道噪声 → NCO 正交下变频 + 低通 → FM 鉴频 → 无线图像解码器还原彩色画面。
pub fn fm_radio_image() -> Project {
    let mut p = base("FM 无线电图像传输");
    p.nodes = vec![
        node(
            "src",
            "sstv_gen",
            "SSTV 无线图像源",
            20.0,
            40.0,
            json!({ "mode": "fast", "picture": "testcard", "amp": 0.5, "fs": 48000.0 }),
        ),
        node(
            "fm_mod",
            "analog_modem",
            "FM 调频发射（32 kHz）",
            340.0,
            40.0,
            json!({
                "direction": "mod", "mode": "fm", "carrier_hz": 32000.0,
                "deviation_hz": 2400.0, "bandwidth_hz": 4000.0
            }),
        ),
        node(
            "spec_tx",
            "analyzer",
            "FM 已调频谱",
            340.0,
            340.0,
            json!({ "mode": "spectrum", "fft_size": 4096 }),
        ),
        node(
            "noise",
            "noise",
            "信道噪声",
            340.0,
            640.0,
            json!({
                "dist": "gaussian", "color": "white", "level": 0.01, "seed": 1977,
                "format": "real", "fs": 48000.0, "channels": 1
            }),
        ),
        node(
            "channel",
            "mixer",
            "无线信道（叠加噪声）",
            660.0,
            80.0,
            json!({
                "gain1": 0.0, "gain2": -6.0, "gain3": 0.0, "gain4": 0.0,
                "mute1": false, "mute2": false, "mute3": true, "mute4": true,
                "master_db": 0.0
            }),
        ),
        node(
            "ddc",
            "nco",
            "NCO 正交下变频",
            980.0,
            40.0,
            json!({ "freq_hz": 32000.0, "phase_deg": 0.0, "amp": 1.0, "mode": "complex" }),
        ),
        node(
            "lp_bb",
            "iir",
            "基带低通 4 kHz",
            1300.0,
            40.0,
            json!({ "type": "lowpass", "freq": 4000.0, "q": 0.707, "gain_db": 0.0, "stages": 2 }),
        ),
        node(
            "fm_demod",
            "analog_modem",
            "FM 鉴频解调",
            1620.0,
            40.0,
            json!({
                "direction": "demod", "mode": "fm", "carrier_hz": 32000.0,
                "deviation_hz": 2400.0, "bandwidth_hz": 4000.0
            }),
        ),
        node(
            "decoder",
            "radio_image_decoder",
            "无线图像解码器",
            1940.0,
            40.0,
            json!({ "protocol": "fast", "picture_mode": "sstv", "gain": 1.0, "lpf_hz": 700.0 }),
        ),
        node(
            "scope_rx",
            "analyzer",
            "解调副载波波形",
            1620.0,
            340.0,
            json!({ "mode": "time", "time_points": 1024 }),
        ),
    ];
    p.connections = vec![
        conn("src", "out", "fm_mod", "in"),
        conn("fm_mod", "out", "spec_tx", "in"),
        conn("fm_mod", "out", "channel", "in1"),
        conn("noise", "out", "channel", "in2"),
        conn("channel", "out", "ddc", "in"),
        conn("ddc", "out", "lp_bb", "in"),
        conn("lp_bb", "out", "fm_demod", "in"),
        conn("fm_demod", "out", "decoder", "in"),
        conn("fm_demod", "out", "scope_rx", "in"),
    ];
    p
}

/// 案例「AM 调制（音频→已调信号）」：音频输入（或内置 440 Hz 测试音）→ AM 调幅 → 已调信号输出。
pub fn am_modulation() -> Project {
    let mut p = base("AM 调制（音频→已调信号）");
    p.nodes = vec![
        node("audio", "audio_input", "音频输入（声卡）", 30.0, 40.0, json!({ "gain_db": 0.0, "fs": 48000.0, "channels": 1 })),
        node("tone", "wave_gen", "正弦 440 Hz", 30.0, 220.0, json!({
            "waveform": "sine", "freq": 440.0, "amp": 0.35, "offset": 0.0, "phase": 0.0, "duty": 0.5,
            "format": "real", "fs": 48000.0, "channels": 1
        })),
        node("mix_in", "mixer", "音频混合", 330.0, 120.0, json!({
            "gain1": 0.0, "gain2": 0.0, "gain3": -60.0, "gain4": -60.0, "master_db": 0.0
        })),
        node("am_mod", "analog_modem", "AM 调幅 12 kHz", 640.0, 120.0, json!({
            "direction": "mod", "mode": "am", "carrier_hz": 12000.0, "mod_index": 0.85, "deviation_hz": 3000.0
        })),
        node("out", "device_output", "音频输出（已调信号）", 980.0, 60.0, json!({ "gain_db": -3.0 })),
        node("spec", "analyzer", "已调频谱", 980.0, 280.0, json!({ "mode": "spectrum", "fft_size": 2048 })),
    ];
    p.connections = vec![
        conn("audio", "out", "mix_in", "in1"),
        conn("tone", "out", "mix_in", "in2"),
        conn("mix_in", "out", "am_mod", "in"),
        conn("am_mod", "out", "out", "in"),
        conn("am_mod", "out", "spec", "in"),
    ];
    p
}

/// 案例「FM 调制（音频→已调信号）」：音频输入（或内置 440 Hz 测试音）→ FM 调频 → 已调信号输出。
pub fn fm_modulation() -> Project {
    let mut p = base("FM 调制（音频→已调信号）");
    p.nodes = vec![
        node("audio", "audio_input", "音频输入（声卡）", 30.0, 40.0, json!({ "gain_db": 0.0, "fs": 48000.0, "channels": 1 })),
        node("tone", "wave_gen", "正弦 440 Hz", 30.0, 220.0, json!({
            "waveform": "sine", "freq": 440.0, "amp": 0.35, "offset": 0.0, "phase": 0.0, "duty": 0.5,
            "format": "real", "fs": 48000.0, "channels": 1
        })),
        node("mix_in", "mixer", "音频混合", 330.0, 120.0, json!({
            "gain1": 0.0, "gain2": 0.0, "gain3": -60.0, "gain4": -60.0, "master_db": 0.0
        })),
        node("fm_mod", "analog_modem", "FM 调频 16 kHz", 640.0, 120.0, json!({
            "direction": "mod", "mode": "fm", "carrier_hz": 16000.0, "deviation_hz": 4000.0
        })),
        node("out", "device_output", "音频输出（已调信号）", 980.0, 60.0, json!({ "gain_db": -3.0 })),
        node("spec", "analyzer", "已调频谱", 980.0, 280.0, json!({ "mode": "spectrum", "fft_size": 2048 })),
    ];
    p.connections = vec![
        conn("audio", "out", "mix_in", "in1"),
        conn("tone", "out", "mix_in", "in2"),
        conn("mix_in", "out", "fm_mod", "in"),
        conn("fm_mod", "out", "out", "in"),
        conn("fm_mod", "out", "spec", "in"),
    ];
    p
}

/// 案例「AM 解调（已调信号→声音）」：内置 AM 已调信号 + 声卡已调信号输入 → 包络检波 → 声音输出。
pub fn am_demodulation() -> Project {
    let mut p = base("AM 解调（已调信号→声音）");
    p.nodes = vec![
        node("tone", "wave_gen", "音频 440 Hz", 20.0, 40.0, json!({
            "waveform": "sine", "freq": 440.0, "amp": 0.5, "offset": 0.0, "phase": 0.0, "duty": 0.5,
            "format": "real", "fs": 48000.0, "channels": 1
        })),
        node("am_tx", "analog_modem", "AM 调幅 12 kHz", 300.0, 40.0, json!({
            "direction": "mod", "mode": "am", "carrier_hz": 12000.0, "mod_index": 0.85
        })),
        node("noise", "noise", "信道噪声", 300.0, 230.0, json!({
            "dist": "gaussian", "color": "white", "level": 0.02, "seed": 42
        })),
        node("channel", "mixer", "已调信道", 600.0, 90.0, json!({
            "gain1": 0.0, "gain2": 0.0, "gain3": -60.0, "gain4": -60.0, "master_db": 0.0
        })),
        node("audio", "audio_input", "已调信号输入（声卡）", 600.0, 300.0, json!({ "gain_db": 0.0, "fs": 48000.0, "channels": 1 })),
        node("rx_in", "mixer", "接收机输入", 900.0, 110.0, json!({
            "gain1": 0.0, "gain2": 0.0, "gain3": -60.0, "gain4": -60.0, "master_db": 0.0
        })),
        node("am_demod", "analog_modem", "AM 包络检波", 1200.0, 110.0, json!({
            "direction": "demod", "mode": "am", "carrier_hz": 12000.0, "mod_index": 0.85, "bandwidth_hz": 5000.0
        })),
        node("lp", "iir", "检波低通 4.5 kHz", 1500.0, 110.0, json!({
            "type": "lowpass", "freq": 4500.0, "q": 0.707, "gain_db": 0.0, "stages": 2
        })),
        node("dc_block", "iir", "隔直流高通 20 Hz", 1780.0, 110.0, json!({
            "type": "highpass", "freq": 20.0, "q": 0.707, "gain_db": 0.0, "stages": 1
        })),
        node("spk", "device_output", "声音输出", 2080.0, 70.0, json!({ "gain_db": -3.0 })),
        node("scope", "analyzer", "解调声音波形", 2080.0, 280.0, json!({ "mode": "time", "time_points": 1024 })),
    ];
    p.connections = vec![
        conn("tone", "out", "am_tx", "in"),
        conn("am_tx", "out", "channel", "in1"),
        conn("noise", "out", "channel", "in2"),
        conn("channel", "out", "rx_in", "in1"),
        conn("audio", "out", "rx_in", "in2"),
        conn("rx_in", "out", "am_demod", "in"),
        conn("am_demod", "out", "lp", "in"),
        conn("lp", "out", "dc_block", "in"),
        conn("dc_block", "out", "spk", "in"),
        conn("dc_block", "out", "scope", "in"),
    ];
    p
}

/// 案例「FM 解调（已调信号→声音）」：内置 FM 已调信号 + 声卡已调信号输入 → NCO 下变频 + 鉴频 → 声音输出。
pub fn fm_demodulation() -> Project {
    let mut p = base("FM 解调（已调信号→声音）");
    p.nodes = vec![
        node("tone", "wave_gen", "音频 440 Hz", 20.0, 40.0, json!({
            "waveform": "sine", "freq": 440.0, "amp": 0.5, "offset": 0.0, "phase": 0.0, "duty": 0.5,
            "format": "real", "fs": 48000.0, "channels": 1
        })),
        node("fm_tx", "analog_modem", "FM 调频 16 kHz", 300.0, 40.0, json!({
            "direction": "mod", "mode": "fm", "carrier_hz": 16000.0, "deviation_hz": 4000.0
        })),
        node("noise", "noise", "信道噪声", 300.0, 230.0, json!({
            "dist": "gaussian", "color": "white", "level": 0.02, "seed": 42
        })),
        node("channel", "mixer", "已调信道", 600.0, 90.0, json!({
            "gain1": 0.0, "gain2": 0.0, "gain3": -60.0, "gain4": -60.0, "master_db": 0.0
        })),
        node("audio", "audio_input", "已调信号输入（声卡）", 600.0, 300.0, json!({ "gain_db": 0.0, "fs": 48000.0, "channels": 1 })),
        node("rx_in", "mixer", "接收机输入", 900.0, 110.0, json!({
            "gain1": 0.0, "gain2": 0.0, "gain3": -60.0, "gain4": -60.0, "master_db": 0.0
        })),
        node("ddc", "nco", "NCO 正交下变频", 1200.0, 110.0, json!({
            "freq_hz": 16000.0, "phase_deg": 0.0, "amp": 1.0, "mode": "complex"
        })),
        node("lp_bb", "iir", "基带低通 8 kHz", 1500.0, 110.0, json!({
            "type": "lowpass", "freq": 8000.0, "q": 0.707, "gain_db": 0.0, "stages": 2
        })),
        node("fm_demod", "analog_modem", "FM 鉴频", 1800.0, 110.0, json!({
            "direction": "demod", "mode": "fm", "carrier_hz": 16000.0, "deviation_hz": 4000.0, "bandwidth_hz": 8000.0
        })),
        node("lp_audio", "iir", "音频低通 4.5 kHz", 2080.0, 110.0, json!({
            "type": "lowpass", "freq": 4500.0, "q": 0.707, "gain_db": 0.0, "stages": 2
        })),
        node("spk", "device_output", "声音输出", 2360.0, 70.0, json!({ "gain_db": -3.0 })),
        node("scope", "analyzer", "解调声音波形", 2360.0, 280.0, json!({ "mode": "time", "time_points": 1024 })),
    ];
    p.connections = vec![
        conn("tone", "out", "fm_tx", "in"),
        conn("fm_tx", "out", "channel", "in1"),
        conn("noise", "out", "channel", "in2"),
        conn("channel", "out", "rx_in", "in1"),
        conn("audio", "out", "rx_in", "in2"),
        conn("rx_in", "out", "ddc", "in"),
        conn("ddc", "out", "lp_bb", "in"),
        conn("lp_bb", "out", "fm_demod", "in"),
        conn("fm_demod", "out", "lp_audio", "in"),
        conn("lp_audio", "out", "spk", "in"),
        conn("lp_audio", "out", "scope", "in"),
    ];
    p
}

/// 系统内部声音采集：通过 Windows WASAPI 环回捕获当前输出设备正在播放的混音，
/// 只做频谱 / 波形记录观测，不回接声卡输出以避免环回正反馈啸叫。
pub fn system_audio_capture() -> Project {
    let mut p = base("系统内部声音观测");
    p.nodes = vec![
        node(
            "sys_in",
            "system_audio_input",
            "系统内部声音输入",
            40.0,
            100.0,
            json!({ "gain_db": 0.0, "fs": 48000.0, "channels": 2 }),
        ),
        node("spec", "analyzer", "频谱观测", 390.0, 40.0, json!({ "mode": "spectrum" })),
        node(
            "rec",
            "recorder",
            "波形记录器",
            760.0,
            40.0,
            json!({ "record_rate": 8000.0, "capacity_s": 600.0, "fft_size": 1024, "wf_cols": 128 }),
        ),
    ];
    p.connections = vec![
        conn("sys_in", "out", "spec", "in"),
        conn("sys_in", "out", "rec", "in"),
    ];
    p
}

/// 五度图与音程检测：音程编辑器同步输出音程数据 → 五度图；
/// 另一路正弦信号经「最接近音程」实时检测基频 → 第二张五度图。
pub fn fifth_circle_demo() -> Project {
    let mut p = base("五度图与音程检测");
    let notes: Vec<serde_json::Value> = [69, 73, 76, 81, 76, 73, 71, 69]
        .iter()
        .enumerate()
        .map(|(i, &midi)| json!({ "start": i as f64 * 0.5, "dur": 0.5, "midi": midi }))
        .collect();
    p.nodes = vec![
        node(
            "gen",
            "wave_gen",
            "正弦 440 Hz",
            30.0,
            60.0,
            json!({
                "waveform": "sine", "freq": 440.0, "amp": 0.35, "offset": 0.0, "phase": 0.0, "duty": 0.5,
                "format": "real", "fs": 48000.0, "channels": 1
            }),
        ),
        node(
            "mel",
            "melody_editor",
            "音程编辑器",
            360.0,
            40.0,
            json!({
                "notes": notes, "base_midi": 69, "step_s": 0.25, "length_s": 4.0,
                "loop": true, "fade_ms": 8.0, "gain": 0.8
            }),
        ),
        node("out", "device_output", "声卡输出", 700.0, 40.0, json!({ "gain_db": -3.0 })),
        node(
            "f_editor",
            "fifth_circle",
            "五度图 · 乐谱",
            1040.0,
            40.0,
            json!({ "root_midi": 69, "decay": 0.985, "show_names": true, "persist": true, "link_mode": 2, "link_keep": 24 }),
        ),
        node(
            "gen2",
            "wave_gen",
            "正弦 659.25 Hz（E5）",
            30.0,
            420.0,
            json!({
                "waveform": "sine", "freq": 659.25, "amp": 0.35, "offset": 0.0, "phase": 0.0, "duty": 0.5,
                "format": "real", "fs": 48000.0, "channels": 1
            }),
        ),
        node(
            "det",
            "nearest_interval",
            "最接近音程",
            360.0,
            400.0,
            json!({
                "ref_midi": 69, "min_freq": 80.0, "max_freq": 1600.0,
                "threshold": 0.008, "yin_threshold": 0.18, "smooth": 0.6
            }),
        ),
        node(
            "f_det",
            "fifth_circle",
            "五度图 · 实时检测",
            700.0,
            440.0,
            json!({ "root_midi": 69, "decay": 0.985, "show_names": true, "persist": true, "link_mode": 1, "link_keep": 32 }),
        ),
    ];
    p.connections = vec![
        conn("gen", "out", "mel", "in"),
        conn("mel", "out", "out", "in"),
        conn("mel", "pitch", "f_editor", "in"),
        conn("gen2", "out", "det", "in"),
        conn("det", "out", "f_det", "in"),
    ];
    p
}

/// 音程缓存与乐谱反算：音程编辑器演奏乐谱 → YIN 最接近音程检测 → 音程缓存器记录音符序列 + 五度图变化连线。
/// 在「音程缓存器」窗口点「反算为乐谱」即可把检测出的音符写回音程编辑器。
pub fn interval_buffer_demo() -> Project {
    let mut p = base("音程缓存与乐谱反算");
    let notes: Vec<serde_json::Value> = [69, 73, 76, 81, 76, 73, 71, 69]
        .iter()
        .enumerate()
        .map(|(i, &midi)| json!({ "start": i as f64 * 0.5, "dur": 0.5, "midi": midi }))
        .collect();
    p.nodes = vec![
        node(
            "gen",
            "wave_gen",
            "正弦 440 Hz",
            30.0,
            60.0,
            json!({
                "waveform": "sine", "freq": 440.0, "amp": 0.35, "offset": 0.0, "phase": 0.0, "duty": 0.5,
                "format": "real", "fs": 48000.0, "channels": 1
            }),
        ),
        node(
            "mel",
            "melody_editor",
            "音程编辑器",
            340.0,
            40.0,
            json!({
                "notes": notes, "base_midi": 69, "step_s": 0.25, "length_s": 4.0,
                "loop": true, "fade_ms": 8.0, "gain": 0.8
            }),
        ),
        node("out", "device_output", "声卡输出", 680.0, 40.0, json!({ "gain_db": -3.0 })),
        node(
            "det",
            "nearest_interval",
            "最接近音程",
            680.0,
            360.0,
            json!({
                "ref_midi": 69, "min_freq": 80.0, "max_freq": 1600.0,
                "threshold": 0.008, "yin_threshold": 0.18, "smooth": 0.6
            }),
        ),
        node(
            "buf",
            "interval_buffer",
            "音程缓存器",
            1360.0,
            40.0,
            json!({ "min_conf": 0.35, "hold_ms": 120, "max_notes": 2048 }),
        ),
        node(
            "fifth",
            "fifth_circle",
            "五度图 · 变化连线",
            1010.0,
            40.0,
            json!({ "root_midi": 69, "decay": 0.985, "show_names": true, "persist": true, "link_mode": 2, "link_keep": 24 }),
        ),
    ];
    p.connections = vec![
        conn("gen", "out", "mel", "in"),
        conn("mel", "out", "out", "in"),
        conn("mel", "out", "det", "in"),
        conn("det", "out", "buf", "in"),
        conn("det", "out", "fifth", "in"),
    ];
    p
}

/// 示波器暂留叠加：含噪声正弦 → 同时送入「暂留叠加」与「仅最新」两台示波器对比。
/// 开启暂留后，每次采集的新波形与历史波形叠加，旧波形逐次变淡（深度与淡出系数可调）。
pub fn oscilloscope_demo() -> Project {
    let mut p = base("示波器暂留叠加");
    let scope_base = |persist: bool, depth: i64, fade: f64| {
        json!({
            "persist": persist, "depth": depth, "fade": fade,
            "time_ms": 20.0, "trigger": "rise", "level": 0.0,
            "hold_ms": 137, "v_range": 0.85
        })
    };
    p.nodes = vec![
        node(
            "gen",
            "wave_gen",
            "正弦 440 Hz",
            30.0,
            40.0,
            json!({
                "waveform": "sine", "freq": 440.0, "amp": 0.5, "offset": 0.0,
                "phase": 0.0, "duty": 0.5, "format": "real", "fs": 48000.0, "channels": 1
            }),
        ),
        node(
            "noise",
            "noise",
            "通道噪声",
            30.0,
            300.0,
            json!({ "dist": "uniform", "color": "white", "level": 0.10, "seed": 42, "format": "real", "fs": 48000.0, "channels": 1 }),
        ),
        node(
            "mix",
            "wave_combine",
            "相加合成",
            350.0,
            140.0,
            json!({ "mode": "sum", "gain1": 1.0, "gain2": 1.0, "master_db": 0.0, "limit_mode": "none" }),
        ),
        node("scope_p", "oscilloscope", "示波器 · 暂留叠加", 690.0, 40.0, scope_base(true, 8, 0.62)),
        node("scope_1", "oscilloscope", "示波器 · 仅最新", 690.0, 540.0, scope_base(false, 8, 0.62)),
    ];
    p.connections = vec![
        conn("gen", "out", "mix", "in1"),
        conn("noise", "out", "mix", "in2"),
        conn("mix", "out", "scope_p", "in"),
        conn("mix", "out", "scope_1", "in"),
    ];
    p
}

pub fn by_name(name: &str) -> Project {
    match name {
        "麦克风实时处理" | "mic" => mic_chain(),
        "系统内部声音观测" | "system_audio" => system_audio_capture(),
        "扫频观测" | "sweep" => sweep_chain(),
        "阿波罗通信混声" | "apollo" => apollo_comm_mix(),
        "16-QAM 星座观测" | "constellation" | "qam" => constellation_demo(),
        "眼图观测（QPSK / 16-QAM）" | "eye" | "eye_diagram" => eye_diagram_demo(),
        "AM 无线电图像传输" | "am_image" => am_radio_image(),
        "FM 无线电图像传输" | "fm_image" => fm_radio_image(),
        "AM 调制（音频→已调信号）" | "am_mod" => am_modulation(),
        "FM 调制（音频→已调信号）" | "fm_mod" => fm_modulation(),
        "AM 解调（已调信号→声音）" | "am_demod" => am_demodulation(),
        "FM 解调（已调信号→声音）" | "fm_demod" => fm_demodulation(),
        "五度图与音程检测" | "fifth" => fifth_circle_demo(),
        "音程缓存与乐谱反算" | "interval_buffer" => interval_buffer_demo(),
        "示波器暂留叠加" | "oscilloscope" | "scope" => oscilloscope_demo(),
        _ => audio_chain(),
    }
}

pub const PRESETS: [(&str, &str); 16] = [
    ("实时音频链", "audio"),
    ("麦克风实时处理", "mic"),
    ("系统内部声音观测", "system_audio"),
    ("扫频观测", "sweep"),
    ("阿波罗通信混声", "apollo"),
    ("16-QAM 星座观测", "constellation"),
    ("眼图观测（QPSK / 16-QAM）", "eye_diagram"),
    ("AM 无线电图像传输", "am_image"),
    ("FM 无线电图像传输", "fm_image"),
    ("AM 调制（音频→已调信号）", "am_mod"),
    ("FM 调制（音频→已调信号）", "fm_mod"),
    ("AM 解调（已调信号→声音）", "am_demod"),
    ("FM 解调（已调信号→声音）", "fm_demod"),
    ("五度图与音程检测", "fifth"),
    ("音程缓存与乐谱反算", "interval_buffer"),
    ("示波器暂留叠加", "oscilloscope"),
];

/// 新建工程时的空图（保留 48 kHz / 5 ms 默认设置）。
pub fn empty() -> Project {
    base("未命名工程")
}
