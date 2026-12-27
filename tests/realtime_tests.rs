//! 实时引擎测试：图按调度片连续运行、遥测、输入环、文件录制、MP3 实时播放与引擎线程节拍。

use serde_json::{json, Value};
use sg_rt::engine::rt::{spawn_engine, GraphRt, Telemetry};
use sg_rt::engine::*;
use std::sync::atomic::AtomicU64;
use std::sync::Arc;
use std::time::{Duration, Instant};

fn node(id: &str, ty: &str, params: Value) -> Node {
    let mut map = serde_json::Map::new();
    if let Value::Object(o) = params {
        for (k, v) in o {
            map.insert(k, v);
        }
    }
    Node {
        id: id.into(),
        ty: ty.into(),
        name: None,
        x: 0.0,
        y: 0.0,
        bypassed: false,
        params: map,
        script: None,
    }
}

fn proj(name: &str, nodes: Vec<Node>, conns: &[(&str, &str, &str, &str)]) -> Project {
    let mut p = Project {
        format: Some("sg-rt-project".into()),
        version: Some(2),
        name: name.into(),
        settings: Settings::default(),
        nodes,
        connections: vec![],
        view: Value::Null,
    };
    for (a, ap, b, bp) in conns {
        p.connections.push(Connection {
            id: format!("c_{a}_{ap}_{b}_{bp}"),
            from: PortRef {
                node: (*a).into(),
                port: (*ap).into(),
            },
            to: PortRef {
                node: (*b).into(),
                port: (*bp).into(),
            },
        });
    }
    p
}

/// 全局输入环是进程单例；串行化会同时触碰它的测试，避免因并行读取导致音频输入测试抖动。
static AUDIO_BUS_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn left(mix: &[f32]) -> Vec<f32> {
    mix.iter().step_by(2).copied().collect()
}

fn rms(x: &[f32]) -> f64 {
    if x.is_empty() {
        return 0.0;
    }
    (x.iter().map(|&v| (v as f64) * (v as f64)).sum::<f64>() / x.len() as f64).sqrt()
}

fn est_freq(x: &[f32], rate: f64) -> f64 {
    let mut crossings = 0usize;
    let mut first: Option<usize> = None;
    let mut last: Option<usize> = None;
    for i in 1..x.len() {
        if x[i - 1] <= 0.0 && x[i] > 0.0 {
            if first.is_none() {
                first = Some(i);
            }
            last = Some(i);
            crossings += 1;
        }
    }
    match (first, last) {
        (Some(a), Some(b)) if b > a && crossings >= 2 => (crossings - 1) as f64 * rate / (b - a) as f64,
        _ => 0.0,
    }
}

fn sine_gain_out(project: &Project, slices: usize) -> (Vec<f32>, usize) {
    let mut g = GraphRt::build(project, &[], None).expect("graph should build");
    let mut out = Vec::new();
    let mut frames = 0;
    for _ in 0..slices {
        let (b, n) = g.step();
        out.extend_from_slice(&b);
        frames += n;
    }
    (out, frames)
}

#[test]
fn realtime_chain_generates_sine_with_gain() {
    let p = proj(
        "gain",
        vec![
            node(
                "gen",
                "wave_gen",
                json!({ "waveform": "sine", "freq": 1000.0, "amp": 0.5, "fs": 48000.0, "channels": 1 }),
            ),
            node("gain", "gain_bias", json!({ "gain_db": -6.0, "invert": false, "clamp": false })),
            node("out", "device_output", json!({ "gain_db": 0.0 })),
        ],
        &[("gen", "out", "gain", "in"), ("gain", "out", "out", "in")],
    );
    let mut g = GraphRt::build(&p, &[], None).expect("build");
    assert_eq!(g.sample_rate(), 48000.0);
    assert_eq!(g.slice_ms(), 5.0);
    let mut mix = Vec::new();
    let mut total = 0usize;
    for _ in 0..200 {
        let (b, n) = g.step();
        assert_eq!(n, 240, "5 ms at 48 kHz = 240 frames");
        assert_eq!(b.len(), 480, "stereo interleaved");
        mix.extend_from_slice(&b);
        total += n;
    }
    assert_eq!(total, 48000);
    let l = left(&mix);
    let r = rms(&l[2400..]); // 跳过起始 50 ms
    // 0.5 振幅正弦 × -6 dB 后峰值 0.2506，RMS = 峰值 / √2 ≈ 0.1772
    let expect = 0.5 * 0.501187 / 2f64.sqrt();
    assert!((r - expect as f64).abs() < 0.02, "rms {r} vs {expect}");
    let f = est_freq(&l[2400..], 48000.0);
    assert!((f - 1000.0).abs() < 12.0, "frequency {f}");
    // 遥测：增益节点 RMS ≈ -6 dB 相对 0.5 振幅（-15.05 dBFS）
    let mut tel = Telemetry::default();
    g.collect(&mut tel);
    let m = tel.meters.get("gain").expect("meter for gain");
    assert!((m.rms_db - (-6.0 - 9.03)).abs() < 0.6, "gain meter rms {}", m.rms_db);
    assert!(m.peak_db > -14.0 && m.peak_db < -11.5, "gain meter peak {}", m.peak_db);
    assert!(tel.meters.contains_key("out"));
}

#[test]
fn analyzer_telemetry_sees_real_time_tone() {
    let p = proj(
        "scope",
        vec![
            node(
                "gen",
                "wave_gen",
                json!({ "waveform": "sine", "freq": 1000.0, "amp": 0.5, "fs": 48000.0, "channels": 1 }),
            ),
            node("scope", "analyzer", json!({ "mode": "spectrum" })),
            node("out", "device_output", json!({ "gain_db": -3.0 })),
        ],
        &[("gen", "out", "out", "in"), ("gen", "out", "scope", "in")],
    );
    let mut g = GraphRt::build(&p, &[], None).expect("build");
    for _ in 0..100 {
        g.step();
    }
    let mut tel = Telemetry::default();
    g.collect(&mut tel);
    let a = tel.analyzers.get("scope").expect("analyzer telemetry");
    assert!(a.frames_seen >= 24000, "frames seen {}", a.frames_seen);
    assert_eq!(a.spectrum.len(), 256);
    assert!(!a.waveform.is_empty());
    assert!(!a.scope.is_empty(), "oscilloscope trace samples");
    assert_eq!(a.time.len(), 1024, "time-domain trace samples");
    assert_eq!(a.mel.len(), 48, "mel bands");
    assert!(!a.mel_rows.is_empty(), "mel history rows");
    assert_eq!(a.mel_rows[0].len(), 48);
    assert!(a.sample_rate > 0.0, "sample rate for axis scaling");
    assert!(a.mel.iter().any(|&v| v > -80.0), "mel energy should be visible: {:?}", a.mel);
    let (idx, max) = a
        .spectrum
        .iter()
        .enumerate()
        .fold((0usize, f32::NEG_INFINITY), |acc, (i, &v)| if v > acc.1 { (i, v) } else { acc });
    // 1000 Hz / 24000 Hz × 256 bins ≈ 10.7
    assert!((7..=15).contains(&idx), "peak bin {idx} (max {max} dB)");
    assert!(max > -40.0, "peak level {max} dB");
    assert!(tel.meters.contains_key("gen"));
}

