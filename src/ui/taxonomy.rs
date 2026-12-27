//! 节点目录的两级分类（用于右键「添加节点」菜单与左侧节点库）：
//! 一级大类：输入 / 合成器 / 多波形合成 / 滤波器 / 运算器 / 通用 / 音频 / 射频 / 输出 / 编辑器；每个大类下再分二级分类。
//! 同一个节点可以挂在多个二级分类中（例如波形发生器同时属于「输入/信号源」「音频/信号源与采集」「合成器/振荡器与波形」）。
//! 「合成器」「多波形合成」「滤波器」「运算器」大类直接用参数预设列出振荡器 / 相加·相乘·FFT合成 / 低通 / 高通 / 整流 / 取模等，
//! 创建出的仍是与工程预设一致的 `wave_gen` / `analog_modem` / `iir` / `nonlinear` / `routing` 等节点
//! （只是预填了枚举参数），保证「使用的节点」与「新建的节点」完全同一种节点。

use super::theme::*;
use egui::Color32;

/// 菜单 / 节点库中的一个可创建条目：直接指向目录节点，或带一个字符串参数预设。
pub struct MenuEntry {
    /// 目录节点类型（如 "iir" / "fir"）
    pub ty: &'static str,
    /// 卡片标题；空串表示使用目录节点名（如 "IIR 滤波器"）
    pub label: &'static str,
    /// 创建时写入的参数预设（枚举参数键与取值，如 ("type", "lowpass")）
    pub preset: Option<(&'static str, &'static str)>,
    /// 悬停说明；空串表示使用目录节点说明
    pub desc: &'static str,
}

/// 直接使用目录节点本身的条目。
const fn node(ty: &'static str) -> MenuEntry {
    MenuEntry { ty, label: "", preset: None, desc: "" }
}

/// 同一目录节点 + 参数预设的条目（如 IIR 节点预填 type=lowpass）。
const fn preset(
    ty: &'static str,
    label: &'static str,
    key: &'static str,
    val: &'static str,
    desc: &'static str,
) -> MenuEntry {
    MenuEntry { ty, label, preset: Some((key, val)), desc }
}

pub struct SubCat {
    pub label: &'static str,
    pub entries: &'static [MenuEntry],
}

pub struct TopGroup {
    pub id: &'static str,
    pub label: &'static str,
    pub color: Color32,
    /// 该大类下可创建的 Python 脚本类别（input / process / output），None 表示不提供脚本入口
    pub script_cat: Option<&'static str>,
    pub subcats: &'static [SubCat],
}

