//! Python 脚本节点宿主：契约编译（调用内嵌 Python 编译器）、隔离工作进程、信任校验。

pub mod worker;

use crate::engine::Project;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ContractPort {
    pub name: String,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub format: Option<String>,
    #[serde(default)]
    pub channels: Option<usize>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ContractParam {
    pub name: String,
    #[serde(default, rename = "type")]
    pub ty: String,
    #[serde(default)]
    pub default: Value,
    #[serde(default)]
    pub options: Option<Vec<Value>>,
    #[serde(default)]
    pub inject: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ContractVariable {
    pub name: String,
    #[serde(default, rename = "type")]
    pub ty: String,
    #[serde(default)]
    pub default: Value,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ContractDiagnostic {
    #[serde(default)]
    pub severity: String,
    #[serde(default)]
    pub line: usize,
    #[serde(default)]
    pub col: usize,
    #[serde(default)]
    pub message: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct Contract {
    #[serde(default)]
    pub ok: bool,
    #[serde(default)]
    pub category: String,
    #[serde(default)]
    pub entry: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub inputs: Vec<ContractPort>,
    #[serde(default)]
    pub outputs: Vec<ContractPort>,
    #[serde(default)]
    pub params: Vec<ContractParam>,
    #[serde(default)]
    pub variables: Vec<ContractVariable>,
    #[serde(default)]
    pub readings: String,
    #[serde(default)]
    pub diagnostics: Vec<ContractDiagnostic>,
    #[serde(default)]
    pub warnings: Vec<ContractDiagnostic>,
}

impl Contract {
    pub fn from_value(v: &Value) -> Result<Self, String> {
        // 只取契约字段，容忍前端附加的字段
        let c: Contract = serde_json::from_value(v.clone()).map_err(|e| format!("契约格式无效：{e}"))?;
        if c.outputs.is_empty() && c.category.is_empty() {
            return Err("契约缺少类别与输出定义".into());
        }
        Ok(c)
    }

    pub fn port_spec(&self, name: &str) -> Option<&ContractPort> {
        self.inputs.iter().find(|p| p.name == name)
    }

    pub fn default_params(&self) -> Map<String, Value> {
        let mut m = Map::new();
        for p in &self.params {
            m.insert(p.name.clone(), p.default.clone());
        }
        m
    }

    pub fn default_vars(&self) -> Map<String, Value> {
        let mut m = Map::new();
        for v in &self.variables {
            m.insert(v.name.clone(), v.default.clone());
        }
        m
    }

    pub fn sample_rate_param(&self) -> Option<&ContractParam> {
        self.params.iter().find(|p| p.inject.as_deref() == Some("sample_rate"))
    }
}

pub fn sha256_hex(text: &str) -> String {
    let mut h = Sha256::new();
    h.update(text.as_bytes());
    h.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

pub fn runtime_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..").join("runtime").join("python")
}

/// 查找可用的 Python 解释器（需带 NumPy）。优先环境变量 SG_PYTHON。
pub fn python_base() -> &'static (String, Vec<String>) {
    static PY: OnceLock<(String, Vec<String>)> = OnceLock::new();
    PY.get_or_init(|| {
        let mut candidates: Vec<(String, Vec<String>)> = Vec::new();
        if let Ok(exe) = std::env::var("SG_PYTHON") {
            candidates.push((exe, Vec::new()));
        }
        if cfg!(windows) {
            candidates.push(("py".into(), vec!["-3".into()]));
            candidates.push(("python".into(), Vec::new()));
        } else {
            candidates.push(("python3".into(), Vec::new()));
            candidates.push(("python".into(), Vec::new()));
        }
        for (exe, args) in &candidates {
            let mut cmd = Command::new(exe);
            cmd.args(args).args(["-c", "import numpy; print('ok')"]).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
            if let Ok(status) = cmd.status() {
                if status.success() {
                    return (exe.clone(), args.clone());
                }
            }
        }
        ("python".into(), Vec::new())
    })
}

fn python_cmd(script: &str) -> Command {
    let (exe, args) = python_base();
    let mut cmd = Command::new(exe);
    cmd.args(args).arg(script);
    cmd
}

/// 同步调用脚本节点编译器，返回带 sha256 的契约 JSON。
pub fn compile_script(source: &str, category: &str, entry: &str) -> Value {
    let compile_py = runtime_dir().join("sg_compile.py");
    if !compile_py.exists() {
        return json!({
            "ok": false,
            "diagnostics": [{ "severity": "error", "line": 0, "col": 0, "message": format!("缺少脚本编译器：{}", compile_py.display()) }]
        });
    }
    let temp_path = std::env::temp_dir().join(format!(
        "sg_compile_{}_{}.py",
        std::process::id(),
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0)
    ));
    if let Err(e) = std::fs::write(&temp_path, source) {
        return json!({
            "ok": false,
            "diagnostics": [{ "severity": "error", "line": 0, "col": 0, "message": format!("无法写入临时脚本：{e}") }]
        });
    }
    let output = python_cmd(compile_py.to_string_lossy().as_ref())
        .arg(&temp_path)
        .arg(category)
        .arg(entry)
        .stdin(Stdio::null())
        .output();
    let _ = std::fs::remove_file(&temp_path);
    let mut value = match output {
        Ok(out) if out.status.success() => {
            let text = String::from_utf8_lossy(&out.stdout);
            serde_json::from_str::<Value>(text.trim()).unwrap_or_else(|e| {
                json!({
                    "ok": false,
                    "diagnostics": [{ "severity": "error", "line": 0, "col": 0, "message": format!("无法解析编译器输出：{e}") }]
                })
            })
        }
        Ok(out) => {
            let err = String::from_utf8_lossy(&out.stderr);
            json!({
                "ok": false,
                "diagnostics": [{ "severity": "error", "line": 0, "col": 0, "message": format!("脚本编译器异常退出：{}", err.chars().take(400).collect::<String>()) }]
            })
        }
        Err(e) => json!({
            "ok": false,
            "diagnostics": [{ "severity": "error", "line": 0, "col": 0, "message": format!("无法启动 Python（需要 Python 3 + NumPy）：{e}") }]
        }),
    };
    if value.get("ok").and_then(|v| v.as_bool()).unwrap_or(false) {
        if let Some(obj) = value.as_object_mut() {
            obj.insert("sha256".into(), Value::String(sha256_hex(source)));
        }
    }
    value
}

fn b64(bytes: &[u8]) -> String {
    use base64::Engine;
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

/// 用默认参数与合成输入在工作进程中试运行一次，返回形状与数值摘要。
pub fn trial_script(source: &str, category: &str, entry: &str) -> Value {
    let compiled = compile_script(source, category, entry);
    if !compiled.get("ok").and_then(|v| v.as_bool()).unwrap_or(false) {
        return json!({ "ok": false, "contract": compiled, "error": "脚本未通过编译，无法试运行" });
    }
    let contract = match Contract::from_value(&compiled) {
        Ok(c) => c,
        Err(e) => return json!({ "ok": false, "contract": compiled, "error": e }),
    };
    let params = contract.default_params();
    let frames = 48usize;
    let mut inputs = Map::new();
    for port in &contract.inputs {
        match port.kind.as_str() {
            "stream" => {
                let ch = port.channels.unwrap_or(1).max(1);
                let n = frames * ch;
                let data = if port.format.as_deref() == Some("complex") {
                    b64(&vec![0u8; n * 8])
                } else {
                    b64(&vec![0u8; n * 4])
                };
                inputs.insert(
                    port.name.clone(),
                    json!({ "kind": "stream", "format": port.format.clone().unwrap_or_else(|| "real".into()), "channels": ch, "frames": frames, "data": data }),
                );
            }
            "spectrum" => {
                let ch = port.channels.unwrap_or(1).max(1);
                let meta = json!({ "fft_size": 256, "hop": 128, "frame_rate": 375.0, "sample_rate": 48000.0, "window": "hann", "source_format": "real" });
                inputs.insert(
                    port.name.clone(),
                    json!({ "kind": "spectrum", "channels": ch, "meta": meta, "data": b64(&vec![0u8; 256 * ch * 8]) }),
                );
            }
            _ => {
                inputs.insert(port.name.clone(), json!({ "kind": "control", "value": 0.0 }));
            }
        }
    }
    let sandbox = std::env::temp_dir().join(format!("sg_trial_{}", std::process::id()));
    let init = json!({
        "cmd": "init",
        "source": source,
        "entry": if entry.is_empty() { contract.entry.clone() } else { entry.to_string() },
        "contract": compiled,
        "params": Value::Object(params),
        "var_init": contract.default_vars(),
        "sandbox_dir": sandbox.to_string_lossy(),
        "work_dir": std::env::current_dir().map(|p| p.to_string_lossy().to_string()).unwrap_or_else(|_| ".".into()),
    });
    let mut w = match worker::ScriptWorker::spawn(15.0) {
        Ok(w) => w,
        Err(e) => return json!({ "ok": false, "contract": compiled, "error": e }),
    };
    if let Err(e) = w.init(&init) {
        return json!({ "ok": false, "contract": compiled, "error": e, "stderr": w.stderr_text() });
    }
    let call = json!({ "cmd": "call", "frames": frames, "inputs": inputs });
    match w.call(call) {
        Ok(resp) => {
            if resp.get("ok").and_then(|v| v.as_bool()).unwrap_or(false) {
                let mut out_summary = Vec::new();
                if let Some(outs) = resp.get("outputs").and_then(|v| v.as_object()) {
                    for (name, o) in outs {
                        let kind = o.get("kind").and_then(|v| v.as_str()).unwrap_or("");
                        let mut item = json!({ "name": name, "kind": kind });
                        if kind == "stream" {
                            let frames_out = o.get("frames").and_then(|v| v.as_u64()).unwrap_or(0);
                            let info = contract.outputs.iter().find(|p| p.name == *name);
                            let ch = info.and_then(|p| p.channels).unwrap_or(1).max(1);
                            let is_complex = info.and_then(|p| p.format.as_deref()) == Some("complex");
                            use base64::Engine;
                            let raw = base64::engine::general_purpose::STANDARD
                                .decode(o.get("data").and_then(|v| v.as_str()).unwrap_or(""))
                                .unwrap_or_default();
                            let mut min = f64::INFINITY;
                            let mut max = f64::NEG_INFINITY;
                            let mut peak = 0.0f64;
                            if is_complex {
                                for c in raw.chunks_exact(8) {
                                    let re = f32::from_le_bytes([c[0], c[1], c[2], c[3]]) as f64;
                                    let im = f32::from_le_bytes([c[4], c[5], c[6], c[7]]) as f64;
                                    min = min.min(re).min(im);
                                    max = max.max(re).max(im);
                                    peak = peak.max((re * re + im * im).sqrt());
                                }
                            } else {
                                for c in raw.chunks_exact(4) {
                                    let x = f32::from_le_bytes([c[0], c[1], c[2], c[3]]) as f64;
                                    min = min.min(x);
                                    max = max.max(x);
                                    peak = peak.max(x.abs());
                                }
                            }
                            if !min.is_finite() {
                                min = 0.0;
                                max = 0.0;
                            }
                            item["frames"] = json!(frames_out);
                            item["channels"] = json!(ch);
                            item["min"] = json!(min);
                            item["max"] = json!(max);
                            item["peak"] = json!(peak);
                        }
                        out_summary.push(item);
                    }
                }
                json!({
                    "ok": true,
                    "contract": compiled,
                    "outputs": out_summary,
                    "readings": resp.get("readings").cloned().unwrap_or(json!({})),
                    "vars": resp.get("vars").cloned().unwrap_or(json!({})),
                    "frames": frames,
                })
            } else {
                json!({ "ok": false, "contract": compiled, "error": resp.get("error").cloned().unwrap_or(Value::Null) })
            }
        }
        Err(e) => json!({ "ok": false, "contract": compiled, "error": { "type": "RuntimeError", "message": e, "line": 0, "traceback": "" } }),
    }
}

// ---------------------------------------------------------------------------
// 本机信任库：按源码 SHA-256 记录，保存在应用数据目录；信任不随工程走。
// ---------------------------------------------------------------------------

pub fn trust_store_path() -> PathBuf {
    if let Ok(p) = std::env::var("SG_TRUST_STORE") {
        return PathBuf::from(p);
    }
    let base = std::env::var("APPDATA")
        .or_else(|_| std::env::var("XDG_CONFIG_HOME"))
        .map(PathBuf::from)
        .unwrap_or_else(|_| std::env::temp_dir());
    base.join("sg").join("trusted_scripts.json")
}

pub fn load_trusted() -> Vec<String> {
    let path = trust_store_path();
    std::fs::read_to_string(&path)
        .ok()
        .and_then(|t| serde_json::from_str::<Vec<String>>(&t).ok())
        .unwrap_or_default()
}

pub fn save_trusted(list: &[String]) -> Result<(), String> {
    let path = trust_store_path();
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("无法创建信任库目录：{e}"))?;
    }
    let text = serde_json::to_string_pretty(list).map_err(|e| e.to_string())?;
    std::fs::write(&path, text).map_err(|e| format!("无法写入信任库：{e}"))
}

pub fn trust_script(hash: &str) -> Result<Vec<String>, String> {
    let mut list = load_trusted();
    if !hash.is_empty() && !list.iter().any(|h| h == hash) {
        list.push(hash.to_string());
        save_trusted(&list)?;
    }
    Ok(list)
}

pub fn revoke_script(hash: &str) -> Result<Vec<String>, String> {
    let mut list = load_trusted();
    list.retain(|h| h != hash);
    save_trusted(&list)?;
    Ok(list)
}

/// 从工程中提取脚本节点信任状态，供分析接口回传界面。
pub fn script_trust_map(project: &Project, trusted: &[String]) -> HashMap<String, bool> {
    let mut map = HashMap::new();
    for n in &project.nodes {
        if n.ty == "script" {
            let source = n.script.as_ref().map(|s| s.source.as_str()).unwrap_or("");
            let hash = sha256_hex(source);
            map.insert(n.id.clone(), trusted.iter().any(|h| h == &hash));
        }
    }
    map
}

#[allow(dead_code)]
pub fn modest_timeout() -> Duration {
    Duration::from_secs(10)
}

#[allow(dead_code)]
pub fn elapsed_ms(start: Instant) -> u128 {
    start.elapsed().as_millis()
}
