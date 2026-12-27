//! 隔离的 Python 工作进程：逐行 JSON + base64 数组交换，带超时与强制终止。

use super::{python_base, runtime_dir};
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Read, Write};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

pub struct ScriptWorker {
    child: Child,
    stdin: Option<ChildStdin>,
    rx: Receiver<String>,
    stderr: Arc<Mutex<String>>,
    timeout: Duration,
}

impl ScriptWorker {
    pub fn spawn(timeout_secs: f64) -> Result<Self, String> {
        let worker_py = runtime_dir().join("sg_worker.py");
        if !worker_py.exists() {
            return Err(format!("缺少工作进程脚本：{}", worker_py.display()));
        }
        let (exe, args) = python_base();
        let mut cmd = Command::new(exe);
        cmd.args(args)
            .arg(&worker_py)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }
        let mut child = cmd
            .spawn()
            .map_err(|e| format!("无法启动 Python 工作进程（需要 Python 3 + NumPy）：{e}"))?;
        let stdin = child.stdin.take().ok_or("无法打开工作进程 stdin")?;
        let stdout = child.stdout.take().ok_or("无法打开工作进程 stdout")?;
        let stderr_pipe = child.stderr.take().ok_or("无法打开工作进程 stderr")?;

        let (tx, rx) = mpsc::channel::<String>();
        thread::Builder::new()
            .name("sg-script-stdout".into())
            .spawn(move || {
                let reader = BufReader::new(stdout);
                for line in reader.lines() {
                    match line {
                        Ok(l) => {
                            if tx.send(l).is_err() {
                                break;
                            }
                        }
                        Err(_) => break,
                    }
                }
            })
            .map_err(|e| format!("无法创建读取线程：{e}"))?;

        let stderr = Arc::new(Mutex::new(String::new()));
        let stderr_clone = stderr.clone();
        thread::Builder::new()
            .name("sg-script-stderr".into())
            .spawn(move || {
                let mut reader = BufReader::new(stderr_pipe);
                let mut buf = [0u8; 2048];
                loop {
                    match reader.read(&mut buf) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            if let Ok(mut guard) = stderr_clone.lock() {
                                if guard.len() < 16_384 {
                                    guard.push_str(&String::from_utf8_lossy(&buf[..n]));
                                }
                            }
                        }
                    }
                }
            })
            .map_err(|e| format!("无法创建 stderr 线程：{e}"))?;

        Ok(Self {
            child,
            stdin: Some(stdin),
            rx,
            stderr,
            timeout: Duration::from_secs_f64(timeout_secs.clamp(0.5, 120.0)),
        })
    }

    pub fn stderr_text(&self) -> String {
        self.stderr.lock().map(|s| s.trim().chars().take(600).collect()).unwrap_or_default()
    }

    fn write_line(&mut self, value: &Value) -> Result<(), String> {
        let stdin = self.stdin.as_mut().ok_or("工作进程 stdin 已关闭")?;
        let text = serde_json::to_string(value).map_err(|e| format!("序列化请求失败：{e}"))?;
        stdin
            .write_all(text.as_bytes())
            .and_then(|_| stdin.write_all(b"\n"))
            .and_then(|_| stdin.flush())
            .map_err(|e| format!("向工作进程写入失败：{e}"))
    }

    fn read_line(&mut self) -> Result<String, String> {
        match self.rx.recv_timeout(self.timeout) {
            Ok(line) => Ok(line),
            Err(RecvTimeoutError::Timeout) => {
                let _ = self.child.kill();
                let extra = self.stderr_text();
                Err(format!(
                    "脚本执行超时（超过 {:.1} 秒），已终止工作进程{}",
                    self.timeout.as_secs_f64(),
                    if extra.is_empty() { String::new() } else { format!("；stderr: {extra}") }
                ))
            }
            Err(RecvTimeoutError::Disconnected) => {
                let status = self.child.try_wait().ok().flatten();
                let extra = self.stderr_text();
                Err(format!(
                    "脚本工作进程已退出{}；{}",
                    status.map(|s| format!("（{s}）")).unwrap_or_default(),
                    if extra.is_empty() { "没有输出".to_string() } else { format!("stderr: {extra}") }
                ))
            }
        }
    }

    pub fn init(&mut self, init_msg: &Value) -> Result<(), String> {
        self.write_line(init_msg)?;
        let line = self.read_line()?;
        let v: Value = serde_json::from_str(&line).map_err(|e| format!("工作进程响应无法解析：{e}"))?;
        if v.get("ok").and_then(|x| x.as_bool()).unwrap_or(false) {
            Ok(())
        } else {
            let err = v.get("error").cloned().unwrap_or(json!("初始化失败"));
            Err(format_init_error(&err))
        }
    }

    pub fn call(&mut self, msg: Value) -> Result<Value, String> {
        self.write_line(&msg)?;
        let line = self.read_line()?;
        serde_json::from_str(&line).map_err(|e| format!("工作进程响应无法解析：{e}"))
    }
}

impl Drop for ScriptWorker {
    fn drop(&mut self) {
        if let Some(mut stdin) = self.stdin.take() {
            let _ = stdin.write_all(b"{\"cmd\":\"shutdown\"}\n");
            let _ = stdin.flush();
        }
        let start = Instant::now();
        while start.elapsed() < Duration::from_millis(80) {
            if let Ok(Some(_)) = self.child.try_wait() {
                return;
            }
            thread::sleep(Duration::from_millis(5));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn format_init_error(err: &Value) -> String {
    let ty = err.get("type").and_then(|v| v.as_str()).unwrap_or("Error");
    let msg = err.get("message").and_then(|v| v.as_str()).unwrap_or("初始化失败");
    let line = err.get("line").and_then(|v| v.as_u64()).unwrap_or(0);
    if line > 0 {
        format!("脚本初始化失败：{ty}: {msg}（第 {line} 行）")
    } else {
        format!("脚本初始化失败：{ty}: {msg}")
    }
}