pub const TOP_GROUPS: &[TopGroup] = &[
    TopGroup {
        id: "input",
        label: "输入",
        color: BLUE,
        script_cat: Some("input"),
        subcats: &[
            SubCat {
                label: "文件与设备",
                entries: &[node("file_input"), node("audio_input"), node("system_audio_input")],
            },
            SubCat {
                label: "信号源",
                entries: &[node("wave_gen"), node("sweep_pulse"), node("noise"), node("hum_gen"), node("pulse_emitter"), node("qam_gen"), node("sstv_gen")],
            },
            SubCat { label: "控制源", entries: &[node("lfo"), node("envelope")] },
        ],
    },
    TopGroup {
        id: "synth",
        label: "合成器",
        color: SYNTH,
        script_cat: None,
        subcats: &[
            SubCat {
                label: "振荡器与波形",
                entries: &[
                    preset("wave_gen", "正弦振荡器", "waveform", "sine", "正弦波振荡器：频率 / 幅度 / 相位可调，与默认工程里的「正弦 440 Hz」是同一种 wave_gen 节点"),
                    preset("wave_gen", "方波振荡器", "waveform", "square", "方波振荡器：频率与幅度可调，占空比由脉冲波档控制"),
                    preset("wave_gen", "锯齿振荡器", "waveform", "saw", "锯齿波振荡器：谐波丰富，适合减法合成"),
                    preset("wave_gen", "三角波振荡器", "waveform", "triangle", "三角波振荡器：奇次谐波按平方衰减"),
                    preset("wave_gen", "脉冲振荡器", "waveform", "pulse", "脉冲波振荡器：占空比 / 频率可调"),
                    node("wave_gen"),
                    node("nco"),
                    node("noise"),
                    node("hum_gen"),
                    node("pulse_emitter"),
                    preset("pulse_emitter", "脉冲发射器 · 正半波", "half_wave", "positive", "脉冲发射器预置正半波：脉冲与间隔波均只保留正半周"),
                    preset("pulse_emitter", "脉冲发射器 · 负半波", "half_wave", "negative", "脉冲发射器预置负半波：脉冲与间隔波均只保留负半周"),
                ],
            },
            SubCat {
                label: "扫频与合成调制",
                entries: &[
                    preset("sweep_pulse", "线性扫频", "kind", "linear", "线性 Chirp：f0 → f1 匀速扫频"),
                    preset("sweep_pulse", "对数扫频", "kind", "log", "对数 Chirp：按指数规律扫频"),
                    preset("sweep_pulse", "冲激音源", "kind", "impulse", "冲激音源：用于脉冲响应与卷积测试"),
                    preset("sweep_pulse", "脉冲串", "kind", "pulse_train", "周期脉冲串音源"),
                    node("sweep_pulse"),
                    preset("analog_modem", "AM 合成器", "mode", "am", "幅度调制合成（AM）：载波 / 调制深度可调"),
                    preset("analog_modem", "FM 合成器", "mode", "fm", "频率调制合成（FM）：载波 / 频偏 / 调制指数可调"),
                    preset("analog_modem", "PM 合成器", "mode", "pm", "相位调制合成（PM）：载波 / 调制指数可调"),
                    node("analog_modem"),
                ],
            },
            SubCat {
                label: "包络与调制源",
                entries: &[
                    node("lfo"),
                    preset("lfo", "三角 LFO", "wave", "triangle", "三角波低频振荡器：调制滤波器或幅度"),
                    preset("lfo", "方波 LFO", "wave", "square", "方波低频振荡器：门控式周期调制"),
                    node("envelope"),
                ],
            },
            SubCat {
                label: "音色塑形与效果",
                entries: &[
                    preset("iir", "低通", "type", "lowpass", "减法合成低通（IIR）：截止频率 / Q 可调，与「滤波器」大类同一种节点"),
                    preset("iir", "高通", "type", "highpass", "减法合成高通（IIR），与「滤波器」大类同一种节点"),
                    node("mixer"),
                    node("saturation"),
                    node("nonlinear"),
                    node("delay"),
                    node("reverb"),
                    node("modulation"),
                ],
            },
        ],
    },
    TopGroup {
        id: "combine",
        label: "多波形合成",
        color: COMBINE,
        script_cat: None,
        subcats: &[
            SubCat {
                label: "算术与叠加",
                entries: &[
                    preset("wave_combine", "相加", "mode", "sum", "多路波形逐样点加权求和，输出一路波形"),
                    preset("wave_combine", "相乘", "mode", "product", "多路波形逐样点加权相乘（环形调制 / 波乘法），未连接的输入不参与"),
                    preset("wave_combine", "叠加", "mode", "overlay", "按「错时步进」把多路波形依次错开后加权叠加，适合分层叠加与回声合成"),
                    node("wave_combine"),
                ],
            },
            SubCat {
                label: "极值合成",
                entries: &[
                    preset("wave_combine", "最大值", "mode", "max", "逐样点取多路加权波形的最大值（包络峰值合成）"),
                    preset("wave_combine", "最小值", "mode", "min", "逐样点取多路加权波形的最小值"),
                ],
            },
            SubCat {
                label: "频域合成",
                entries: &[
                    preset("wave_combine", "FFT合成", "mode", "fft_synth", "各路先做 STFT，再按复数谱相加 / 逐 bin 幅度最大 / 幅度相加合成，WOLA 重建为一路波形"),
                ],
            },
        ],
    },
    TopGroup {
        id: "filter",
        label: "滤波器",
        color: ACCENT,
        script_cat: None,
        subcats: &[
            SubCat {
                label: "IIR · 双二阶节级联",
                entries: &[
                    preset("iir", "低通", "type", "lowpass", "IIR 低通：折点频率 / Q / 增益 / 级联级数可调，与默认工程里的「低通」是同一节点"),
                    preset("iir", "高通", "type", "highpass", "IIR 高通：滤掉直流与低频，常用于麦克风实时处理链"),
                    preset("iir", "带通", "type", "bandpass", "IIR 带通：只保留中心频率附近的一段频带"),
                    preset("iir", "陷波", "type", "notch", "IIR 陷波：窄带抑制指定频率（如工频干扰）"),
                    preset("iir", "峰值", "type", "peak", "IIR 峰值均衡：对中心频率做窄带提升或衰减"),
                    preset("iir", "低架", "type", "lowshelf", "IIR 低架：低频段整体提升或衰减"),
                    preset("iir", "高架", "type", "highshelf", "IIR 高架：高频段整体提升或衰减"),
                    node("iir"),
                ],
            },
            SubCat {
                label: "FIR · 线性相位",
                entries: &[
                    preset("fir", "低通", "type", "lowpass", "FIR 线性相位低通：窗函数法，抽头数 / 截止频率可调"),
                    preset("fir", "高通", "type", "highpass", "FIR 线性相位高通：窗函数法，抽头数 / 截止频率可调"),
                    preset("fir", "带通", "type", "bandpass", "FIR 线性相位带通：截止频率与带宽可调"),
                    preset("fir", "带阻", "type", "bandstop", "FIR 线性相位带阻：抑制带宽内频率"),
                    node("fir"),
                ],
            },
            SubCat {
                label: "均衡与谱滤波",
                entries: &[
                    node("graphic_eq"),
                    preset("spectral_shaper", "谱滤波 · 低通", "mode", "lowpass", "在 FFT 谱帧上施加低通幅相响应"),
                    preset("spectral_shaper", "谱滤波 · 高通", "mode", "highpass", "在 FFT 谱帧上施加高通幅相响应"),
                    preset("spectral_shaper", "谱滤波 · 带通", "mode", "bandpass", "在 FFT 谱帧上施加带通幅相响应"),
                    node("spectral_shaper"),
                    node("pulse_shaper"),
                ],
            },
        ],
    },
    TopGroup {
        id: "ops",
        label: "运算器",
        color: OP,
        script_cat: None,
        subcats: &[
            SubCat {
                label: "算术与增益",
                entries: &[node("gain_bias"), node("peak_norm"), node("mixer"), node("wave_combine"), node("delay")],
            },
            SubCat {
                label: "分量与路由",
                entries: &[
                    preset("routing", "通道复制", "mode", "copy", "复制输入通道（I/Q 或实流）"),
                    preset("routing", "交换通道", "mode", "swap", "交换前两路通道"),
                    preset("routing", "取单路", "mode", "extract", "从多路流中取出指定一路"),
                    preset("routing", "I/Q 分路", "mode", "split_iq", "把复数流拆成 I / Q 两路实流"),
                    preset("routing", "I/Q 合成", "mode", "merge_iq", "把 I / Q 两路实流合成复数流"),
                    preset("routing", "取实部", "mode", "take_real", "取复数流实部"),
                    preset("routing", "取虚部", "mode", "take_imag", "取复数流虚部"),
                    preset("routing", "取模", "mode", "magnitude", "取复数流幅度 |z|"),
                    preset("routing", "取相位", "mode", "phase", "取复数流相位 arg(z)"),
                    preset("routing", "共轭", "mode", "conjugate", "复数取共轭"),
                    node("routing"),
                ],
            },
            SubCat {
                label: "非线性与整流",
                entries: &[
                    preset("nonlinear", "软削波", "mode", "soft", "tanh 软削波：驱动 / 混合比可调"),
                    preset("nonlinear", "硬削波", "mode", "hard", "硬限幅削波"),
                    preset("nonlinear", "三次多项式", "mode", "poly", "三次多项式非线性"),
                    preset("nonlinear", "全波整流", "mode", "rect_full", "全波整流 |x|"),
                    preset("nonlinear", "半波整流", "mode", "rect_half", "半波整流 max(x, 0)"),
                    node("nonlinear"),
                    preset("saturation", "磁带饱和", "mode", "tape", "对称磁带饱和曲线"),
                    preset("saturation", "电子管饱和", "mode", "tube", "非对称电子管饱和曲线"),
                ],
            },
            SubCat {
                label: "频域与采样率",
                entries: &[
                    preset("fft", "FFT · 汉宁窗", "window", "hann", "FFT 加汉宁窗，帧长 / 重叠可调"),
                    preset("fft", "FFT · 海明窗", "window", "hamming", "FFT 加海明窗"),
                    preset("fft", "FFT · 布莱克曼窗", "window", "blackman", "FFT 加布莱克曼窗"),
                    preset("fft", "FFT · 矩形窗", "window", "rect", "FFT 加矩形窗"),
                    node("ifft"),
                    preset("rate_convert", "速率转换 · 线性", "quality", "linear", "线性插值重采样"),
                    preset("rate_convert", "速率转换 · sinc", "quality", "sinc", "sinc-16 高精度重采样"),
                    preset("spectral_shaper", "谱增益", "mode", "gain", "在谱帧上施加固定增益"),
                    node("spectral_shaper"),
                ],
            },
            SubCat {
                label: "测量与成形",
                entries: &[
                    preset("envelope", "峰值包络", "mode", "peak", "峰值包络跟随（起 / 落时间可调）"),
                    preset("envelope", "RMS 包络", "mode", "rms", "RMS 包络跟随"),
                    node("correlator"),
                    preset("pulse_shaper", "升余弦成形", "type", "raised_cosine", "升余弦脉冲成形滤波器"),
                    preset("pulse_shaper", "根升余弦成形", "type", "root_raised_cosine", "根升余弦脉冲成形滤波器"),
                    preset("pulse_shaper", "高斯成形", "type", "gaussian", "高斯脉冲成形滤波器"),
                    node("nearest_interval"),
                ],
            },
        ],
    },
    TopGroup {
        id: "general",
        label: "通用",
        color: PURPLE,
        script_cat: Some("process"),
        subcats: &[
            SubCat {
                label: "基础运算",
                entries: &[node("gain_bias"), node("peak_norm"), node("mixer"), node("wave_combine"), node("routing"), node("delay")],
            },
            SubCat {
                label: "滤波与频谱",
                entries: &[
                    node("iir"),
                    node("fir"),
                    node("fft"),
                    node("ifft"),
                    node("spectral_shaper"),
                    node("rate_convert"),
                ],
            },
            SubCat {
                label: "动态与非线性",
                entries: &[
                    node("nonlinear"),
                    node("compressor"),
                    node("limiter"),
                    node("gate"),
                    node("agc"),
                ],
            },
            SubCat {
                label: "控制与测量",
                entries: &[node("lfo"), node("envelope"), node("pulse_shaper"), node("correlator"), node("nearest_interval")],
            },
        ],
    },
    TopGroup {
        id: "audio",
        label: "音频",
        color: PINK,
        script_cat: None,
        subcats: &[
            SubCat {
                label: "信号源与采集",
                entries: &[node("wave_gen"), node("sweep_pulse"), node("noise"), node("hum_gen"), node("pulse_emitter"), node("audio_input"), node("system_audio_input")],
            },
            SubCat {
                label: "滤波与均衡",
                entries: &[node("iir"), node("fir"), node("graphic_eq"), node("rate_convert")],
            },
            SubCat {
                label: "动态处理",
                entries: &[
                    node("compressor"),
                    node("limiter"),
                    node("gate"),
                    node("agc"),
                    node("peak_norm"),
                    node("saturation"),
                ],
            },
            SubCat {
                label: "音效与空间",
                entries: &[
                    node("delay"),
                    node("reverb"),
                    node("modulation"),
                    node("saturation"),
                    node("nonlinear"),
                    preset("octave_shift", "升八度", "direction", "up", "保持时长不变将音高上移一个八度（频率 ×2）"),
                    preset("octave_shift", "降八度", "direction", "down", "保持时长不变将音高下移一个八度（频率 ÷2）"),
                ],
            },
            SubCat {
                label: "音高与音程",
                entries: &[
                    node("melody_editor"),
                    node("nearest_interval"),
                ],
            },
        ],
    },
    TopGroup {
        id: "rf",
        label: "射频",
        color: AMBER,
        script_cat: None,
        subcats: &[
            SubCat {
                label: "信号源",
                entries: &[node("sweep_pulse"), node("noise"), node("lfo")],
            },
            SubCat {
                label: "调制与解调",
                entries: &[node("analog_modem"), node("nco"), node("qam_gen"), node("sstv_gen"), node("radio_image_decoder")],
            },
            SubCat {
                label: "滤波与成形",
                entries: &[
                    node("fir"),
                    node("iir"),
                    node("pulse_shaper"),
                    node("spectral_shaper"),
                    node("rate_convert"),
                ],
            },
            SubCat {
                label: "相关与检测",
                entries: &[node("correlator"), node("envelope"), node("agc")],
            },
        ],
    },
    TopGroup {
        id: "output",
        label: "输出",
        color: GREEN,
        script_cat: Some("output"),
        subcats: &[
            SubCat {
                label: "设备与文件",
                entries: &[node("device_output"), node("file_output")],
            },
            SubCat {
                label: "分析与显示",
                entries: &[
                    node("analyzer"),
                    preset("analyzer", "星座图", "mode", "constellation", "I/Q 星座点云：接入复数流即可观察离散调制星座"),
                    preset("analyzer", "李萨如图形", "mode", "lissajous", "X/Y 相位轨迹：立体声取左右声道、复信号取 I/Q、单声道取延迟轨迹"),
                    preset("analyzer", "眼图", "mode", "eye", "按符号周期折叠叠加波形：观察噪声与码间干扰对眼图张开度的影响"),
                    node("recorder"),
                    node("spectrogram3d"),
                    node("fifth_circle"),
                    node("interval_buffer"),
                    node("oscilloscope"),
                ],
            },
        ],
    },
    TopGroup {
        id: "editor",
        label: "编辑器",
        color: EDITOR,
        script_cat: None,
        subcats: &[
            SubCat {
                label: "乐谱与序列",
                entries: &[node("melody_editor"), node("track_editor")],
            },
        ],
    },
];