#[test]
fn file_output_streams_wav_in_real_time() {
    let dir = std::env::temp_dir().join(format!("sg_rt_test_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let wav = dir.join("record.wav");
    let _ = std::fs::remove_file(&wav);
    let p = proj(
        "rec",
        vec![
            node(
                "gen",
                "wave_gen",
                json!({ "waveform": "sine", "freq": 440.0, "amp": 0.3, "fs": 48000.0, "channels": 1 }),
            ),
            node(
                "rec",
                "file_output",
                json!({ "path": wav.to_string_lossy(), "format": "wav", "bit_depth": "16" }),
            ),
        ],
        &[("gen", "out", "rec", "in")],
    );
    let mut g = GraphRt::build(&p, &[], Some(dir.clone())).expect("build");
    for _ in 0..40 {
        g.step();
    }
    let mut tel = Telemetry::default();
    g.finish(&mut tel);
    assert!(tel.output_paths.iter().any(|x| x.ends_with("record.wav")), "output paths {:?}", tel.output_paths);
    let mut reader = hound::WavReader::open(&wav).expect("wav written");
    let spec = reader.spec();
    assert_eq!(spec.channels, 1);
    assert_eq!(spec.sample_rate, 48000);
    let samples: Vec<f32> = reader
        .samples::<i16>()
        .map(|s| s.unwrap() as f32 / 32768.0)
        .collect();
    assert_eq!(samples.len(), 40 * 240, "0.2 s recorded = 9600 frames");
    assert!((rms(&samples) - 0.3 / 2f64.sqrt()).abs() < 0.02);
    assert!((est_freq(&samples, 48000.0) - 440.0).abs() < 6.0, "freq {}", est_freq(&samples, 48000.0));
    let _ = std::fs::remove_file(&wav);
    let _ = std::fs::remove_dir(&dir);
}

#[test]
fn audio_input_draws_from_ring_buffer() {
    let _guard = AUDIO_BUS_TEST_LOCK.lock().unwrap();
    // 模拟声卡采集回调：把 500 Hz / 0.5 振幅 / 48 kHz 单声道采样写进输入环
    let (mut producer, consumer) = rtrb::RingBuffer::<f32>::new(96000);
    for i in 0..48000usize {
        let x = (2.0 * std::f64::consts::PI * 500.0 * i as f64 / 48000.0).sin() as f32 * 0.5;
        let _ = producer.push(x);
    }
    sg_rt::bus::install_input(consumer, 48000.0, 1);
    let p = proj(
        "mic",
        vec![
            node("mic", "audio_input", json!({ "gain_db": 0.0, "fs": 48000.0, "channels": 1 })),
            node("out", "device_output", json!({ "gain_db": 0.0 })),
        ],
        &[("mic", "out", "out", "in")],
    );
    let mut g = GraphRt::build(&p, &[], None).expect("build");
    let mut mix = Vec::new();
    for _ in 0..40 {
        let (b, _) = g.step();
        mix.extend_from_slice(&b);
    }
    sg_rt::bus::clear_input();
    let l = left(&mix);
    let r = rms(&l[1200..]);
    assert!((r - 0.5 / 2f64.sqrt()).abs() < 0.02, "input rms {r}");
    let f = est_freq(&l[1200..], 48000.0);
    assert!((f - 500.0).abs() < 10.0, "input freq {f}");
    // 通道数为 1 的输入应同时送到左右声道
    let right = rms(&mix[1..]);
    assert!(right > 0.3, "right channel {right}");
}

#[test]
fn mp3_file_plays_in_real_time_and_is_resampled() {
    let mp3 = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join("tone_1k_44100_stereo.mp3");
    assert!(mp3.exists(), "fixture missing: {}", mp3.display());
    let p = proj(
        "mp3",
        vec![
            node(
                "file",
                "file_input",
                json!({ "path": mp3.to_string_lossy(), "format": "mp3", "fs": 48000.0, "channels": 1, "loop": true }),
            ),
            node("gain", "gain_bias", json!({ "gain_db": 0.0, "invert": false, "clamp": false })),
            node("out", "device_output", json!({ "gain_db": 0.0 })),
        ],
        &[("file", "out", "gain", "in"), ("gain", "out", "out", "in")],
    );
    let mut g = GraphRt::build(&p, &[], None).expect("mp3 build");
    let mut mix = Vec::new();
    let mut frames = 0usize;
    for _ in 0..60 {
        let (b, n) = g.step();
        mix.extend_from_slice(&b);
        frames += n;
    }
    assert_eq!(frames, 60 * 240);
    // 源文件 44.1 kHz / 立体声被重采样到 48 kHz 立体声输出
    let l = left(&mix);
    let seg = &l[4800..]; // 跳过前 0.1 s
    let r = rms(seg);
    assert!(r > 0.12, "mp3 rms too low: {r}");
    let f = est_freq(seg, 48000.0);
    assert!((f - 1000.0).abs() < 15.0, "mp3 frequency {f}");
}

#[test]
fn invalid_graph_reports_diagnostics() {
    let p = proj(
        "bad",
        vec![node(
            "file",
            "file_input",
            json!({ "path": "", "format": "wav", "fs": 48000.0, "channels": 1, "loop": false }),
        )],
        &[],
    );
    let err = GraphRt::build(&p, &[], None).err().expect("should fail");
    assert!(err.iter().any(|d| d.code == "file_missing"), "diagnostics: {err:?}");
    assert!((0..3).any(|i| err[i].message.contains("WAV")));
}

/// 连线断开再连通（以及遇到非法图）不应让信号源重置相位或“重新播放”：
/// 未变节点沿用处理器实例；断开的支路仍在后台运行，重连后接的是“当下”的信号；
/// 新图校验失败时保留旧图继续实时输出，只在遥测里报告诊断。
#[test]
fn hot_rebuild_keeps_sources_running_without_restart() {
    let fs = 48000.0f64;
    let freq = 440.0f64;
    let amp = 0.5f64;
    let mk = |conns: &[(&str, &str, &str, &str)]| {
        proj(
            "live",
            vec![
                node(
                    "gen",
                    "wave_gen",
                    json!({ "waveform": "sine", "freq": freq, "amp": amp, "fs": fs, "channels": 1 }),
                ),
                node("out", "device_output", json!({ "gain_db": 0.0 })),
            ],
            conns,
        )
    };
    let connected = mk(&[("gen", "out", "out", "in")]);
    let disconnected = mk(&[]);
    let expected = |frame: usize| -> f64 {
        amp * (2.0 * std::f64::consts::PI * freq * frame as f64 / fs).sin()
    };

    let mut g = GraphRt::build(&connected, &[], None).expect("build");
    let mut frames = 0usize;
    let (b1, n1) = g.step();
    assert_eq!(n1, 240);
    frames += n1;
    let l1 = left(&b1);
    assert!((l1[l1.len() - 1] as f64 - expected(frames - 1)).abs() < 1e-4);

    // 断开连线：信号源仍在后台连续推进
    let mut g2 = GraphRt::build_from(&disconnected, &[], None, &mut g).expect("rebuild disconnected");
    for _ in 0..2 {
        let (b, n) = g2.step();
        frames += n;
        assert!(
            left(&b).iter().all(|&x| x == 0.0),
            "disconnected output should be silent while sources keep running"
        );
    }

    // 重新连通：沿用 gen 处理器，相位接续到 frames（既不是从头播，也不是停在断开处）
    let mut g3 = GraphRt::build_from(&connected, &[], None, &mut g2).expect("reconnect");
    let (b3, n3) = g3.step();
    frames += n3;
    let l3 = left(&b3);
    assert!(
        (l3[0] as f64 - expected(frames - n3)).abs() < 1e-4,
        "first sample after reconnect {} should be {} (no restart/pause)",
        l3[0],
        expected(frames - n3)
    );
    assert!(
        (l3[1] as f64 - expected(frames - n3 + 1)).abs() < 1e-4,
        "second sample {} vs {}",
        l3[1],
        expected(frames - n3 + 1)
    );
    assert!(
        (l3[0] as f64 - expected(0)).abs() > 0.2,
        "must not restart from zero phase"
    );
    assert!(
        (l3[0] as f64 - expected(240)).abs() > 0.2,
        "must not freeze phase while disconnected"
    );

    // 非法新图：build_from 返回错误且不破坏旧图；旧图继续输出
    let bad = proj(
        "bad",
        vec![node(
            "file",
            "file_input",
            json!({ "path": "", "format": "mp3", "fs": fs, "channels": 1 }),
        )],
        &[],
    );
    match GraphRt::build_from(&bad, &[], None, &mut g3) {
        Ok(_) => panic!("invalid graph should not build"),
        Err(diags) => assert!(diags.iter().any(|d| d.code == "file_missing"), "diags {diags:?}"),
    }
    let (b4, _) = g3.step();
    let l4 = left(&b4);
    assert!(
        (l4[0] as f64 - expected(frames)).abs() < 1e-4,
        "old graph keeps playing through invalid rebuild: {} vs {}",
        l4[0],
        expected(frames)
    );
}

#[test]
fn engine_thread_runs_paced_and_rebuilds() {
    let p = proj(
        "rt",
        vec![
            node(
                "gen",
                "wave_gen",
                json!({ "waveform": "sine", "freq": 440.0, "amp": 0.3, "fs": 48000.0, "channels": 1 }),
            ),
            node("out", "device_output", json!({ "gain_db": 0.0 })),
        ],
        &[("gen", "out", "out", "in")],
    );
    let underruns = Arc::new(AtomicU64::new(0));
    let h = spawn_engine(p.clone(), vec![], None, None, underruns, 0.0, "test null device".into(), false);
    std::thread::sleep(Duration::from_millis(500));
    let t1 = h.telemetry.lock().unwrap().clone();
    assert!(t1.running, "engine should run");
    assert_eq!(t1.sample_rate, 48000.0);
    assert!(t1.frames > 48000 * 4 / 10, "paced in real time, got {} frames in 0.5 s", t1.frames);
    assert!(t1.frames < 48000 * 7 / 10, "must not free-run: {} frames", t1.frames);
    assert!(t1.meters.contains_key("gen"), "meters present");
    assert_eq!(t1.status, "空设备时钟运行中（无声卡，输出静音）");

    // 热重建为带错误的图：引擎应继续运行并在遥测中报告诊断
    let bad = proj(
        "bad",
        vec![node(
            "file",
            "file_input",
            json!({ "path": "", "format": "mp3", "fs": 48000.0, "channels": 1, "loop": false }),
        )],
        &[],
    );
    h.rebuild(bad, vec![], None);
    std::thread::sleep(Duration::from_millis(250));
    let t2 = h.telemetry.lock().unwrap().clone();
    assert!(t2.running, "engine keeps running after rebuild to bad graph");
    assert!(t2.status.contains("错误"), "status: {}", t2.status);
    assert!(t2.diagnostics.iter().any(|d| d.code == "file_missing"), "diagnostics {:?}", t2.diagnostics);
    assert!(t2.frames > t1.frames, "frames keep advancing");

    // 再重建回正常图
    h.rebuild(p, vec![], None);
    std::thread::sleep(Duration::from_millis(250));
    let t3 = h.telemetry.lock().unwrap().clone();
    assert!(t3.diagnostics.is_empty(), "diagnostics cleared: {:?}", t3.diagnostics);
    assert!(t3.meters.contains_key("gen"));
    assert!(t3.frames > t2.frames);

    let start = Instant::now();
    let tel = h.telemetry.clone();
    h.shutdown();
    assert!(start.elapsed() < Duration::from_secs(2), "shutdown should be prompt");
    let t4 = tel.lock().unwrap().clone();
    assert!(!t4.running);
    assert_eq!(t4.status, "已停止");
}

/// 暂停 / 继续：暂停时引擎保留图状态（不再 step、不丢电表），继续后从暂停处接着推进。
#[test]
fn engine_pause_freezes_state_and_resume_continues() {
    let p = proj(
        "pause",
        vec![
            node(
                "gen",
                "wave_gen",
                json!({ "waveform": "sine", "freq": 440.0, "amp": 0.3, "fs": 48000.0, "channels": 1 }),
            ),
            node("out", "device_output", json!({ "gain_db": 0.0 })),
        ],
        &[("gen", "out", "out", "in")],
    );
    let underruns = Arc::new(AtomicU64::new(0));
    let h = spawn_engine(p, vec![], None, None, underruns, 0.0, "test null device".into(), false);
    std::thread::sleep(Duration::from_millis(350));
    let t1 = h.telemetry.lock().unwrap().clone();
    assert!(t1.frames > 0, "engine should have produced frames before pause");
    assert!(!h.is_paused());

    // 暂停：状态冻结，帧数 / 片数不再增长，电表保持最后一帧
    h.set_paused(true);
    assert!(h.is_paused());
    std::thread::sleep(Duration::from_millis(260));
    let t2 = h.telemetry.lock().unwrap().clone();
    assert_eq!(t2.status, "已暂停");
    assert!(t2.meters.contains_key("gen"), "meters kept while paused");
    let frozen_frames = t2.frames;
    let frozen_slices = t2.slices;
    assert!(frozen_frames >= t1.frames);
    std::thread::sleep(Duration::from_millis(260));
    let t3 = h.telemetry.lock().unwrap().clone();
    assert_eq!(t3.frames, frozen_frames, "paused engine must not advance frames");
    assert_eq!(t3.slices, frozen_slices, "paused engine must not step graph");
    assert_eq!(t3.status, "已暂停");
    assert!(t3.meters.contains_key("gen"), "meters still kept while paused");

    // 继续：从暂停处接着推进（帧计数从冻结值继续增长，不从头开始）
    h.set_paused(false);
    std::thread::sleep(Duration::from_millis(320));
    let t4 = h.telemetry.lock().unwrap().clone();
    assert!(t4.frames > frozen_frames + 48000 / 10, "resumed frames {} vs frozen {}", t4.frames, frozen_frames);
    assert!(t4.slices > frozen_slices);
    assert_ne!(t4.status, "已暂停");
    assert!(t4.frames < frozen_frames + 48000, "resume continues from paused position rather than restarting");

    h.shutdown();
}

/// 暂停态复位：新引擎从起点即以暂停态启动，不推进任何采样；继续后才从起点播放。
#[test]
fn engine_reset_while_paused_starts_paused_at_zero() {
    let p = proj(
        "reset_paused",
        vec![
            node(
                "gen",
                "wave_gen",
                json!({ "waveform": "sine", "freq": 440.0, "amp": 0.3, "fs": 48000.0, "channels": 1 }),
            ),
            node("out", "device_output", json!({ "gain_db": 0.0 })),
        ],
        &[("gen", "out", "out", "in")],
    );
    let underruns = Arc::new(AtomicU64::new(0));
    let h = spawn_engine(p, vec![], None, None, underruns, 0.0, "test null device".into(), true);
    assert!(h.is_paused(), "reset while paused must keep paused state");
    std::thread::sleep(Duration::from_millis(260));
    let t = h.telemetry.lock().unwrap().clone();
    assert_eq!(t.frames, 0, "paused reset must not advance from zero");
    assert_eq!(t.slices, 0, "paused reset must not step graph");
    assert_eq!(t.status, "已暂停");

    h.set_paused(false);
    std::thread::sleep(Duration::from_millis(260));
    let t2 = h.telemetry.lock().unwrap().clone();
    assert!(t2.frames > 48000 / 10, "resume after paused reset should play from start");
    h.shutdown();
}

#[test]
fn preset_audio_chain_builds_and_runs() {
    let p = sg_rt::ui::presets::audio_chain();
    let (mix, frames) = sine_gain_out(&p, 60);
    assert_eq!(frames, 60 * 240);
    let l = left(&mix);
    let seg = &l[2400..];
    assert!(rms(seg) > 0.05, "preset output rms {}", rms(seg));
    assert!((est_freq(seg, 48000.0) - 440.0).abs() < 8.0);
}

/// 需要本机 Python 3 + NumPy；默认跳过，运行 `cargo test -- --ignored` 验证。
#[test]
#[ignore]
fn script_node_compiles_trusts_and_runs_in_realtime_graph() {
    let src = sg_rt::ui::app::script_template("process");
    let res = sg_rt::scripting::compile_script(src, "process", "");
    assert!(res.get("ok").and_then(|v| v.as_bool()).unwrap_or(false), "compile failed: {res}");
    let hash = sg_rt::scripting::sha256_hex(src);
    let p = proj(
        "script",
        vec![
            node(
                "gen",
                "wave_gen",
                json!({ "waveform": "sine", "freq": 200.0, "amp": 0.5, "fs": 48000.0, "channels": 1 }),
            ),
            Node {
                id: "py".into(),
                ty: "script".into(),
                name: Some("soft_clip".into()),
                x: 0.0,
                y: 0.0,
                bypassed: false,
                params: serde_json::Map::new(),
                script: Some(ScriptDef {
                    source: src.into(),
                    entry: res.get("entry").and_then(|v| v.as_str()).map(|s| s.to_string()),
                    contract: Some(res.clone()),
                    buffer_slices: None,
                    var_init: serde_json::Map::new(),
                }),
            },
            node("out", "device_output", json!({ "gain_db": 0.0 })),
        ],
        &[("gen", "out", "py", "x"), ("py", "out", "out", "in")],
    );
    // 未信任：不执行脚本，输出静音并给出警告
    let mut g = GraphRt::build(&p, &[hash.clone()], None).expect("build with trust");
    let mut mix = Vec::new();
    for _ in 0..30 {
        let (b, _) = g.step();
        mix.extend_from_slice(&b);
    }
    let l = left(&mix);
    assert!(rms(&l[2400..]) > 0.2, "script output should pass audio, rms {}", rms(&l[2400..]));
    let mut tel = Telemetry::default();
    g.collect(&mut tel);
    assert!(tel.variables.get("py").map(|v| v.contains_key("meter")).unwrap_or(false), "variables {:?}", tel.variables);
}

/// 参数调制：LFO 控制输出接到 gain_bias 的 `mod:gain_db` 控制端口，
/// 增益在基准值附近随 LFO 实时变化（输出幅度随之起伏）。
#[test]
fn control_signal_modulates_node_parameter_in_realtime() {
    let p = proj(
        "mod",
        vec![
            node(
                "gen",
                "wave_gen",
                json!({ "waveform": "sine", "freq": 1000.0, "amp": 0.5, "fs": 48000.0, "channels": 1 }),
            ),
            node("gain", "gain_bias", json!({ "gain_db": -18.0, "bias": 0.0, "invert": false, "clamp": false })),
            node("lfo", "lfo", json!({ "wave": "sine", "freq": 2.0, "depth": 12.0, "offset": 0.0, "phase": 0.0 })),
            node("out", "device_output", json!({ "gain_db": 0.0 })),
        ],
        &[
            ("gen", "out", "gain", "in"),
            ("gain", "out", "out", "in"),
            ("lfo", "out", "gain", "mod:gain_db"),
        ],
    );
    let analysis = sg_rt::engine::compile::analyze(&p);
    assert!(analysis.ok, "graph with mod connection should compile: {:?}", analysis.diagnostics);
    let mut g = GraphRt::build(&p, &[], None).expect("build");
    let mut slice_rms: Vec<f64> = Vec::new();
    for _ in 0..200 {
        let (mix, _) = g.step();
        let l = left(&mix);
        slice_rms.push(rms(&l));
    }
    // 2 Hz LFO 在 1 秒（200 片 × 5 ms）里至少经历一个完整周期：增益在 -18±12 dB 间摆动
    let hi = slice_rms.iter().cloned().fold(0.0f64, f64::max);
    let lo = slice_rms.iter().cloned().fold(f64::INFINITY, f64::min);
    assert!(hi > 0.1, "loud portion rms {hi}");
    assert!(hi - lo > 0.08, "modulated level should swing: lo {lo} hi {hi}");

    // 断开调制线后增益回到基准 -18 dB（幅度显著低于峰值段），且处理器被热重建沿用/复位
    let p2 = proj(
        "mod-off",
        vec![
            node(
                "gen",
                "wave_gen",
                json!({ "waveform": "sine", "freq": 1000.0, "amp": 0.5, "fs": 48000.0, "channels": 1 }),
            ),
            node("gain", "gain_bias", json!({ "gain_db": -18.0, "bias": 0.0, "invert": false, "clamp": false })),
            node("lfo", "lfo", json!({ "wave": "sine", "freq": 2.0, "depth": 12.0, "offset": 0.0, "phase": 0.0 })),
            node("out", "device_output", json!({ "gain_db": 0.0 })),
        ],
        &[("gen", "out", "gain", "in"), ("gain", "out", "out", "in")],
    );
    let mut g2 = GraphRt::build_from(&p2, &[], None, &mut g).expect("rebuild without mod");
    let mut level = 0.0f64;
    for _ in 0..20 {
        let (mix, _) = g2.step();
        level = rms(&left(&mix));
    }
    // 基准 -18 dB：0.5/√2 × 10^(-18/20) ≈ 0.0444
    assert!((level - 0.0444).abs() < 0.012, "base gain restored, rms {level}");
}

/// 频域输出（分析仪）是输出类汇点：无需声卡输出节点，节点内实时产出时域图与梅尔频谱数据。
#[test]
fn analyzer_is_output_sink_with_mel_and_time_charts() {
    let p = proj(
        "sink",
        vec![
            node(
                "gen",
                "wave_gen",
                json!({ "waveform": "sine", "freq": 1000.0, "amp": 0.4, "fs": 48000.0, "channels": 1 }),
            ),
            node("scope", "analyzer", json!({ "mode": "mel" })),
        ],
        &[("gen", "out", "scope", "in")],
    );
    let a = sg_rt::engine::compile::analyze(&p);
    assert!(a.ok, "analyzer as sink should compile: {:?}", a.diagnostics);
    assert!(a.sinks.contains(&"scope".to_string()), "analyzer must be a sink");
    let mut g = GraphRt::build(&p, &[], None).expect("build");
    for _ in 0..80 {
        let (mix, _) = g.step();
        assert!(mix.iter().all(|v| *v == 0.0), "no device output: mix is silent");
    }
    let mut tel = Telemetry::default();
    g.collect(&mut tel);
    let d = tel.analyzers.get("scope").expect("analyzer data");
    assert_eq!(d.mode, "mel");
    assert_eq!(d.time.len(), 1024, "time-domain trace");
    assert!(d.time.iter().any(|v| v.abs() > 0.1), "time trace should carry signal");
    assert_eq!(d.mel.len(), 48);
    assert!(d.mel_rows.len() >= 2, "mel spectrogram history: {}", d.mel_rows.len());
    assert!(d.mel.iter().any(|v| *v > -70.0), "mel energy present: {:?}", d.mel);
    // 输出类节点无输出端口（分析仪只有输入 in）
    assert!(sg_rt::engine::catalog::node_def("analyzer").map(|n| n.outputs.is_empty() && n.category == "output").unwrap_or(false));
}

/// 分析仪各图表采样参数可调：FFT 点数 / 频谱分桶 / 示波与时域样点 / 梅尔频带与行数 / 瀑布频点与行数 / 星座点数。
#[test]
fn analyzer_sampling_params_are_configurable_per_chart() {
    let p = proj(
        "sink-sampling",
        vec![
            node(
                "gen",
                "wave_gen",
                json!({ "waveform": "sine", "freq": 1000.0, "amp": 0.4, "fs": 48000.0, "channels": 1 }),
            ),
            node(
                "scope",
                "analyzer",
                json!({
                    "mode": "waterfall",
                    "fft_size": 1024,
                    "spec_bins": 64,
                    "scope_points": 512,
                    "time_points": 256,
                    "mel_bands": 24,
                    "mel_rows": 12,
                    "wf_cols": 64,
                    "wf_rows": 10,
                    "const_points": 512
                }),
            ),
        ],
        &[("gen", "out", "scope", "in")],
    );
    let mut g = GraphRt::build(&p, &[], None).expect("build");
    for _ in 0..100 {
        g.step();
    }
    let mut tel = Telemetry::default();
    g.collect(&mut tel);
    let d = tel.analyzers.get("scope").expect("analyzer data");
    assert_eq!(d.spectrum.len(), 64, "custom spectrum bins");
    assert_eq!(d.spectrum_fine.len(), 512, "fft_size/2 fine bins");
    assert_eq!(d.scope.len(), 512, "custom scope points");
    assert_eq!(d.time.len(), 256, "custom time points");
    assert_eq!(d.mel.len(), 24, "custom mel bands");
    assert!(!d.mel_rows.is_empty() && d.mel_rows.len() <= 12, "custom mel rows: {}", d.mel_rows.len());
    assert_eq!(d.mel_rows[0].len(), 24);
    assert!(!d.waterfall.is_empty() && d.waterfall.len() <= 10, "custom waterfall rows: {}", d.waterfall.len());
    assert_eq!(d.waterfall[0].len(), 64, "custom waterfall cols");
    assert!(d.constellation.len() <= 512, "custom constellation points: {}", d.constellation.len());
    assert!((d.history_hop_ms - (1024.0 / 4.0 / 48000.0 * 1000.0)).abs() < 0.05, "hop {}", d.history_hop_ms);
}

/// 右键「滤波器」大类：直接列出低通 / 高通等预设，且创建出的仍是与工程预设同一种 iir / fir 节点；
/// 预设工程里的节点与新建节点一样使用动态标题，参数变化后标题同步更新。
#[test]
fn filter_menu_presets_cover_lowpass_highpass_with_same_nodes() {
    use sg_rt::ui::canvas_ui::builtin_node_title;
    use sg_rt::ui::taxonomy::TOP_GROUPS;

    // 一级大类包含「滤波器」，紧跟在「输入」之后
    let fg = TOP_GROUPS
        .iter()
        .find(|g| g.id == "filter")
        .expect("右键添加菜单应有「滤波器」大类");
    assert_eq!(fg.label, "滤波器");

    // IIR 与 FIR 都能直接找到 低通 / 高通，且只是已有节点的参数预设（type=lowpass/highpass）
    for (ty, kind, label) in [
        ("iir", "lowpass", "低通"),
        ("iir", "highpass", "高通"),
        ("fir", "lowpass", "低通"),
        ("fir", "highpass", "高通"),
        ("iir", "bandpass", "带通"),
        ("iir", "notch", "陷波"),
        ("fir", "bandstop", "带阻"),
    ] {
        let e = fg
            .subcats
            .iter()
            .flat_map(|s| s.entries.iter())
            .find(|e| e.ty == ty && e.preset == Some(("type", kind)))
            .unwrap_or_else(|| panic!("滤波器大类缺少 {ty} {kind} 预设"));
        assert_eq!(e.label, label);

        // 预设的键与取值必须与目录参数一致，保证创建出的参数合法
        let def = catalog::node_def(ty).expect("catalog node");
        let p = def.params.iter().find(|p| p.key == "type").expect("type param");
        let opts = p.options.as_ref().expect("enum options");
        assert!(opts.iter().any(|v| v.as_str() == Some(kind)), "{ty}.type 缺少选项 {kind}");
    }

    // 动态标题：与预设工程初始名一致，但参数变化后同步更新（预设节点不再写死静态名）
    let title_of = |ty: &str, p: Value| {
        let params = match p {
            Value::Object(o) => o,
            _ => serde_json::Map::new(),
        };
        let n = Node {
            id: "t".into(),
            ty: ty.into(),
            name: None,
            x: 0.0,
            y: 0.0,
            bypassed: false,
            params,
            script: None,
        };
        builtin_node_title(&n).unwrap_or_default()
    };
    assert_eq!(title_of("wave_gen", json!({"waveform":"sine","freq":440.0})), "正弦 440 Hz");
    assert_eq!(title_of("iir", json!({"type":"lowpass","freq":1800.0})), "低通 1.8 kHz");
    assert_eq!(title_of("iir", json!({"type":"highpass","freq":90.0})), "高通 90 Hz");
    assert_eq!(title_of("fir", json!({"type":"lowpass","cutoff":5000.0})), "低通 5 kHz");
    assert_eq!(title_of("gain_bias", json!({"gain_db":-6.0,"bias":0.0})), "增益 -6 dB");
    // 参数被拖到很大 / 很小时，标题实时跟着变（不再出现「低通 1.8 kHz」却写着 9 MHz 的错配）
    assert_eq!(title_of("iir", json!({"type":"lowpass","freq":9000000.0})), "低通 9 MHz");
    assert_eq!(title_of("gain_bias", json!({"gain_db":-68.0,"bias":0.0})), "增益 -68 dB");

    // 预设工程里的节点与右键新建的节点一样没有静态 name，标题完全由参数生成
    for preset in [
        sg_rt::ui::presets::audio_chain(),
        sg_rt::ui::presets::mic_chain(),
        sg_rt::ui::presets::sweep_chain(),
    ] {
        for n in &preset.nodes {
            assert!(n.name.is_none(), "预设节点 {} 不应写死静态名称", n.id);
            assert!(!builtin_node_title(n).unwrap_or_default().is_empty(), "节点 {} 缺少动态标题", n.id);
        }
    }
}

/// 右键「合成器」大类：振荡器 / 扫频 / AM·FM·PM 合成 / LFO / 包络 / 音色塑形全部复用现有目录节点，
/// 仅预填合法枚举参数，创建出的与工程预设、其它分类里的节点完全同一种类型。
#[test]
fn synth_category_presets_use_existing_nodes() {
    use sg_rt::ui::canvas_ui::builtin_node_title;
    use sg_rt::ui::taxonomy::TOP_GROUPS;

    let pos = TOP_GROUPS.iter().position(|g| g.id == "synth").expect("应有「合成器」大类");
    let sg = &TOP_GROUPS[pos];
    assert_eq!(sg.label, "合成器");
    // 位于「输入」之后、「滤波器」之前
    assert_eq!(TOP_GROUPS[pos - 1].id, "input");
    assert_eq!(TOP_GROUPS[pos + 1].id, "combine");
    assert!(sg.subcats.len() >= 4);

    // 所有条目都指向真实目录节点，且预设的枚举键/值合法
    let mut count = 0;
    for sub in sg.subcats {
        assert!(!sub.entries.is_empty(), "空二级分类 {}", sub.label);
        for e in sub.entries {
            let def = catalog::node_def(e.ty).unwrap_or_else(|| panic!("未知节点类型 {}", e.ty));
            if let Some((key, val)) = e.preset {
                assert!(!e.label.is_empty(), "{}.{} 预设缺少卡片标题", e.ty, val);
                let p = def.params.iter().find(|p| p.key == key).unwrap_or_else(|| panic!("{} 缺少参数 {}", e.ty, key));
                assert_eq!(p.r#type, "enum", "{}.{} 应为枚举参数", e.ty, key);
                let opts = p.options.as_ref().expect("enum options");
                assert!(opts.iter().any(|v| v.as_str() == Some(val)), "{}.{} 缺少选项 {}", e.ty, key, val);
            }
            count += 1;
        }
    }
    assert!(count >= 20, "合成器分类条目过少：{count}");

    // 典型合成器预设可直接命中
    for (ty, key, val, label) in [
        ("wave_gen", "waveform", "sine", "正弦振荡器"),
        ("wave_gen", "waveform", "saw", "锯齿振荡器"),
        ("sweep_pulse", "kind", "linear", "线性扫频"),
        ("analog_modem", "mode", "fm", "FM 合成器"),
        ("lfo", "wave", "triangle", "三角 LFO"),
        ("iir", "type", "lowpass", "低通"),
    ] {
        assert!(
            sg.subcats.iter().flat_map(|s| s.entries.iter()).any(|e| {
                e.ty == ty && e.preset == Some((key, val)) && e.label == label
            }),
            "合成器大类缺少 {label}（{ty}.{key}={val}）"
        );
    }

    // 预设创建后使用动态标题，与默认工程节点完全同一套行为
    let title_of = |ty: &str, p: Value| {
        let params = match p { Value::Object(o) => o, _ => serde_json::Map::new() };
        let n = Node {
            id: "s".into(), ty: ty.into(), name: None, x: 0.0, y: 0.0, bypassed: false, params, script: None,
        };
        builtin_node_title(&n).unwrap_or_default()
    };
    assert_eq!(title_of("wave_gen", json!({"waveform": "saw", "freq": 440.0})), "锯齿 440 Hz");
    assert_eq!(title_of("analog_modem", json!({"direction": "mod", "mode": "fm"})), "调制 FM");
}

/// 右键「运算器」大类：增益 / 分量路由 / 非线性整流 / FFT 加窗 / 重采样 / 包络与成形全部复用现有目录节点，
/// 仅预填合法枚举参数，创建出的与其它分类、工程预设完全同一种类型。
#[test]
fn ops_category_presets_use_existing_nodes() {
    use sg_rt::ui::canvas_ui::builtin_node_title;
    use sg_rt::ui::taxonomy::TOP_GROUPS;

    let pos = TOP_GROUPS.iter().position(|g| g.id == "ops").expect("应有「运算器」大类");
    let og = &TOP_GROUPS[pos];
    assert_eq!(og.label, "运算器");
    assert_eq!(TOP_GROUPS[pos - 1].id, "filter");
    assert_eq!(TOP_GROUPS[pos + 1].id, "general");
    assert!(og.subcats.len() >= 5);

    let mut count = 0;
    for sub in og.subcats {
        assert!(!sub.entries.is_empty(), "空二级分类 {}", sub.label);
        for e in sub.entries {
            let def = catalog::node_def(e.ty).unwrap_or_else(|| panic!("未知节点类型 {}", e.ty));
            if let Some((key, val)) = e.preset {
                assert!(!e.label.is_empty(), "{}.{} 预设缺少卡片标题", e.ty, val);
                let p = def.params.iter().find(|p| p.key == key).unwrap_or_else(|| panic!("{} 缺少参数 {}", e.ty, key));
                assert_eq!(p.r#type, "enum", "{}.{} 应为枚举参数", e.ty, key);
                let opts = p.options.as_ref().expect("enum options");
                assert!(opts.iter().any(|v| v.as_str() == Some(val)), "{}.{} 缺少选项 {}", e.ty, key, val);
            }
            count += 1;
        }
    }
    assert!(count >= 25, "运算器分类条目过少：{count}");

    for (ty, key, val, label) in [
        ("routing", "mode", "magnitude", "取模"),
        ("routing", "mode", "split_iq", "I/Q 分路"),
        ("nonlinear", "mode", "rect_full", "全波整流"),
        ("nonlinear", "mode", "rect_half", "半波整流"),
        ("fft", "window", "hann", "FFT · 汉宁窗"),
        ("rate_convert", "quality", "sinc", "速率转换 · sinc"),
        ("envelope", "mode", "rms", "RMS 包络"),
    ] {
        assert!(
            og.subcats.iter().flat_map(|s| s.entries.iter()).any(|e| {
                e.ty == ty && e.preset == Some((key, val)) && e.label == label
            }),
            "运算器大类缺少 {label}（{ty}.{key}={val}）"
        );
    }

    let title_of = |ty: &str, p: Value| {
        let params = match p { Value::Object(o) => o, _ => serde_json::Map::new() };
        let n = Node {
            id: "o".into(), ty: ty.into(), name: None, x: 0.0, y: 0.0, bypassed: false, params, script: None,
        };
        builtin_node_title(&n).unwrap_or_default()
    };
    assert_eq!(title_of("nonlinear", json!({"mode": "rect_full", "drive": 2.0})), "全波整流 2");
    assert_eq!(title_of("routing", json!({"mode": "magnitude"})), "路由与分量工具 · 取模");
}

/// 右键「多波形合成」大类：直接列出相加 / 相乘 / 叠加 / 最大值 / 最小值 / FFT合成，
/// 全部指向同一种 wave_combine 节点，仅预填合法 mode 参数，标题按模式动态显示。
#[test]
fn wave_combine_category_presets_and_titles() {
    use sg_rt::ui::canvas_ui::builtin_node_title;
    use sg_rt::ui::taxonomy::TOP_GROUPS;

    let pos = TOP_GROUPS.iter().position(|g| g.id == "combine").expect("应有「多波形合成」大类");
    let cg = &TOP_GROUPS[pos];
    assert_eq!(cg.label, "多波形合成");
    assert_eq!(TOP_GROUPS[pos - 1].id, "synth");
    assert_eq!(TOP_GROUPS[pos + 1].id, "filter");
    assert_eq!(cg.subcats.len(), 3);

    let def = catalog::node_def("wave_combine").expect("目录应有 wave_combine");
    assert_eq!(def.inputs.len(), 4);
    assert_eq!(def.outputs.len(), 1);
    let mode = def.params.iter().find(|p| p.key == "mode").expect("mode param");
    let opts = mode.options.as_ref().expect("enum options");
    for (key, label) in [
        ("sum", "相加"),
        ("product", "相乘"),
        ("overlay", "叠加"),
        ("max", "最大值"),
        ("min", "最小值"),
        ("fft_synth", "FFT合成"),
    ] {
        assert!(opts.iter().any(|v| v.as_str() == Some(key)), "mode 缺少 {key}");
        assert!(cg.subcats.iter().flat_map(|s| s.entries.iter()).any(|e| {
            e.ty == "wave_combine" && e.preset == Some(("mode", key)) && e.label == label
        }), "多波形合成大类缺少 {label} 卡片");
        let n = node("c", "wave_combine", json!({ "mode": key }));
        assert_eq!(builtin_node_title(&n).as_deref(), Some(format!("多波形合成 · {label}").as_str()));
    }
}

fn combine_project(
    mode: &str,
    amps: &[f64],
    freqs: &[f64],
    extra: Value,
) -> Project {
    let mut nodes = Vec::new();
    let mut conns = Vec::new();
    for (i, (&a, &f)) in amps.iter().zip(freqs.iter()).enumerate() {
        let id = format!("g{i}");
        nodes.push(node(
            &id,
            "wave_gen",
            json!({ "waveform": if f == 0.0 { "dc" } else { "sine" }, "freq": f, "amp": a, "fs": 48000.0, "channels": 1 }),
        ));
        conns.push((id, "out".to_string(), "c".to_string(), format!("in{}", i + 1)));
    }
    let mut params = match extra {
        Value::Object(o) => o,
        _ => serde_json::Map::new(),
    };
    params.insert("mode".into(), json!(mode));
    nodes.push(node("c", "wave_combine", Value::Object(params)));
    nodes.push(node("out", "device_output", json!({ "gain_db": 0.0 })));
    conns.push(("c".to_string(), "out".into(), "out".into(), "in".into()));
    let refs: Vec<(&str, &str, &str, &str)> = conns
        .iter()
        .map(|(a, ap, b, bp)| (a.as_str(), ap.as_str(), b.as_str(), bp.as_str()))
        .collect();
    proj("combine", nodes, &refs)
}

fn combine_output(project: &Project, slices: usize) -> Vec<f32> {
    let (mix, _) = sine_gain_out(project, slices);
    left(&mix)
}

fn bin_mag(x: &[f32], freq: f64, fs: f64) -> f64 {
    let w = 2.0 * std::f64::consts::PI * freq / fs;
    let re: f64 = x.iter().enumerate().map(|(i, &v)| v as f64 * (w * i as f64).cos()).sum();
    let im: f64 = x.iter().enumerate().map(|(i, &v)| v as f64 * (w * i as f64).sin()).sum();
    2.0 * (re * re + im * im).sqrt() / x.len() as f64
}

#[test]
fn wave_combine_modes_produce_expected_waveforms() {
    let steady = |x: &[f32]| -> f64 {
        let s = &x[2400..]; // 跳过起始 50 ms
        s.iter().map(|&v| v as f64).sum::<f64>() / s.len() as f64
    };

    // 相加：0.3 + 0.2 = 0.5
    let add = combine_output(&combine_project("sum", &[0.3, 0.2], &[0.0, 0.0], json!({})), 100);
    assert!((steady(&add) - 0.5).abs() < 0.01, "sum steady {}", steady(&add));

    // 相乘：0.5 × 0.4 = 0.2
    let mul = combine_output(&combine_project("product", &[0.5, 0.4], &[0.0, 0.0], json!({})), 100);
    assert!((steady(&mul) - 0.2).abs() < 0.01, "product steady {}", steady(&mul));

    // 叠加（错时 10 ms）：起始 10 ms 只有入 1 的 0.3，之后叠加为 0.5
    let ov = combine_output(
        &combine_project("overlay", &[0.3, 0.2], &[0.0, 0.0], json!({ "overlay_ms": 10.0 })),
        100,
    );
    let early: f64 = ov[10..470].iter().map(|&v| v as f64).sum::<f64>() / 460.0;
    assert!((early - 0.3).abs() < 0.01, "overlay early {early}");
    assert!((steady(&ov) - 0.5).abs() < 0.01, "overlay steady {}", steady(&ov));

    // 最大值 / 最小值：两路反相正弦（0.5 sin 与 0.2 sin 相位 180°）
    for (mode, expect_peak) in [("max", 0.5), ("min", 0.5)] {
        let mut p = combine_project(mode, &[0.5, 0.2], &[1000.0, 1000.0], json!({}));
        for n in &mut p.nodes {
            if n.id == "g1" {
                n.params.insert("phase".into(), json!(180.0));
            }
        }
        let y = combine_output(&p, 100);
        let peak = y[2400..].iter().map(|&v| v.abs()).fold(0.0f32, f32::max);
        assert!((peak as f64 - expect_peak).abs() < 0.03, "{mode} peak {peak}");
        let dc = steady(&y);
        let expected_dc = if mode == "max" { 0.7 / std::f64::consts::PI } else { -0.7 / std::f64::consts::PI };
        assert!((dc - expected_dc).abs() < 0.02, "{mode} dc {dc}");
    }

    // FFT 合成：1000 Hz (0.4) 与 3000 Hz (0.3) 在频域复数相加后重建，两频率分量都保留
    let fft = combine_output(
        &combine_project("fft_synth", &[0.4, 0.3], &[1000.0, 3000.0], json!({ "fft_size": 1024 })),
        200,
    );
    let seg = &fft[4800..];
    let m1 = bin_mag(seg, 1000.0, 48000.0);
    let m3 = bin_mag(seg, 3000.0, 48000.0);
    assert!((m1 - 0.4).abs() < 0.04, "fft 1000 Hz mag {m1}");
    assert!((m3 - 0.3).abs() < 0.04, "fft 3000 Hz mag {m3}");
    assert!(rms(seg) > 0.30, "fft rms {}", rms(seg));
}

/// 峰值归一化：累计模式把 0.25 直流归一到 −1 dBFS 且不越界；逐片模式把正弦归一到 0 dBFS。
#[test]
fn peak_norm_reaches_target_without_exceeding() {
    let dc = proj(
        "pn_dc",
        vec![
            node(
                "g",
                "wave_gen",
                json!({ "waveform": "dc", "amp": 0.25, "fs": 48000.0, "channels": 2 }),
            ),
            node("pn", "peak_norm", json!({ "target_db": -1.0, "mode": "running" })),
            node("out", "device_output", json!({ "gain_db": 0.0 })),
        ],
        &[("g", "out", "pn", "in"), ("pn", "out", "out", "in")],
    );
    let (mix, _) = sine_gain_out(&dc, 60);
    let target = 10f64.powf(-1.0 / 20.0);
    let peak = mix.iter().map(|&v| (v as f64).abs()).fold(0.0f64, f64::max);
    assert!((peak - target).abs() < 0.01, "running peak {peak} vs {target}");

    let sine = proj(
        "pn_slice",
        vec![
            node(
                "g",
                "wave_gen",
                json!({ "waveform": "sine", "freq": 1000.0, "amp": 0.2, "fs": 48000.0, "channels": 2 }),
            ),
            node("pn", "peak_norm", json!({ "target_db": 0.0, "mode": "slice" })),
            node("out", "device_output", json!({ "gain_db": 0.0 })),
        ],
        &[("g", "out", "pn", "in"), ("pn", "out", "out", "in")],
    );
    let (mix2, _) = sine_gain_out(&sine, 60);
    let peak2 = mix2[2400..].iter().map(|&v| (v as f64).abs()).fold(0.0f64, f64::max);
    assert!((peak2 - 1.0).abs() < 0.02, "slice peak {peak2}");
}

/// 工频哼声：58 Hz 基频与 2/3/4 次谐波幅度比，以及左右声道 90° 相位差。
#[test]
fn hum_generates_harmonics_and_stereo_phase() {
    let p = proj(
        "hum",
        vec![
            node(
                "h",
                "hum_gen",
                json!({
                    "freq": 58.0, "level": 0.2, "h2": 0.5, "h3": 0.3, "h4": 0.2,
                    "phase_deg": 0.0, "lr_phase_deg": 90.0, "fs": 48000.0, "channels": 2
                }),
            ),
            node("out", "device_output", json!({ "gain_db": 0.0 })),
        ],
        &[("h", "out", "out", "in")],
    );
    let (mix, _) = sine_gain_out(&p, 200);
    let l = left(&mix);
    let r: Vec<f32> = mix.iter().skip(1).step_by(2).copied().collect();
    let seg = 2400..; // 跳过 50 ms 起始，取完整整数倍周期附近
    let n_seg = l.len() - 2400;
    let phasor = |x: &[f32], freq: f64| -> (f64, f64) {
        let w = 2.0 * std::f64::consts::PI * freq / 48000.0;
        let mut re = 0.0;
        let mut im = 0.0;
        for (i, &v) in x[seg.clone()].iter().enumerate() {
            let a = w * i as f64;
            re += v as f64 * a.cos();
            im -= v as f64 * a.sin();
        }
        (2.0 * re / n_seg as f64, 2.0 * im / n_seg as f64)
    };
    let base = phasor(&l, 58.0);
    let base_mag = base.0.hypot(base.1);
    for (k, want) in [(2, 0.5), (3, 0.3), (4, 0.2)] {
        let (re, im) = phasor(&l, 58.0 * k as f64);
        let mag = re.hypot(im) / base_mag;
        assert!((mag - want).abs() < 0.03, "谐波 {k} 幅度比 {mag} 期望 {want}");
    }
    let rl = phasor(&r, 58.0);
    let mut diff = (rl.1.atan2(rl.0) - base.1.atan2(base.0)).to_degrees();
    while diff < -180.0 { diff += 360.0; }
    while diff > 180.0 { diff -= 360.0; }
    assert!((diff - 90.0).abs() < 2.0, "左右相位差 {diff}° 期望 90°");
}

/// 案例「阿波罗通信混声」：全链可构建、无诊断错误、输出峰值不超过 −1 dBFS。
#[test]
fn apollo_comm_mix_preset_builds_and_runs() {
    use sg_rt::ui::canvas_ui::builtin_node_title;
    use sg_rt::ui::presets;

    assert!(presets::PRESETS.iter().any(|(label, _)| *label == "阿波罗通信混声"));
    let p = presets::by_name("阿波罗通信混声");
    assert_eq!(p.name, "阿波罗通信混声");
    for n in &p.nodes {
        assert!(n.name.is_none(), "预设节点 {} 不应写死静态名称", n.id);
        assert!(!builtin_node_title(n).unwrap_or_default().is_empty(), "节点 {} 缺少动态标题", n.id);
    }
    let mut g = GraphRt::build(&p, &[], Some(std::env::temp_dir())).expect("阿波罗通信混声应可构建");
    let mut max_peak = 0.0f32;
    for _ in 0..60 {
        let (mix, _) = g.step();
        for &v in &mix {
            max_peak = max_peak.max(v.abs());
        }
    }
    // 未选文件时嗡声与嘶嘶声仍在运行；峰值被 −1 dBFS 归一化约束
    assert!(max_peak > 0.1, "混声案例应产生可听信号，peak={max_peak}");
    assert!(max_peak <= 10f64.powf(-1.0 / 20.0) as f32 + 0.01, "输出峰值越界：{max_peak}");
}

/// 右键分类中能找到新增的峰值归一化与工频哼声节点。
#[test]
fn new_apollo_nodes_are_discoverable() {
    use sg_rt::ui::canvas_ui::builtin_node_title;
    use sg_rt::ui::taxonomy::TOP_GROUPS;

    let entries: Vec<_> = TOP_GROUPS.iter().flat_map(|g| g.subcats.iter().flat_map(|s| s.entries.iter())).collect();
    assert!(entries.iter().any(|e| e.ty == "peak_norm"), "分类缺少峰值归一化");
    assert!(entries.iter().any(|e| e.ty == "hum_gen"), "分类缺少工频哼声发生器");
    assert_eq!(
        builtin_node_title(&node("pn", "peak_norm", json!({ "target_db": -1.0 }))).as_deref(),
        Some("峰值归一化 · 目标峰值 -1 dBFS")
    );
    assert_eq!(
        builtin_node_title(&node("h", "hum_gen", json!({ "freq": 58.0, "level": 0.035 }))).as_deref(),
        Some("工频哼声发生器 · 58 Hz")
    );
}

/// 脉冲发射器：6 种波统一相位（0 出发、前半正后半负奇对称）、各脉冲逐样本一致、间隔静音。
#[test]
fn pulse_emitter_waves_are_odd_phase_and_identical_per_pulse() {
    use sg_rt::nodes::{pulse_emitter::EmitterConfig, Params};

    for wave in ["sine", "triangle", "saw", "square", "noise"] {
        let nd = node(
            "pe",
            "pulse_emitter",
            json!({
                "wave": wave, "half_wave": "full", "width_ms": 10.0, "interval_ms": 10.0,
                "interval_waves": 0, "count": 3, "ramp_ms": 0.0, "peak": 0.5,
                "seed": 42, "loop": true, "fs": 48000.0, "channels": 1
            }),
        );
        let cfg = EmitterConfig::from_params(&Params::from_node(&nd));
        let layout = cfg.layout(48000.0);
        assert_eq!(layout.width_frames, 480);
        assert_eq!(layout.total_frames, 2400, "{wave} 总帧数");
        let s = cfg.render_mono(48000.0);
        assert_eq!(s.len(), 2400);
        // 脉冲逐样本完全一致
        for i in 0..480 {
            assert!((s[i] - s[960 + i]).abs() < 1e-7, "{wave} 脉冲 1/2 在 {i} 不一致");
            assert!((s[i] - s[1920 + i]).abs() < 1e-7, "{wave} 脉冲 1/3 在 {i} 不一致");
        }
        // 间隔完全静音
        assert!(s[480..960].iter().all(|v| *v == 0.0), "{wave} 间隔应静音");
        // 从 0 电平出发（方波按规格前半 +1，仅检查非方波）
        if wave != "square" {
            assert!(s[0].abs() < 1e-6, "{wave} 应从 0 出发，实际 {}", s[0]);
        }
        // 前半周期为正、后半为负，且关于 0 奇对称
        for i in 1..240 {
            assert!(s[i] > 0.0 || wave == "noise", "{wave} 前半周期应为正：{}", s[i]);
            assert!(s[480 - i] < 0.0 || wave == "noise", "{wave} 后半周期应为负：{}", s[480 - i]);
            assert!((s[i] + s[480 - i]).abs() < 1e-6, "{wave} 在 {i} 不奇对称");
        }
        assert!(s.iter().all(|v| v.abs() <= 0.5 + 1e-6), "{wave} 峰值越界");
    }
}

/// 半波模式作用于脉冲波与间隔波；间隔自动容纳至少 max(1, 间隔波数) 个周期。
#[test]
fn pulse_emitter_half_wave_and_interval_waves() {
    use sg_rt::nodes::{pulse_emitter::EmitterConfig, Params};

    let nd = node(
        "pe",
        "pulse_emitter",
        json!({
            "wave": "sine", "half_wave": "positive", "width_ms": 10.0, "interval_ms": 5.0,
            "interval_waves": 2, "count": 3, "peak": 1.0, "seed": 7, "fs": 48000.0
        }),
    );
    let cfg = EmitterConfig::from_params(&Params::from_node(&nd));
    let layout = cfg.layout(48000.0);
    // 间隔 5 ms 不足 2 个周期，自动扩到 2 × 10 ms = 20 ms
    assert_eq!(layout.width_frames, 480);
    assert_eq!(layout.interval_frames, 960);
    assert_eq!(layout.total_frames, 2 * (480 + 960) + 480);
    let s = cfg.render_mono(48000.0);
    for base in [0, 1440] {
        // 脉冲：前半正、后半静音
        assert!(s[base + 30] > 0.2);
        assert!(s[base + 300] == 0.0);
        // 间隔内 2 个同形波，同样只保留正半周
        assert!(s[base + 480 + 30] > 0.2);
        assert!(s[base + 480 + 300] == 0.0);
        assert!(s[base + 960 + 30] > 0.2);
        assert!(s[base + 960 + 300] == 0.0);
    }
    // 最后一帧脉冲
    assert!(s[2880 + 30] > 0.2);
    assert!(s[2880 + 300] == 0.0);
}

/// 负半波模式：仅后半周期为负，前半周期静音。
#[test]
fn pulse_emitter_negative_half_wave() {
    use sg_rt::nodes::{pulse_emitter::EmitterConfig, Params};
    let nd = node(
        "pe",
        "pulse_emitter",
        json!({ "wave": "sine", "half_wave": "negative", "width_ms": 10.0, "peak": 0.6, "fs": 48000.0 }),
    );
    let cfg = EmitterConfig::from_params(&Params::from_node(&nd));
    let s = cfg.render_mono(48000.0);
    assert!(s[..240].iter().all(|&v| v == 0.0));
    assert!(s[300] < -0.2);
    assert!(s.iter().all(|&v| v.abs() <= 0.6 + 1e-6));
}

/// 边沿淡入淡出消除硬切；总时长与数量双向联动。
#[test]
fn pulse_emitter_ramp_and_timing_sync() {
    use sg_rt::nodes::{pulse_emitter::{sync_ui_params, EmitterConfig}, Params};

    let nd = node(
        "pe",
        "pulse_emitter",
        json!({
            "wave": "dc", "half_wave": "full", "width_ms": 10.0, "interval_ms": 10.0,
            "interval_waves": 0, "count": 5, "ramp_ms": 2.0, "peak": 0.8,
            "fs": 48000.0
        }),
    );
    let cfg = EmitterConfig::from_params(&Params::from_node(&nd));
    let s = cfg.render_mono(48000.0);
    assert!(s[0].abs() < 1e-6, "淡入起点应为 0");
    assert!((s[96] - 0.8).abs() < 1e-6, "2 ms 后应达满幅");
    assert!(s[479] < 0.02, "淡出末端应接近 0");
    assert!(s.iter().all(|&v| v.abs() <= 0.8 + 1e-6));

    // 参数联动：改数量→更新时间；改时间→反推数量
    let mut params = serde_json::Map::new();
    params.insert("width_ms".into(), json!(10.0));
    params.insert("interval_ms".into(), json!(10.0));
    params.insert("interval_waves".into(), json!(0));
    params.insert("count".into(), json!(5));
    sync_ui_params(&mut params, "count");
    assert_eq!(params["time_s"], json!(0.09));
    params.insert("time_s".into(), json!(0.49));
    sync_ui_params(&mut params, "time_s");
    assert_eq!(params["count"], json!(25));
}

/// 脉冲发射器作为输入节点可在图里构建、循环发射与播完静音。
#[test]
fn pulse_emitter_node_runs_in_graph() {
    let p = proj(
        "pe_graph",
        vec![
            node(
                "pe",
                "pulse_emitter",
                json!({
                    "wave": "triangle", "half_wave": "full", "width_ms": 10.0, "interval_ms": 10.0,
                    "interval_waves": 0, "count": 3, "peak": 0.5, "loop": false, "fs": 48000.0, "channels": 1
                }),
            ),
            node("out", "device_output", json!({ "gain_db": 0.0 })),
        ],
        &[("pe", "out", "out", "in")],
    );
    let (mix, _) = sine_gain_out(&p, 16); // 80 ms：前 50 ms 有脉冲，之后静音
    let l = left(&mix);
    let peak = l.iter().map(|v| v.abs()).fold(0.0f32, f32::max);
    assert!((peak - 0.5).abs() < 0.02, "脉冲峰值应约 0.5，实际 {peak}");
    assert!(l[2500..].iter().all(|&v| v == 0.0), "非循环模式播完后应静音");
}

/// 右键分类与动态标题中可找到脉冲发射器。
#[test]
fn pulse_emitter_is_discoverable() {
    use sg_rt::ui::canvas_ui::builtin_node_title;
    use sg_rt::ui::taxonomy::TOP_GROUPS;
    let entries: Vec<_> = TOP_GROUPS.iter().flat_map(|g| g.subcats.iter().flat_map(|s| s.entries.iter())).collect();
    assert!(entries.iter().any(|e| e.ty == "pulse_emitter"), "分类缺少脉冲发射器");
    assert_eq!(
        builtin_node_title(&node("pe", "pulse_emitter", json!({ "wave": "square", "width_ms": 20.0, "count": 8 }))).as_deref(),
        Some("脉冲发射器 · 方波 20 ms × 8")
    );
}

/// 音程编辑器：输入 440 Hz 正弦，按不同时间音符依次变调形成旋律。
#[test]
fn melody_editor_shifts_input_pitch_per_note() {
    use sg_rt::nodes::melody_editor::{note_label, notes_to_value};

    let notes = serde_json::json!([
        { "start": 0.0, "dur": 0.25, "midi": 69 },
        { "start": 0.25, "dur": 0.25, "midi": 76 }
    ]);
    let p = proj(
        "melody",
        vec![
            node("gen", "wave_gen", json!({ "waveform": "sine", "freq": 440.0, "amp": 0.5, "fs": 48000.0, "channels": 1 })),
            node(
                "mel",
                "melody_editor",
                json!({
                    "notes": notes, "base_midi": 69, "length_s": 0.5, "step_s": 0.25,
                    "loop": false, "fade_ms": 5.0, "gain": 1.0
                }),
            ),
            node("out", "device_output", json!({ "gain_db": 0.0 })),
        ],
        &[("gen", "out", "mel", "in"), ("mel", "out", "out", "in")],
    );
    let (mix, frames) = sine_gain_out(&p, 100); // 500 ms
    assert_eq!(frames, 24000);
    let l = left(&mix);
    let dominant = |a: usize, b: usize| -> f64 {
        let seg = &l[a..b];
        let mut best = (0.0f64, -1.0f64);
        let mut f = 250.0f64;
        while f <= 1000.0 {
            let w = 2.0 * std::f64::consts::PI * f / 48000.0;
            let (mut re, mut im) = (0.0, 0.0);
            for (i, &v) in seg.iter().enumerate() {
                let ang = w * i as f64;
                re += v as f64 * ang.cos();
                im -= v as f64 * ang.sin();
            }
            let mag = re.hypot(im);
            if mag > best.1 { best = (f, mag); }
            f += 5.0;
        }
        best.0
    };
    let f1 = dominant(3200, 10000);  // 0.067 ~ 0.208 s：A4
    let f2 = dominant(16000, 22000); // 0.333 ~ 0.458 s：E5
    assert!((f1 - 440.0).abs() < 15.0, "第一音符应约 440 Hz，实测 {f1}");
    assert!((f2 - 659.25).abs() < 20.0, "第二音符应约 659.25 Hz，实测 {f2}");
    assert_eq!(note_label(69), "A4");
    assert_eq!(note_label(76), "E5");
    let roundtrip = sg_rt::nodes::melody_editor::parse_notes(&notes_to_value(&sg_rt::nodes::melody_editor::default_notes()));
    assert_eq!(roundtrip.len(), 8);
}

/// 音程编辑器：休止静音、循环演奏、编辑器分类与动态标题。
#[test]
fn melody_editor_rest_loop_and_editor_category() {
    use sg_rt::engine::catalog::node_def;
    use sg_rt::ui::canvas_ui::builtin_node_title;
    use sg_rt::ui::taxonomy::{editor_group, TOP_GROUPS};

    assert_eq!(editor_group().id, "editor");
    assert_eq!(editor_group().label, "编辑器");
    assert!(editor_group().subcats.iter().any(|s| s.entries.iter().any(|e| e.ty == "melody_editor")));
    assert!(TOP_GROUPS.iter().any(|g| g.id == "editor"));
    let def = node_def("melody_editor").expect("音程编辑器应在目录中");
    assert_eq!(def.category, "process");
    assert_eq!(
        builtin_node_title(&node("mel", "melody_editor", serde_json::Map::new().into())).as_deref(),
        Some("音程编辑器 · A4 · 8 音符")
    );

    let notes = serde_json::json!([{ "start": 0.0, "dur": 0.25, "midi": 72 }]);
    let p = proj(
        "mel_rest",
        vec![
            node("gen", "wave_gen", json!({ "waveform": "sine", "freq": 440.0, "amp": 0.5, "fs": 48000.0, "channels": 1 })),
            node(
                "mel",
                "melody_editor",
                json!({ "notes": notes, "base_midi": 69, "length_s": 0.5, "loop": false, "fade_ms": 5.0, "gain": 1.0 }),
            ),
            node("out", "device_output", json!({ "gain_db": 0.0 })),
        ],
        &[("gen", "out", "mel", "in"), ("mel", "out", "out", "in")],
    );
    let (mix, _) = sine_gain_out(&p, 100);
    let l = left(&mix);
    assert!(l[15600..23000].iter().map(|v| v.abs()).fold(0.0f32, f32::max) < 0.01, "休止段应静音");
}

/// 脉冲发射器已删除导出与描述符等无关选项。
#[test]
fn pulse_emitter_has_only_waveform_and_timing_params() {
    use sg_rt::engine::catalog::node_def;
    let keys: Vec<&str> = node_def("pulse_emitter")
        .expect("脉冲发射器应在目录中")
        .params
        .iter()
        .map(|p| p.key.as_str())
        .collect();
    for k in ["wave", "half_wave", "width_ms", "interval_ms", "interval_waves", "count", "time_s", "ramp_ms", "peak", "seed", "loop"] {
        assert!(keys.contains(&k), "缺少核心参数 {k}");
    }
    for k in ["wav_path", "wav_fs", "fs", "channels"] {
        assert!(!keys.contains(&k), "不应包含无关参数 {k}");
    }
}

/// 音轨编辑器：输入轨按片段变调 + 内置波形轨按片段音高混合输出；休止段静音。
#[test]
fn track_editor_mixes_input_shift_and_builtin_waves() {
    use sg_rt::nodes::track_editor::{tracks_to_value, TrackClip, TrackLane};

    let mut lead = TrackLane::new(0, "input");
    lead.base_midi = 69;
    lead.gain = 0.5;
    lead.clips = vec![TrackClip { start: 0.0, dur: 0.5, midi: 76 }]; // 440 Hz → E5 659.25 Hz
    let mut bass = TrackLane::new(1, "sine");
    bass.gain = 0.3;
    bass.clips = vec![TrackClip { start: 0.0, dur: 0.5, midi: 45 }]; // A2 110 Hz

    let p = proj(
        "track_mix",
        vec![
            node("gen", "wave_gen", json!({ "waveform": "sine", "freq": 440.0, "amp": 0.6, "fs": 48000.0, "channels": 1 })),
            node(
                "tr",
                "track_editor",
                json!({
                    "tracks": tracks_to_value(&[lead, bass]),
                    "length_s": 0.5, "step_s": 0.25, "loop": false, "fade_ms": 8.0, "gain": 1.0
                }),
            ),
            node("out", "device_output", json!({ "gain_db": 0.0 })),
        ],
        &[("gen", "out", "tr", "in"), ("tr", "out", "out", "in")],
    );
    let (mix, _) = sine_gain_out(&p, 100); // 500 ms
    let l = left(&mix);
    let mag_at = |f: f64, a: usize, b: usize| -> f64 {
        let seg = &l[a..b];
        let w = 2.0 * std::f64::consts::PI * f / 48000.0;
        let (mut re, mut im) = (0.0, 0.0);
        for (i, &v) in seg.iter().enumerate() {
            let ang = w * i as f64;
            re += v as f64 * ang.cos();
            im -= v as f64 * ang.sin();
        }
        2.0 * re.hypot(im) / seg.len() as f64
    };
    let mut e_peak = (0.0f64, -1.0f64);
    let mut f = 620.0f64;
    while f <= 690.0 {
        let m = mag_at(f, 4800, 20000);
        if m > e_peak.1 { e_peak = (f, m); }
        f += 2.5;
    }
    assert!((639.0..=680.0).contains(&e_peak.0) && e_peak.1 > 0.15, "输入轨应变调至 E5 附近，实测 {e_peak:?}");
    assert!(mag_at(110.0, 4800, 20000) > 0.15, "内置正弦轨应发出 A2 110 Hz");
    assert!(mag_at(440.0, 4800, 20000) < 0.05, "不应残留原始 440 Hz");
}

/// 静音 / 独奏、分类、动态标题、窗口 ID 固定性。
#[test]
fn track_editor_mute_solo_category_and_stable_window_ids() {
    use sg_rt::engine::catalog::node_def;
    use sg_rt::nodes::track_editor::{default_tracks, tracks_to_value, TrackClip, TrackLane};
    use sg_rt::ui::canvas_ui::builtin_node_title;
    use sg_rt::ui::melody_ui;
    use sg_rt::ui::taxonomy::{editor_group, TOP_GROUPS};
    use sg_rt::ui::track_ui;

    assert_eq!(editor_group().label, "编辑器");
    assert!(editor_group().subcats.iter().any(|s| s.entries.iter().any(|e| e.ty == "track_editor")));
    assert!(TOP_GROUPS.iter().any(|g| g.id == "editor"));
    let def = node_def("track_editor").expect("音轨编辑器应在目录中");
    assert_eq!(def.category, "process");
    assert!(def.params.iter().any(|p| p.key == "tracks" && p.r#type == "tracks"));
    assert_eq!(default_tracks().len(), 3);
    assert_eq!(
        builtin_node_title(&node("tr", "track_editor", serde_json::Map::new().into())).as_deref(),
        Some("音轨编辑器 · 3 轨 · 4.0 s")
    );
    // 动态标题会随音符数 / 轨道数变化，窗口 ID 必须保持固定，否则编辑时窗口跳位
    assert_eq!(melody_ui::window_id("n1"), melody_ui::window_id("n1"));
    assert_ne!(melody_ui::window_id("n1"), melody_ui::window_id("n2"));
    assert_eq!(track_ui::window_id("n1"), track_ui::window_id("n1"));
    assert_ne!(track_ui::window_id("n1"), track_ui::window_id("n2"));
    assert_ne!(melody_ui::window_id("n1"), track_ui::window_id("n1"));

    let mut a = TrackLane::new(0, "sine");
    a.gain = 0.5;
    a.clips = vec![TrackClip { start: 0.0, dur: 0.5, midi: 69 }];
    let mut b = TrackLane::new(1, "sine");
    b.gain = 0.5;
    b.solo = true;
    b.clips = vec![TrackClip { start: 0.0, dur: 0.5, midi: 81 }]; // A5 880 Hz
    let p = proj(
        "track_solo",
        vec![
            node(
                "tr",
                "track_editor",
                json!({
                    "tracks": tracks_to_value(&[a, b]),
                    "length_s": 0.5, "loop": false, "fade_ms": 4.0, "gain": 1.0
                }),
            ),
            node("out", "device_output", json!({ "gain_db": 0.0 })),
        ],
        &[("tr", "out", "out", "in")],
    );
    let (mix, _) = sine_gain_out(&p, 100);
    let l = left(&mix);
    let mag_at = |f: f64| -> f64 {
        let seg = &l[2400..20000];
        let w = 2.0 * std::f64::consts::PI * f / 48000.0;
        let (mut re, mut im) = (0.0, 0.0);
        for (i, &v) in seg.iter().enumerate() {
            let ang = w * i as f64;
            re += v as f64 * ang.cos();
            im -= v as f64 * ang.sin();
        }
        2.0 * re.hypot(im) / seg.len() as f64
    };
    assert!(mag_at(880.0) > 0.2, "独奏轨应发声");
    assert!(mag_at(440.0) < 0.02, "非独奏轨应静音");
}

/// 数字调制源与「16-QAM 星座观测」案例：载入即输出可聚簇的复 I/Q 星座点云。
#[test]
fn qam_gen_constellation_case_produces_clustered_iq_points() {
    use sg_rt::engine::catalog;
    use sg_rt::ui::canvas_ui::builtin_node_title;
    use sg_rt::ui::presets;
    use sg_rt::ui::taxonomy::TOP_GROUPS;

    let def = catalog::node_def("qam_gen").expect("目录应有数字调制源");
    assert_eq!(def.category, "input");
    assert_eq!(def.outputs.len(), 1);
    let entries: Vec<_> = TOP_GROUPS
        .iter()
        .flat_map(|g| g.subcats.iter().flat_map(|s| s.entries.iter()))
        .collect();
    assert!(entries.iter().any(|e| e.ty == "qam_gen"), "分类缺少数字调制源");
    assert!(
        entries.iter().any(|e| e.ty == "analyzer" && e.preset == Some(("mode", "constellation"))),
        "输出分类缺少星座图预设"
    );
    assert!(presets::PRESETS.iter().any(|(label, _)| *label == "16-QAM 星座观测"));

    let p = presets::by_name("16-QAM 星座观测");
    assert_eq!(p.name, "16-QAM 星座观测");
    assert_eq!(p.nodes.len(), 4);
    assert_eq!(p.connections.len(), 2);
    for n in &p.nodes {
        assert!(n.name.is_none(), "预设节点 {} 不应写死静态名称", n.id);
    }
    assert_eq!(
        builtin_node_title(&p.nodes[0]).as_deref(),
        Some("数字调制源 · 16-QAM · 2400 Bd")
    );

    let mut g = GraphRt::build(&p, &[], None).expect("星座观测案例应能编译");
    for _ in 0..100 {
        g.step();
    }
    let mut tel = Telemetry::default();
    g.collect(&mut tel);
    let clean = tel.analyzers.get("const_clean").expect("理想星座遥测");
    assert!(clean.constellation.len() >= 512, "星座点数不足：{}", clean.constellation.len());

    // 理想 16-QAM（幅度 0.9、平均符号能量 1）的 4×4 网格电平
    let unit = 0.9 / 10.0_f64.sqrt();
    let levels = [-3.0 * unit, -unit, unit, 3.0 * unit];
    let near = clean
        .constellation
        .iter()
        .filter(|pt| {
            levels.iter().any(|&i| (pt[0] as f64 - i).abs() < 0.14)
                && levels.iter().any(|&q| (pt[1] as f64 - q).abs() < 0.14)
        })
        .count();
    assert!(
        near as f64 / clean.constellation.len() as f64 > 0.55,
        "星座点应聚簇在 16-QAM 网格附近，命中率 {:.2}",
        near as f64 / clean.constellation.len() as f64
    );
    // 受损通道噪声与相位旋转更大：理想网格命中率应低于理想通道
    let ch = tel.analyzers.get("const_channel").expect("受损星座遥测");
    assert!(!ch.constellation.is_empty(), "受损星座应有 I/Q 采样");
    let near_ch = ch
        .constellation
        .iter()
        .filter(|pt| {
            levels.iter().any(|&i| (pt[0] as f64 - i).abs() < 0.14)
                && levels.iter().any(|&q| (pt[1] as f64 - q).abs() < 0.14)
        })
        .count();
    let clean_ratio = near as f64 / clean.constellation.len() as f64;
    let ch_ratio = near_ch as f64 / ch.constellation.len() as f64;
    assert!(ch_ratio < clean_ratio, "受损通道星座应比理想通道更发散");
}

/// 所有窗口都可停靠 / 最大化 / 直接关闭；脚本编辑器具备多色 Python 语法高亮。
#[test]
fn all_windows_dockable_and_python_syntax_highlighting() {
    use sg_rt::ui::inspector_ui::python_layout_job;
    use sg_rt::ui::theme::*;
    use sg_rt::ui::tools::{DockPlace, DockWin};

    assert_eq!(DockWin::ALL.len(), 12);
    assert_eq!(DockWin::ALL.iter().map(|w| w.idx()).collect::<Vec<_>>(), vec![0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11]);
    for w in DockWin::ALL {
        assert!(!w.title().is_empty());
        assert_eq!(
            w.node_bound(),
            matches!(
                w,
                DockWin::Script | DockWin::Melody | DockWin::Track | DockWin::Image | DockWin::Recorder | DockWin::Spec3D | DockWin::Fifth | DockWin::IntervalBuffer | DockWin::Scope
            )
        );
        assert_eq!(DockPlace::Hidden.label(), "关闭");
        assert_eq!(DockPlace::Left.label(), "左侧");
        assert_eq!(DockPlace::Right.label(), "右侧");
        assert_eq!(DockPlace::Bottom.label(), "底部");
        assert_eq!(DockPlace::Float.label(), "浮空");
    }

    let src = r#""""中文说明：软削波"""
import numpy as np

def soft_clip(x: RealStream[1], drive: float = 1.5) -> RealStream[1]:
    # 中文注释与数字 1.5
    global meter
    y = np.tanh(np.asarray(x, dtype=np.float32) * drive)
    return y.astype(np.float32)
"#;
    let job = python_layout_job(src);
    let text: String = job.sections.iter().map(|s| &src[s.byte_range.clone()]).collect();
    assert_eq!(text, src, "高亮分段必须无损还原源码");
    let colors: std::collections::HashSet<_> = job.sections.iter().map(|s| s.format.color).collect();
    assert!(colors.contains(&PURPLE), "关键字应着色");
    assert!(colors.contains(&GREEN), "字符串应着色");
    assert!(colors.contains(&MUTED), "注释应着色");
    assert!(colors.contains(&AMBER), "数字应着色");
    assert!(colors.contains(&BLUE), "内置类型应着色");
    assert!(colors.contains(&ACCENT), "函数名应着色");
    assert!(job.sections.iter().any(|s| s.format.italics), "注释应为斜体");
}

/// SSTV / 无线电传真图像编解码往返；AM 与 FM 两个无线电传输案例端到端还原画面。
#[test]
fn sstv_radio_image_decode_roundtrip_and_am_fm_cases() {
    use sg_rt::nodes::radio_image::{pattern_rgb, PROTOCOLS};
    use sg_rt::ui::presets;

    let spec = PROTOCOLS[0];
    let total_s = spec.frame_sync_ms / 1000.0
        + spec.height as f64 * (spec.sync_ms + 3.0 * spec.ch_ms) / 1000.0;

    // 1) 副载波直连解码：逐行还原的彩色图案应接近源图案
    let p = proj(
        "sstv_roundtrip",
        vec![
            node("src", "sstv_gen", json!({ "mode": "fast", "picture": "bars", "amp": 0.5, "fs": 48000.0 })),
            node("dec", "radio_image_decoder", json!({ "protocol": "fast", "picture_mode": "sstv", "gain": 1.0, "lpf_hz": 700.0 })),
        ],
        &[("src", "out", "dec", "in")],
    );
    let mut g = GraphRt::build(&p, &[], None).expect("SSTV 直连案例应能编译");
    // 多跑 30 ms（小于 120 ms 帧同步），确保第一帧完整呈现且未被下一帧同步清空
    let slices = ((total_s * 1000.0 + 30.0) / g.slice_ms()).ceil() as usize;
    for _ in 0..slices {
        g.step();
    }
    let mut tel = Telemetry::default();
    g.collect(&mut tel);
    let img = tel.images.get("dec").expect("无线图像解码器应回传还原画面");
    assert_eq!((img.width, img.height), (spec.width, spec.height));
    assert!(img.frames >= 1, "应至少完成一帧：{}", img.frames);
    assert!(img.sync_quality > 0.35, "同步质量偏低：{:.2}", img.sync_quality);
    let orig = pattern_rgb("bars", spec.width, spec.height);
    assert_eq!(img.rgb.len(), orig.len());
    let mae = img.rgb.iter().zip(orig.iter())
        .map(|(a, b)| (*a as f64 - *b as f64).abs())
        .sum::<f64>() / orig.len() as f64;
    assert!(mae < 35.0, "SSTV 编解码往返平均像素误差过大：{mae:.1}");

    // 2) AM 与 FM 案例：从已调 + 加噪信道端到端还原图像
    for (case, picture) in [("AM 无线电图像传输", "bars"), ("FM 无线电图像传输", "testcard")] {
        let p = presets::by_name(case);
        assert_eq!(p.name, case);
        assert!(presets::PRESETS.iter().any(|(label, _)| *label == case));
        assert!(p.nodes.iter().all(|n| n.name.is_none()), "预设节点不应写死静态名称");
        let mut g = GraphRt::build(&p, &[], None).unwrap_or_else(|e| panic!("{case} 应能编译：{e:?}"));
        let slices = ((total_s * 1000.0 + 30.0) / g.slice_ms()).ceil() as usize;
        for _ in 0..slices {
            g.step();
        }
        let mut tel = Telemetry::default();
        g.collect(&mut tel);
        let img = tel.images.get("decoder").unwrap_or_else(|| panic!("{case} 应输出解码图像"));
        assert_eq!((img.width, img.height), (spec.width, spec.height));
        assert!(img.frames >= 1, "{case} 应完成一帧");
        assert!(img.sync_quality > 0.2, "{case} 同步质量偏低：{:.2}", img.sync_quality);
        let orig = pattern_rgb(picture, spec.width, spec.height);
        let mae = img.rgb.iter().zip(orig.iter())
            .map(|(a, b)| (*a as f64 - *b as f64).abs())
            .sum::<f64>() / orig.len() as f64;
        assert!(mae < 45.0, "{case} 图像还原误差过大：{mae:.1}");
    }
}

/// 李萨如图形：目录模式与可调采样参数、立体声 L/R、单声道延迟轨迹与复信号 I/Q 均应生成连续 XY 轨迹。
#[test]
fn lissajous_mode_generates_xy_trajectories() {
    let def = sg_rt::engine::catalog::node_def("analyzer").expect("analyzer catalog");
    let mode = def.params.iter().find(|p| p.key == "mode").expect("mode param");
    assert!(mode.options.as_ref().unwrap().iter().any(|o| o == &json!("lissajous")), "应含李萨如图形模式");
    assert!(mode.option_labels.as_ref().unwrap().iter().any(|l| l == "李萨如图形"), "应有中文标签");
    assert!(def.params.iter().any(|p| p.key == "lissajous_points"));
    assert!(def.params.iter().any(|p| p.key == "lissajous_delay"));

    // 1) 立体声 90° 相位差：X/Y 轨迹接近圆，两个轴都有明显动态范围
    let stereo = proj(
        "liss-stereo",
        vec![
            node(
                "h",
                "hum_gen",
                json!({
                    "freq": 100.0, "level": 0.5, "h2": 0.0, "h3": 0.0, "h4": 0.0,
                    "phase_deg": 0.0, "lr_phase_deg": 90.0, "fs": 48000.0, "channels": 2
                }),
            ),
            node(
                "scope",
                "analyzer",
                json!({ "mode": "lissajous", "lissajous_points": 512, "lissajous_delay": 0 }),
            ),
        ],
        &[("h", "out", "scope", "in")],
    );
    let mut g = GraphRt::build(&stereo, &[], None).expect("stereo build");
    for _ in 0..40 {
        g.step();
    }
    let mut tel = Telemetry::default();
    g.collect(&mut tel);
    let d = tel.analyzers.get("scope").expect("stereo lissajous telemetry");
    assert_eq!(d.lissajous.len(), 512, "点数应受 lissajous_points 限制");
    let x_span = d.lissajous.iter().map(|p| p[0]).fold((f32::INFINITY, f32::NEG_INFINITY), |(a, b), v| (a.min(v), b.max(v)));
    let y_span = d.lissajous.iter().map(|p| p[1]).fold((f32::INFINITY, f32::NEG_INFINITY), |(a, b), v| (a.min(v), b.max(v)));
    assert!(x_span.1 - x_span.0 > 0.4 && y_span.1 - y_span.0 > 0.4, "立体声 X/Y 幅度过小：{x_span:?} {y_span:?}");
    let xy_corr = d.lissajous.iter()
        .map(|p| (p[0] * p[1]) as f64)
        .sum::<f64>() / d.lissajous.len() as f64;
    assert!(xy_corr.abs() < 0.2, "90° 相位差应近似正交（圆），相关 {xy_corr:.3}");

    // 2) 单声道延迟：1000 Hz 正弦 + 12 样点延迟 ≈ 90° 相位差，形成近似圆/椭圆轨迹
    let mono = proj(
        "liss-mono",
        vec![
            node(
                "gen",
                "wave_gen",
                json!({ "waveform": "sine", "freq": 1000.0, "amp": 0.6, "fs": 48000.0, "channels": 1 }),
            ),
            node(
                "scope",
                "analyzer",
                json!({ "mode": "lissajous", "lissajous_points": 512, "lissajous_delay": 12 }),
            ),
        ],
        &[("gen", "out", "scope", "in")],
    );
    let mut g = GraphRt::build(&mono, &[], None).expect("mono build");
    for _ in 0..40 {
        g.step();
    }
    let mut tel = Telemetry::default();
    g.collect(&mut tel);
    let d = tel.analyzers.get("scope").expect("mono lissajous telemetry");
    assert_eq!(d.lissajous.len(), 512);
    let xy_corr = d.lissajous.iter()
        .map(|p| (p[0] * p[1]) as f64)
        .sum::<f64>() / d.lissajous.len() as f64;
    assert!(xy_corr.abs() < 0.25, "单声道延迟 90° 应形成非退化椭圆，相关 {xy_corr:.3}");

    // 3) 复信号：X/Y 直接取 I/Q
    let iq = proj(
        "liss-iq",
        vec![
            node("qam", "qam_gen", json!({ "modulation": "16qam", "symbol_rate": 800.0, "fs": 48000.0, "amp": 0.5 })),
            node(
                "scope",
                "analyzer",
                json!({ "mode": "lissajous", "lissajous_points": 512 }),
            ),
        ],
        &[("qam", "out", "scope", "in")],
    );
    let mut g = GraphRt::build(&iq, &[], None).expect("iq build");
    for _ in 0..40 {
        g.step();
    }
    let mut tel = Telemetry::default();
    g.collect(&mut tel);
    let d = tel.analyzers.get("scope").expect("iq lissajous telemetry");
    assert_eq!(d.lissajous.len(), 512);
    let x_span = d.lissajous.iter().map(|p| p[0]).fold((f32::INFINITY, f32::NEG_INFINITY), |(a, b), v| (a.min(v), b.max(v)));
    assert!(x_span.1 - x_span.0 > 0.2, "复信号 I 分量动态过小：{x_span:?}");
    assert!(d.lissajous.iter().any(|p| p[1].abs() > 0.05), "复信号 Q 分量不应恒为零");
}

/// 波形记录器与 3D 时域频谱图：持续累积波形与瀑布行，时间轴一直涨，重建（复位）后清空。
#[test]
fn recorder_and_spectrogram3d_record_continuously_and_reset_clears() {
    for ty in ["recorder", "spectrogram3d"] {
        let def = sg_rt::engine::catalog::node_def(ty).expect("目录应含新输出节点");
        assert_eq!(def.category, "output");
        assert!(def.outputs.is_empty());
        let p = proj(
            "rec",
            vec![
                node(
                    "gen",
                    "wave_gen",
                    json!({ "waveform": "sine", "freq": 440.0, "amp": 0.5, "fs": 48000.0, "channels": 1 }),
                ),
                node("sink", ty, json!({ "record_rate": 4000.0, "fft_size": 512, "wf_cols": 64 })),
            ],
            &[("gen", "out", "sink", "in")],
        );
        let mut g = GraphRt::build(&p, &[], None).expect("build");
        for _ in 0..100 {
            g.step();
        }
        let mut tel = Telemetry::default();
        g.collect(&mut tel);
        let d = tel.recordings.get("sink").unwrap_or_else(|| panic!("{ty} 应发布录制数据"));
        let dur1 = d.duration_s;
        assert!((dur1 - 0.5).abs() < 0.05, "{ty} 时长 {dur1}");
        assert!(d.coarse_len > 1000, "{ty} 长时波形点数 {}", d.coarse_len);
        assert!(d.fine.len() > 10000, "{ty} 应保留原始样点细节 {}", d.fine.len());
        let row0 = d.waterfall_row(0).unwrap_or_else(|| panic!("{ty} 应生成瀑布 / 3D 频谱行"));
        assert_eq!(row0.len(), 64);
        for _ in 0..100 {
            g.step();
        }
        let mut tel = Telemetry::default();
        g.collect(&mut tel);
        let d = tel.recordings.get("sink").unwrap();
        assert!(d.duration_s > dur1 + 0.45, "{ty} 时间轴应一直增长");
        assert!(d.coarse_len > 3900, "{ty} 旧波形不应被清空");
        let ver2 = d.version;
        // 模拟「复位」：重新构建引擎，全部 Processor 状态从零开始
        let mut g2 = GraphRt::build(&p, &[], None).expect("rebuild");
        g2.step();
        let mut tel = Telemetry::default();
        g2.collect(&mut tel);
        let d2 = tel.recordings.get("sink").unwrap();
        assert!(d2.duration_s < 0.05, "{ty} 复位后应清空重录：{}", d2.duration_s);
        assert!(d2.version < ver2);
    }
}

/// 瀑布历史无限：超过 512 行仍完整保留最早行，Arc 分块快照不受后续写入影响。
#[test]
fn recorder_waterfall_history_is_unbounded() {
    let p = proj(
        "unbounded",
        vec![
            node(
                "gen",
                "wave_gen",
                json!({ "waveform": "sine", "freq": 440.0, "amp": 0.5, "fs": 48000.0, "channels": 1 }),
            ),
            node("rec", "recorder", json!({ "record_rate": 4000.0, "fft_size": 512, "wf_cols": 32 })),
        ],
        &[("gen", "out", "rec", "in")],
    );
    let mut g = GraphRt::build(&p, &[], None).expect("build");
    let mut early_snapshot = None;
    for k in 0..2200 {
        g.step();
        if k == 200 {
            let mut t = Telemetry::default();
            g.collect(&mut t);
            early_snapshot = Some(t.recordings.get("rec").unwrap().clone());
        }
    }
    let mut t = Telemetry::default();
    g.collect(&mut t);
    let d = t.recordings.get("rec").unwrap();
    let n = d.waterfall_len();
    assert!(n > 512, "瀑布历史应无限增长，实际仅 {n} 行");
    assert_eq!(d.waterfall_range(0, n).count(), n, "range 迭代应与总行数一致");
    assert_eq!(d.waterfall_range(100, 150).count(), 50);
    let early = early_snapshot.unwrap();
    assert_eq!(
        d.waterfall_row(0).unwrap(),
        early.waterfall_row(0).unwrap(),
        "最早瀑布行应完整保留（历史无限、Arc 共享）"
    );
}

/// 3D 视图右键拖动旋转：偏航 / 俯仰随拖动增量变化并正确限幅。
#[test]
fn spec3d_right_drag_rotates_view() {
    let mut v = sg_rt::ui::spec3d_ui::Spec3DView::default();
    let (y0, p0) = (v.yaw, v.pitch);
    sg_rt::ui::spec3d_ui::rotate_by_drag(&mut v, egui::vec2(60.0, -40.0));
    assert!(v.yaw > y0 && v.pitch > p0, "右键拖动应改变视角：{:?}", (v.yaw, v.pitch));
    sg_rt::ui::spec3d_ui::rotate_by_drag(&mut v, egui::vec2(1000.0, 1000.0));
    assert_eq!(v.yaw, 180.0, "偏航应支持到 ±180°");
    assert_eq!(v.pitch, 0.0, "俯仰下限为 0°");
    sg_rt::ui::spec3d_ui::rotate_by_drag(&mut v, egui::vec2(0.0, -1000.0));
    assert_eq!(v.pitch, 90.0, "俯仰应支持到 90°");
}

/// 3D 时域频谱图滚轮缩放：默认 1.0，向上滚放大、向下滚缩小，并限幅在 [0.35, 3.2]。
#[test]
fn spec3d_wheel_zooms_view() {
    let mut v = sg_rt::ui::spec3d_ui::Spec3DView::default();
    assert_eq!(v.zoom, 1.0);
    sg_rt::ui::spec3d_ui::zoom_by_scroll(&mut v, 120.0);
    assert!(v.zoom > 1.0, "向上滚应放大：{}", v.zoom);
    let up = v.zoom;
    sg_rt::ui::spec3d_ui::zoom_by_scroll(&mut v, -120.0);
    assert!(v.zoom < up, "向下滚应缩小：{}", v.zoom);
    for _ in 0..50 {
        sg_rt::ui::spec3d_ui::zoom_by_scroll(&mut v, 500.0);
    }
    assert_eq!(v.zoom, sg_rt::ui::spec3d_ui::ZOOM_MAX);
    for _ in 0..50 {
        sg_rt::ui::spec3d_ui::zoom_by_scroll(&mut v, -500.0);
    }
    assert_eq!(v.zoom, sg_rt::ui::spec3d_ui::ZOOM_MIN);
    sg_rt::ui::spec3d_ui::reset_view(&mut v);
    assert_eq!(v.zoom, 1.0);
    assert_eq!(v.yaw, sg_rt::ui::spec3d_ui::DEFAULT_YAW);
    assert_eq!(v.pitch, sg_rt::ui::spec3d_ui::DEFAULT_PITCH);
}

/// 3D 视图记录深度：默认只保留最近 depth_s 秒的瀑布行窗口，录制不足深度时显示全部。
#[test]
fn spec3d_depth_axis_is_fixed_scale() {
    use sg_rt::engine::RecorderData;
    use sg_rt::ui::spec3d_ui::{depth_grid_times, DepthAxis, Spec3DView, DEFAULT_DEPTH_S};
    let mk = |rows: usize, hop: f64| {
        let mut d = RecorderData::default();
        d.wf_rows = rows;
        d.wf_hop_s = hop;
        d.duration_s = rows as f64 * hop;
        d
    };
    let v = Spec3DView::default();
    assert_eq!(v.depth_s, DEFAULT_DEPTH_S);
    // 100 行 × 0.1 s：最新行时刻 9.9 s；固定深度 2 s 时纵深恒对应 7.9…9.9 s
    let ax = DepthAxis::new(&mk(100, 0.1), 2.0);
    assert!((ax.t_new - 9.9).abs() < 1e-9);
    assert!((ax.z_at(9.9) - 0.5).abs() < 1e-9);
    assert!((ax.z_at(7.9) + 0.5).abs() < 1e-5);
    assert!((ax.row_at(0.5) - 99.0).abs() < 1e-6);
    assert!((ax.row_at(-0.5) - 79.0).abs() < 1e-6);
    assert!((ax.data_z_start() + 0.5).abs() < 1e-6);
    // 录制不足深度：旧数据不拉伸铺满纵深，只占前缘一段（后段留空）
    let short = DepthAxis::new(&mk(20, 0.1), 10.0); // t_new = 1.9 s
    assert!((short.data_z_start() - (0.5 - 1.9 / 10.0)).abs() < 1e-5);
    assert!(short.data_z_start() > -0.5 && short.data_z_start() < 0.5);
    // 采样时刻锚定绝对时间：新行到来后已有格点时刻不变，只沿纵深匀速后退（不重采样跳变）
    let a1 = DepthAxis::new(&mk(100, 0.1), 2.0);
    let a2 = DepthAxis::new(&mk(101, 0.1), 2.0);
    let g1 = depth_grid_times(&a1, 21);
    let g2 = depth_grid_times(&a2, 21);
    assert_eq!(g1.len(), 21);
    assert!((g1[0] - 7.9).abs() < 1e-9 && (g1[20] - 9.9).abs() < 1e-9);
    assert_eq!(g2.len(), 21);
    assert!((g2[0] - 8.0).abs() < 1e-9 && (g2[20] - 10.0).abs() < 1e-9);
    for t in [8.0, 8.5, 9.0, 9.5] {
        assert!(g1.iter().any(|&x| (x - t).abs() < 1e-9), "旧格点 {t} 应保留");
        assert!(g2.iter().any(|&x| (x - t).abs() < 1e-9), "旧格点 {t} 应保留");
        assert!(
            (a2.z_at(t) - a1.z_at(t) + 0.1 / 2.0).abs() < 1e-4,
            "旧格点在新增一行后应只后退半格：{t}"
        );
    }
    // 空历史安全
    let empty = RecorderData::default();
    let eax = DepthAxis::new(&empty, 5.0);
    assert_eq!(eax.row_at(0.5), 0.0);
    assert!(depth_grid_times(&eax, 48).is_empty());
}

/// 八度升降处理：升八度频率 ×2、降八度 ÷2，时长保持不变，mix=0 为原声直通。
#[test]
fn octave_shift_doubles_and_halves_frequency() {
    for (params, want) in [
        (json!({ "direction": "up", "octaves": 1.0, "mix": 1.0, "gain": 1.0 }), 880.0),
        (json!({ "direction": "down", "octaves": 1.0, "mix": 1.0, "gain": 1.0 }), 220.0),
        (json!({ "direction": "up", "octaves": 1.0, "mix": 0.0, "gain": 1.0 }), 440.0),
    ] {
        let p = proj(
            "oct",
            vec![
                node(
                    "gen",
                    "wave_gen",
                    json!({ "waveform": "sine", "freq": 440.0, "amp": 0.4, "fs": 48000.0, "channels": 1 }),
                ),
                node("oct", "octave_shift", params.clone()),
                node("out", "device_output", json!({ "gain_db": 0.0 })),
            ],
            &[("gen", "out", "oct", "in"), ("oct", "out", "out", "in")],
        );
        let (mix, frames) = sine_gain_out(&p, 120);
        assert_eq!(frames, 120 * 240, "输出时长应与输入一致");
        let seg: Vec<f32> = left(&mix)[2400..].to_vec();
        let f = est_freq(&seg, 48000.0);
        assert!((f - want).abs() < 12.0, "参数 {params} 输出频率 {f:.1} Hz，期望 {want} Hz");
    }
    let def = sg_rt::engine::catalog::node_def("octave_shift").unwrap();
    assert_eq!(def.category, "process");
    assert!(sg_rt::ui::taxonomy::TOP_GROUPS
        .iter()
        .find(|g| g.id == "audio")
        .map(|g| g.subcats.iter().any(|s| s.entries.iter().any(|e| e.ty == "octave_shift")))
        .unwrap_or(false));
}

/// AM / FM 调制与解调四个案例：全部可构建运行，已调频谱在载波处有峰，解调输出还原 440 Hz 声音。
#[test]
fn am_fm_modulation_and_demodulation_four_cases() {
    let _guard = AUDIO_BUS_TEST_LOCK.lock().unwrap();
    use sg_rt::ui::presets;
    use sg_rt::ui::widgets;

    for (case, carrier) in [
        ("AM 调制（音频→已调信号）", 12000.0),
        ("FM 调制（音频→已调信号）", 16000.0),
    ] {
        assert!(presets::PRESETS.iter().any(|(label, _)| *label == case));
        let p = presets::by_name(case);
        assert!(p.nodes.iter().all(|n| n.name.is_none()));
        let mut g = GraphRt::build(&p, &[], None).unwrap_or_else(|e| panic!("{case} 应能编译：{e:?}"));
        let a = sg_rt::engine::compile::analyze(&p);
        assert!(a.ok, "{case} 应无编译错误：{:?}", a.diagnostics);
        for _ in 0..60 {
            g.step();
        }
        let mut tel = Telemetry::default();
        g.collect(&mut tel);
        let d = tel.analyzers.get("spec").expect("{case} 应输出频谱");
        let (f, db) = widgets::spectrum_peak(d, 48000.0).expect("{case} 应有主峰");
        if case.starts_with("AM") {
            assert!((f - carrier).abs() < 600.0, "{case} 主峰 {f:.0} Hz 期望 {carrier:.0} Hz");
        } else {
            // 单音 FM 的载波分量会被 Bessel 函数抑制，主峰落在载波 ± 频偏的边带内
            assert!((f - carrier).abs() < 6000.0, "{case} 主峰 {f:.0} Hz 应落在 {carrier:.0} Hz 附近边带");
        }
        assert!(db > -60.0, "{case} 主峰过低 {db:.1} dB");
    }

    for case in ["AM 解调（已调信号→声音）", "FM 解调（已调信号→声音）"] {
        assert!(presets::PRESETS.iter().any(|(label, _)| *label == case));
        let p = presets::by_name(case);
        assert!(p.nodes.iter().all(|n| n.name.is_none()));
        let mut g = GraphRt::build(&p, &[], None).unwrap_or_else(|e| panic!("{case} 应能编译：{e:?}"));
        for _ in 0..80 {
            g.step();
        }
        let mut tel = Telemetry::default();
        g.collect(&mut tel);
        let d = tel.analyzers.get("scope").expect("{case} 应输出解调波形");
        let f = est_freq(&d.time, 48000.0);
        assert!((f - 440.0).abs() < 25.0, "{case} 解调频率 {f:.1} Hz 期望 440 Hz");
    }
}

/// 系统内部声音输入（WASAPI loopback）：目录与菜单接入、独立环回采集总线、与麦克风输入互不串扰。
#[test]
fn system_audio_input_uses_independent_loopback_bus() {
    let _guard = AUDIO_BUS_TEST_LOCK.lock().unwrap();
    let def = sg_rt::engine::catalog::node_def("system_audio_input").expect("目录应包含该系统输入节点");
    assert_eq!(def.category, "input");
    assert_eq!(def.name, "系统内部声音输入");
    assert!(def.params.iter().any(|q| q.key == "gain_db"));
    for group in ["input", "audio"] {
        assert!(sg_rt::ui::taxonomy::TOP_GROUPS
            .iter()
            .find(|g| g.id == group)
            .map(|g| g.subcats.iter().any(|s| s.entries.iter().any(|e| e.ty == "system_audio_input")))
            .unwrap_or(false), "{group} 分类应包含系统内部声音输入");
    }

    // 环回总线：440 Hz 立体声交织；麦克风总线：880 Hz 单声道
    let (mut lp_prod, lp_cons) = rtrb::RingBuffer::<f32>::new(96000);
    for i in 0..48000usize {
        let x = (2.0 * std::f64::consts::PI * 440.0 * i as f64 / 48000.0).sin() as f32 * 0.4;
        let _ = lp_prod.push(x);
        let _ = lp_prod.push(x);
    }
    let (mut mic_prod, mic_cons) = rtrb::RingBuffer::<f32>::new(96000);
    for i in 0..48000usize {
        let x = (2.0 * std::f64::consts::PI * 880.0 * i as f64 / 48000.0).sin() as f32 * 0.4;
        let _ = mic_prod.push(x);
    }
    sg_rt::bus::install_loopback(lp_cons, 48000.0, 2);
    sg_rt::bus::install_input(mic_cons, 48000.0, 1);
    assert_eq!(sg_rt::bus::loopback_status(), Some((48000.0, 2)));
    assert_eq!(sg_rt::bus::input_status(), Some((48000.0, 1)));

    let p = proj(
        "sys_audio",
        vec![
            node("sys", "system_audio_input", json!({ "gain_db": 0.0, "fs": 48000.0, "channels": 2 })),
            node("mic", "audio_input", json!({ "gain_db": 0.0, "fs": 48000.0, "channels": 1 })),
            node("sys_scope", "analyzer", json!({ "mode": "time", "time_points": 2048 })),
            node("mic_scope", "analyzer", json!({ "mode": "time", "time_points": 2048 })),
        ],
        &[("sys", "out", "sys_scope", "in"), ("mic", "out", "mic_scope", "in")],
    );
    let a = compile::analyze(&p);
    assert!(a.ok, "应无编译错误：{:?}", a.diagnostics);
    let mut g = GraphRt::build(&p, &[], None).expect("build");
    for _ in 0..30 {
        g.step();
    }
    let mut tel = Telemetry::default();
    g.collect(&mut tel);
    sg_rt::bus::clear_loopback();
    sg_rt::bus::clear_input();

    let sys_wave = &tel.analyzers.get("sys_scope").expect("系统输入波形").time;
    let mic_wave = &tel.analyzers.get("mic_scope").expect("麦克风输入波形").time;
    let f_sys = est_freq(&sys_wave[1200..], 48000.0);
    let f_mic = est_freq(&mic_wave[1200..], 48000.0);
    assert!((f_sys - 440.0).abs() < 12.0, "环回输入频率 {f_sys:.1} Hz，期望 440 Hz");
    assert!((f_mic - 880.0).abs() < 12.0, "麦克风输入频率 {f_mic:.1} Hz，期望 880 Hz");

    let preset = sg_rt::ui::presets::by_name("系统内部声音观测");
    assert!(sg_rt::ui::presets::PRESETS.iter().any(|(label, _)| *label == "系统内部声音观测"));
    assert!(preset.nodes.iter().any(|n| n.ty == "system_audio_input"));
    assert!(compile::analyze(&preset).ok);
}

/// 音程编辑器新增「音程」输出（音程数据），五度图节点实时接收并累计历史。
#[test]
fn melody_editor_emits_interval_data_and_fifth_circle_tracks_history() {
    let notes = json!([
        { "start": 0.0, "dur": 0.5, "midi": 69 },
        { "start": 0.5, "dur": 0.5, "midi": 73 }
    ]);
    let p = proj(
        "音程编辑器 → 五度图",
        vec![
            node("gen", "wave_gen", json!({ "waveform": "sine", "freq": 440.0, "amp": 0.3, "fs": 48000.0, "channels": 1 })),
            node("mel", "melody_editor", json!({ "notes": notes, "base_midi": 69, "length_s": 1.0, "loop": true, "fade_ms": 8.0, "gain": 0.8 })),
            node("fc", "fifth_circle", json!({ "root_midi": 69, "decay": 0.985, "show_names": true })),
        ],
        &[("gen", "out", "mel", "in"), ("mel", "pitch", "fc", "in")],
    );
    let a = compile::analyze(&p);
    assert!(a.ok, "音程数据连线应合法：{:?}", a.diagnostics);
    assert_eq!(a.nodes["mel"].outputs["pitch"].as_ref().unwrap().kind, SampleKind::Interval);
    assert_eq!(a.nodes["mel"].outputs["out"].as_ref().unwrap().kind, SampleKind::Stream);

    // 负例：采样流不可直连音程数据输入
    let bad = proj(
        "非法连线",
        p.nodes.clone(),
        &[("gen", "out", "mel", "in"), ("mel", "out", "fc", "in")],
    );
    assert!(!compile::analyze(&bad).ok, "采样流连到音程输入必须报错");

    let mut g = GraphRt::build(&p, &[], None).expect("build");
    for _ in 0..60 {
        g.step();
    }
    let mut tel = Telemetry::default();
    g.collect(&mut tel);
    let fc = tel.fifths.get("fc").expect("五度图遥测");
    assert!(fc.current.active, "第一个音符应有效");
    assert_eq!(fc.current.midi, 69, "A4 应为 69");
    assert_eq!(fc.current.semitone, 0, "相对参考音 A4 为纯一度");
    assert!(fc.weights[9] > 0.2, "A 音级应有历史强度");

    // 越过 0.5 s 音符边界 → C#5（+4 半音，大三度）
    for _ in 0..50 {
        g.step();
    }
    g.collect(&mut tel);
    let fc = tel.fifths.get("fc").expect("五度图遥测");
    assert_eq!(fc.current.midi, 73, "第二个音符应为 C#5");
    assert_eq!(fc.current.semitone, 4, "相对 A4 为 +4 半音");
    assert!(fc.weights[1] > 0.05, "C# 音级应有历史强度");
    assert!(fc.trail.len() >= 2, "应记录音高轨迹");
}

/// 「最接近音程」处理节点：由基频估计输出相对参考音最近的半音与音分偏差。
#[test]
fn nearest_interval_detects_closest_interval_from_signal() {
    // E5 = 659.255 Hz，相对参考音 A4 (69) = +7 半音（纯五度）
    let p = proj(
        "信号 → 最接近音程 → 五度图",
        vec![
            node("gen", "wave_gen", json!({ "waveform": "sine", "freq": 659.255, "amp": 0.35, "fs": 48000.0, "channels": 1 })),
            node("det", "nearest_interval", json!({ "ref_midi": 69, "min_freq": 80.0, "max_freq": 1600.0, "threshold": 0.008, "yin_threshold": 0.18, "smooth": 0.6 })),
            node("fc", "fifth_circle", json!({ "root_midi": 69, "decay": 0.985, "show_names": true })),
        ],
        &[("gen", "out", "det", "in"), ("det", "out", "fc", "in")],
    );
    let a = compile::analyze(&p);
    assert!(a.ok, "应无编译错误：{:?}", a.diagnostics);
    let mut g = GraphRt::build(&p, &[], None).expect("build");
    for _ in 0..60 {
        g.step();
    }
    let mut tel = Telemetry::default();
    g.collect(&mut tel);
    let fc = tel.fifths.get("fc").expect("五度图遥测");
    assert!(fc.current.active, "检测到有效基频");
    assert_eq!(fc.current.midi, 76, "659.255 Hz 最接近 E5 (MIDI 76)，实际 {}", fc.current.midi);
    assert_eq!(fc.current.semitone, 7, "相对 A4 应为纯五度 +7");
    assert!(fc.current.cents.abs() < 15.0, "音分偏差应很小，实际 {:.1}¢", fc.current.cents);
    assert!(fc.current.confidence > 0.5, "纯音置信度应较高：{:.2}", fc.current.confidence);
    assert!(fc.weights[4] > 0.2, "E 音级应有历史强度");
    let r = tel.readings.get("det").expect("检测节点读数");
    assert_eq!(r.get("半音距离").copied(), Some(7.0));

    // 静音时判定为休止
    let silent = proj(
        "静音输入",
        vec![
            node("gen", "wave_gen", json!({ "waveform": "sine", "freq": 440.0, "amp": 0.0, "fs": 48000.0, "channels": 1 })),
            node("det", "nearest_interval", json!({ "ref_midi": 69 })),
        ],
        &[("gen", "out", "det", "in")],
    );
    let mut g2 = GraphRt::build(&silent, &[], None).expect("build");
    for _ in 0..40 {
        g2.step();
    }
    g2.collect(&mut tel);
    assert!(!tel.readings.get("det").unwrap().contains_key("最接近音高"), "静音不应输出音高");
}

/// 目录 / 菜单 / 案例：五度图与最接近音程均可发现并编译运行。
#[test]
fn fifth_circle_nodes_catalog_menu_and_preset() {
    use sg_rt::ui::taxonomy::TOP_GROUPS;

    let nd = sg_rt::engine::catalog::node_def("nearest_interval").expect("目录应有最接近音程");
    assert_eq!(nd.category, "process");
    assert_eq!(nd.inputs[0].kind, "stream");
    assert_eq!(nd.outputs[0].kind, "interval");
    let fd = sg_rt::engine::catalog::node_def("fifth_circle").expect("目录应有五度图");
    assert_eq!(fd.category, "output");
    assert_eq!(fd.inputs[0].kind, "interval");
    assert!(fd.outputs.is_empty());

    let entries: Vec<_> = TOP_GROUPS.iter().flat_map(|g| g.subcats.iter().flat_map(|s| s.entries.iter())).collect();
    assert!(entries.iter().any(|e| e.ty == "nearest_interval"));
    assert!(entries.iter().any(|e| e.ty == "fifth_circle"));

    assert!(sg_rt::ui::presets::PRESETS.iter().any(|(label, _)| *label == "五度图与音程检测"));
    let p = sg_rt::ui::presets::by_name("五度图与音程检测");
    assert!(p.nodes.iter().any(|n| n.ty == "melody_editor"));
    assert!(p.nodes.iter().any(|n| n.ty == "nearest_interval"));
    assert_eq!(p.nodes.iter().filter(|n| n.ty == "fifth_circle").count(), 2);
    let a = compile::analyze(&p);
    assert!(a.ok, "案例应无编译错误：{:?}", a.diagnostics);
    let mut g = GraphRt::build(&p, &[], None).expect("build");
    for _ in 0..40 {
        g.step();
    }
    let mut tel = Telemetry::default();
    g.collect(&mut tel);
    assert!(tel.fifths.contains_key("f_editor") && tel.fifths.contains_key("f_det"));
    assert_eq!(sg_rt::nodes::interval::interval_name(7), "纯五度");
    assert_eq!(sg_rt::nodes::interval::interval_name(4), "大三度");
    assert_eq!(sg_rt::nodes::interval::FIFTH_ORDER[1], 7);
}

/// 五度图「暂留」「变化连线」「连线保留数量」：记录相邻音程的连线并按上限淘汰最旧。
#[test]
fn fifth_circle_persist_and_transition_links() {
    let notes = json!([
        { "start": 0.0, "dur": 0.25, "midi": 69 },
        { "start": 0.25, "dur": 0.25, "midi": 73 },
        { "start": 0.50, "dur": 0.25, "midi": 76 },
        { "start": 0.75, "dur": 0.25, "midi": 81 }
    ]);
    let make = |fc_params: serde_json::Value| {
        proj(
            "五度图变化连线",
            vec![
                node("gen", "wave_gen", json!({ "waveform": "sine", "freq": 440.0, "amp": 0.3, "fs": 48000.0, "channels": 1 })),
                node("mel", "melody_editor", json!({ "notes": notes, "base_midi": 69, "length_s": 1.0, "loop": true, "fade_ms": 8.0, "gain": 0.8 })),
                node("fc", "fifth_circle", fc_params),
            ],
            &[("gen", "out", "mel", "in"), ("mel", "pitch", "fc", "in")],
        )
    };

    // 暂留开启 + 弧线变化连线，仅保留最近 2 条
    let p = make(json!({ "root_midi": 69, "persist": true, "link_mode": 2, "link_keep": 2, "decay": 0.99 }));
    assert!(compile::analyze(&p).ok);
    let mut g = GraphRt::build(&p, &[], None).expect("build");
    for _ in 0..170 {
        g.step();
    }
    let mut tel = Telemetry::default();
    g.collect(&mut tel);
    let fc = tel.fifths.get("fc").expect("五度图遥测");
    assert!(fc.persist && fc.link_mode == 2 && fc.link_keep == 2);
    assert_eq!(fc.links.len(), 2, "应只保留最近 2 条连线");
    assert!(fc.link_count >= 3, "至少发生 3 次音程变化，实际 {}", fc.link_count);
    let last = fc.links.last().unwrap();
    assert_eq!(last.semitone, 5, "最近一次应为 +5 半音（E5 → A5）");
    assert_eq!(last.from_midi, 76);
    assert_eq!(last.to_midi, 81);
    assert!(fc.weights.iter().any(|&w| w > 0.1), "暂留应有历史余辉");

    // 关闭暂留：历史强度与旧连线每帧清空，只留最新一条
    let p2 = make(json!({ "root_midi": 69, "persist": false, "link_mode": 1, "link_keep": 16 }));
    let mut g2 = GraphRt::build(&p2, &[], None).expect("build");
    for _ in 0..70 {
        g2.step();
    }
    g2.collect(&mut tel);
    let fc2 = tel.fifths.get("fc").expect("五度图遥测");
    assert!(!fc2.persist);
    assert!(fc2.links.len() <= 1, "不暂留时最多只有最新一条变化连线");
    let active = fc2.weights.iter().filter(|&&w| w > 0.01).count();
    assert!(active <= 1, "不暂留时只有当前音级有强度，实际 {active}");

    // 关闭变化连线模式：不产生连线
    let p3 = make(json!({ "root_midi": 69, "persist": true, "link_mode": 0, "link_keep": 16 }));
    let mut g3 = GraphRt::build(&p3, &[], None).expect("build");
    for _ in 0..120 {
        g3.step();
    }
    g3.collect(&mut tel);
    let fc3 = tel.fifths.get("fc").expect("五度图遥测");
    assert!(fc3.links.is_empty() && fc3.link_count == 0);
}

/// 音程缓存器：把持续算出的接近音程按时间与时长记成音符片段（音程编辑器的反算）。
#[test]
fn interval_buffer_records_interval_sequence_for_melody_reconstruction() {
    let notes = json!([
        { "start": 0.0, "dur": 0.25, "midi": 69 },
        { "start": 0.25, "dur": 0.25, "midi": 73 },
        { "start": 0.50, "dur": 0.25, "midi": 76 }
    ]);
    let p = proj(
        "音程编辑器 → 音程缓存器",
        vec![
            node("gen", "wave_gen", json!({ "waveform": "sine", "freq": 440.0, "amp": 0.3, "fs": 48000.0, "channels": 1 })),
            node("mel", "melody_editor", json!({ "notes": notes, "base_midi": 69, "length_s": 0.75, "loop": false, "fade_ms": 8.0, "gain": 0.8 })),
            node("buf", "interval_buffer", json!({ "min_conf": 0.35, "hold_ms": 100, "max_notes": 64 })),
        ],
        &[("gen", "out", "mel", "in"), ("mel", "pitch", "buf", "in")],
    );
    let a = compile::analyze(&p);
    assert!(a.ok, "音程数据可直连缓存器：{:?}", a.diagnostics);
    let mut g = GraphRt::build(&p, &[], None).expect("build");
    for _ in 0..180 {
        g.step();
    }
    let mut tel = Telemetry::default();
    g.collect(&mut tel);
    let buf = tel.interval_buffers.get("buf").expect("音程缓存器遥测");
    let got: Vec<(u8, i32)> = buf.notes.iter().map(|n| (n.midi, n.semitone)).collect();
    assert_eq!(got, vec![(69, 0), (73, 4), (76, 7)], "应还原 3 个音符，实际 {got:?}");
    assert!((buf.notes[0].dur_s() - 0.25).abs() < 0.04, "音符时长应接近 0.25s");
    assert!(buf.notes[1].start_s >= 0.23 && buf.notes[1].start_s <= 0.28);
    assert_eq!(buf.counts[9], 1, "A 音级统计应计入 1 次");
    assert_eq!(buf.counts[1], 1, "C# 音级统计应计入 1 次");
    assert_eq!(buf.counts[4], 1, "E 音级统计应计入 1 次");

    // 最短音符门限过滤瞬时抖动
    let mut p2 = proj(
        "最短音符过滤",
        p.nodes.clone(),
        &[("gen", "out", "mel", "in"), ("mel", "pitch", "buf", "in")],
    );
    p2.nodes.iter_mut().find(|n| n.id == "buf").unwrap().params = json!({ "min_conf": 0.35, "hold_ms": 600, "max_notes": 64 }).as_object().unwrap().clone();
    let mut g2 = GraphRt::build(&p2, &[], None).expect("build");
    for _ in 0..180 {
        g2.step();
    }
    g2.collect(&mut tel);
    let buf2 = tel.interval_buffers.get("buf").expect("音程缓存器遥测");
    assert!(buf2.notes.is_empty(), "0.25s 音符短于 600ms 门限应全部被丢弃");

    // 新案例应可编译运行
    let demo = sg_rt::ui::presets::by_name("音程缓存与乐谱反算");
    assert!(sg_rt::ui::presets::PRESETS.iter().any(|(l, _)| *l == "音程缓存与乐谱反算"));
    assert!(demo.nodes.iter().any(|n| n.ty == "interval_buffer"));
    let a = compile::analyze(&demo);
    assert!(a.ok, "案例应无编译错误：{:?}", a.diagnostics);
    let mut g3 = GraphRt::build(&demo, &[], None).expect("build");
    for _ in 0..140 {
        g3.step();
    }
    g3.collect(&mut tel);
    assert!(tel.interval_buffers.contains_key("buf"));
    assert!(!tel.fifths.get("fifth").unwrap().links.is_empty(), "案例五度图应产生变化连线");
}

/// 眼图案例：按符号周期折叠多段轨迹，判决点张开，且菜单/目录/预设齐备。
#[test]
fn eye_diagram_folds_symbol_periods_and_demo_compiles() {
    use sg_rt::ui::taxonomy::TOP_GROUPS;
    let catalog = sg_rt::engine::catalog::catalog();
    let an = catalog.nodes.iter().find(|n| n.ty == "analyzer").expect("analyzer 目录项");
    for key in ["eye_symbol_rate", "eye_traces", "eye_phase", "eye_component"] {
        assert!(an.params.iter().any(|p| p.key == key), "缺少眼图参数 {key}");
    }
    let out = TOP_GROUPS.iter().find(|g| g.id == "output").expect("输出大类");
    assert!(out.subcats.iter().any(|s| s.entries.iter().any(|e| e.label == "眼图" && e.ty == "analyzer" && e.preset == Some(("mode", "eye")))));

    let demo = sg_rt::ui::presets::by_name("眼图观测（QPSK / 16-QAM）");
    assert!(sg_rt::ui::presets::PRESETS.iter().any(|(l, _)| *l == "眼图观测（QPSK / 16-QAM）"));
    let a = compile::analyze(&demo);
    assert!(a.ok, "眼图案例应无编译错误：{:?}", a.diagnostics);
    let mut g = GraphRt::build(&demo, &[], None).expect("build");
    for _ in 0..200 {
        g.step();
    }
    let mut tel = Telemetry::default();
    g.collect(&mut tel);
    for id in ["eye_ideal", "eye_noisy", "eye_isi"] {
        let d = tel.analyzers.get(id).expect("眼图遥测");
        assert_eq!(d.mode, "eye");
        assert!((d.eye_symbol_rate - 2400.0).abs() < 1.0);
        assert!(d.eye.len() >= 16, "{id} 折叠轨迹不足：{}", d.eye.len());
        assert!(d.eye.iter().all(|line| line.len() == 65), "{id} 每段应含 65 个点");
    }
    // 理想 QPSK 在判决点（横轴 0，即第 32 点）应明显张开为双电平
    let center: Vec<f32> = tel.analyzers["eye_ideal"].eye.iter().map(|l| l[32][1]).collect();
    let hi = center.iter().cloned().fold(f32::NEG_INFINITY, f32::max);
    let lo = center.iter().cloned().fold(f32::INFINITY, f32::min);
    assert!(hi - lo > 0.9, "理想 QPSK 眼图判决点应张开：{lo}..{hi}");
    // 16-QAM 经过带宽受限低通后仍有四电平三只眼（中间电平存在）
    let c3: Vec<f32> = tel.analyzers["eye_isi"].eye.iter().map(|l| l[32][1]).collect();
    assert!(c3.iter().any(|v| v.abs() > 0.55) && c3.iter().any(|v| v.abs() < 0.42),
        "16-QAM 眼图应出现内外两层电平：{:?}", c3.len());
}

/// 示波器：一次采集显示、二次叠加首次变淡、三次依次更淡、暂留深度与关闭暂留。
#[test]
fn oscilloscope_persist_fades_older_captures_and_respects_depth() {
    use sg_rt::ui::taxonomy::TOP_GROUPS;

    let catalog = sg_rt::engine::catalog::catalog();
    assert_eq!(catalog.nodes.len(), 50);
    let def = catalog.nodes.iter().find(|n| n.ty == "oscilloscope").expect("示波器目录项");
    for key in ["persist", "depth", "fade", "time_ms", "trigger", "level", "hold_ms", "v_range"] {
        assert!(def.params.iter().any(|p| p.key == key), "缺少示波器参数 {key}");
    }
    let out = TOP_GROUPS.iter().find(|g| g.id == "output").expect("输出大类");
    assert!(out.subcats.iter().any(|s| s.entries.iter().any(|e| e.ty == "oscilloscope")));

    let demo = sg_rt::ui::presets::by_name("示波器暂留叠加");
    assert!(sg_rt::ui::presets::PRESETS.iter().any(|(l, _)| *l == "示波器暂留叠加"));
    assert!(compile::analyze(&demo).ok, "示波器案例编译错误：{:?}", compile::analyze(&demo).diagnostics);

    let make = |persist: bool, depth: i64, fade: f64, trigger: &str| {
        proj(
            "示波器暂留测试",
            vec![
                node(
                    "gen",
                    "wave_gen",
                    json!({ "waveform": "sine", "freq": 440.0, "amp": 0.7, "fs": 48000.0, "channels": 1 }),
                ),
                node(
                    "scope",
                    "oscilloscope",
                    json!({
                        "persist": persist, "depth": depth, "fade": fade, "time_ms": 10.0,
                        "trigger": trigger, "level": 0.0, "hold_ms": 30, "v_range": 1.0
                    }),
                ),
            ],
            &[("gen", "out", "scope", "in")],
        )
    };

    let mut g = GraphRt::build(&make(true, 3, 0.5, "auto"), &[], None).expect("build");
    let get = |g: &mut GraphRt| -> Telemetry {
        let mut t = Telemetry::default();
        g.collect(&mut t);
        t
    };

    // 第一次采集：单条波形，亮度 1.0
    for _ in 0..60 {
        g.step();
        if get(&mut g).scopes.get("scope").map(|d| d.captures).unwrap_or(0) >= 1 {
            break;
        }
    }
    let t = get(&mut g);
    let d = &t.scopes["scope"];
    assert_eq!(d.captures, 1);
    assert_eq!(d.traces.len(), 1);
    assert!((d.traces[0].alpha - 1.0).abs() < 1e-6);
    assert_eq!(d.traces[0].y.len(), 512);

    // 第二次采集：第一次变淡为 fade，第二次 1.0
    for _ in 0..60 {
        g.step();
        if get(&mut g).scopes.get("scope").map(|x| x.captures).unwrap_or(0) >= 2 {
            break;
        }
    }
    let t = get(&mut g);
    let d = &t.scopes["scope"];
    assert_eq!(d.captures, 2);
    assert_eq!(d.traces.len(), 2);
    assert!((d.traces[0].alpha - 0.5).abs() < 1e-6, "第一次采集应变淡：{}", d.traces[0].alpha);
    assert!((d.traces[1].alpha - 1.0).abs() < 1e-6);

    // 第三次采集：第二次变淡为 fade，第一次更淡为 fade²
    for _ in 0..60 {
        g.step();
        if get(&mut g).scopes.get("scope").map(|x| x.captures).unwrap_or(0) >= 3 {
            break;
        }
    }
    let t = get(&mut g);
    let d = &t.scopes["scope"];
    assert_eq!(d.captures, 3);
    assert_eq!(d.traces.len(), 3);
    assert!((d.traces[0].alpha - 0.25).abs() < 1e-6, "第一次采集应更淡：{}", d.traces[0].alpha);
    assert!((d.traces[1].alpha - 0.5).abs() < 1e-6, "第二次采集应变淡：{}", d.traces[1].alpha);
    assert!((d.traces[2].alpha - 1.0).abs() < 1e-6);

    // 继续采集超过暂留深度 3：始终只保留最新 3 条且亮度严格递增
    for _ in 0..120 {
        g.step();
        if get(&mut g).scopes.get("scope").map(|x| x.captures).unwrap_or(0) >= 8 {
            break;
        }
    }
    let t = get(&mut g);
    let d = &t.scopes["scope"];
    assert!(d.captures >= 8);
    assert_eq!(d.traces.len(), 3);
    assert!(d.traces.windows(2).all(|w| w[0].alpha < w[1].alpha));
    assert_eq!(d.traces[0].seq + 1, d.traces[1].seq);
    assert_eq!(d.traces[1].seq + 1, d.traces[2].seq);

    // 关闭波形暂留：每次采集只有最新一条
    let mut g1 = GraphRt::build(&make(false, 8, 0.5, "rise"), &[], None).expect("build");
    for _ in 0..120 {
        g1.step();
    }
    let mut t1 = Telemetry::default();
    g1.collect(&mut t1);
    let d1 = &t1.scopes["scope"];
    assert!(!d1.persist);
    assert!(d1.captures >= 2);
    assert_eq!(d1.traces.len(), 1);
    assert!((d1.traces[0].alpha - 1.0).abs() < 1e-6);
    // 上升沿触发：触发点位于窗口 25% 处
    assert!((d1.traces[0].trig_frac - 0.25).abs() < 1e-6);
}