/// 按 id 取一级大类（如 "filter" / "synth"）。
pub fn group(id: &str) -> Option<&'static TopGroup> {
    TOP_GROUPS.iter().find(|g| g.id == id)
}

/// 「多波形合成」大类。
pub fn combine_group() -> &'static TopGroup {
    group("combine").unwrap_or(&TOP_GROUPS[0])
}

/// 「滤波器」大类在 [`TOP_GROUPS`] 中的下标。
pub fn filter_group() -> &'static TopGroup {
    group("filter").unwrap_or(&TOP_GROUPS[0])
}

/// 「合成器」大类在 [`TOP_GROUPS`] 中的下标。
pub fn synth_group() -> &'static TopGroup {
    group("synth").unwrap_or(&TOP_GROUPS[0])
}

/// 「运算器」大类。
pub fn ops_group() -> &'static TopGroup {
    group("ops").unwrap_or(&TOP_GROUPS[0])
}

/// 「编辑器」大类。
pub fn editor_group() -> &'static TopGroup {
    group("editor").unwrap_or(&TOP_GROUPS[0])
}

pub fn top_color(id: &str) -> Color32 {
    TOP_GROUPS
        .iter()
        .find(|g| g.id == id)
        .map(|g| g.color)
        .unwrap_or(ACCENT)
}

/// Python 脚本卡片所属大类的颜色（用于目录卡片左侧色条/文字）。
pub fn script_group_color(script_cat: &str) -> Color32 {
    match script_cat {
        "input" => BLUE,
        "output" => GREEN,
        _ => PURPLE,
    }
}

pub fn script_label(script_cat: &str) -> &'static str {
    match script_cat {
        "input" => "Python 脚本 · 输入",
        "output" => "Python 脚本 · 输出",
        _ => "Python 脚本 · 处理",
    }
}
