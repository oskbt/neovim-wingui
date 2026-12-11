//! nvim --embed との msgpack-rpc 通信。
//! 読み取りスレッドが stdout を解析し、UI スレッドへ mpsc + PostMessage で渡す。

use rmpv::Value;
use std::io::{BufReader, Write};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicIsize, AtomicU64, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex};

pub enum Msg {
    Redraw(Vec<Value>),
    Notify(String, Vec<Value>),
    Response(u64, Result<Value, Value>),
    Exit,
}

pub struct Rpc {
    stdin: Mutex<std::process::ChildStdin>,
    next_id: AtomicU64,
    pub rx: Receiver<Msg>,
    child: Child,
    /// nvim の標準エラー出力 (起動失敗時の表示用)
    pub stderr: Arc<Mutex<String>>,
}

pub static WAKE_HWND: AtomicIsize = AtomicIsize::new(0);
pub const WM_RPC: u32 = 0x8000 + 1; // WM_APP + 1

fn wake() {
    let h = WAKE_HWND.load(Ordering::Relaxed);
    if h != 0 {
        unsafe {
            use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
            let _ = windows::Win32::UI::WindowsAndMessaging::PostMessageW(
                HWND(h as *mut _),
                WM_RPC,
                WPARAM(0),
                LPARAM(0),
            );
        }
    }
}

impl Rpc {
    pub fn spawn(nvim: &str, args: &[String]) -> std::io::Result<Arc<Rpc>> {
        use std::os::windows::process::CommandExt;
        let mut cmd = Command::new(nvim);
        cmd.arg("--embed")
            .arg("--cmd")
            .arg("let g:nvimgui = 1")
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        let mut child = cmd.spawn()?;
        let stdin = child.stdin.take().unwrap();
        let stdout = child.stdout.take().unwrap();
        let stderr = child.stderr.take().unwrap();
        let (tx, rx) = channel();
        let err_buf = Arc::new(Mutex::new(String::new()));
        let rpc = Arc::new(Rpc {
            stdin: Mutex::new(stdin),
            next_id: AtomicU64::new(1),
            rx,
            child,
            stderr: err_buf.clone(),
        });
        std::thread::spawn(move || reader(stdout, tx));
        std::thread::spawn(move || {
            use std::io::Read;
            let mut r = stderr;
            let mut buf = Vec::new();
            let _ = r.read_to_end(&mut buf);
            if let Ok(mut e) = err_buf.lock() {
                e.push_str(&String::from_utf8_lossy(&buf));
            }
        });
        Ok(rpc)
    }

    /// nvim を子プロセス (LSP サーバーなど) ごと止める
    pub fn kill_tree(&self) {
        use std::os::windows::process::CommandExt;
        let _ = Command::new("taskkill")
            .args(["/T", "/F", "/PID", &self.child.id().to_string()])
            .creation_flags(0x0800_0000)
            .output();
    }

    fn send(&self, v: Value) {
        let mut buf = Vec::new();
        let _ = rmpv::encode::write_value(&mut buf, &v);
        if let Ok(mut s) = self.stdin.lock() {
            let _ = s.write_all(&buf);
            let _ = s.flush();
        }
    }

    /// 応答は Msg::Response で返る (id を返す)。
    pub fn request(&self, method: &str, params: Vec<Value>) -> u64 {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        self.send(Value::Array(vec![
            Value::from(0),
            Value::from(id),
            Value::from(method),
            Value::Array(params),
        ]));
        id
    }

    pub fn notify(&self, method: &str, params: Vec<Value>) {
        self.send(Value::Array(vec![
            Value::from(2),
            Value::from(method),
            Value::Array(params),
        ]));
    }

    pub fn input(&self, keys: &str) {
        crate::log(&format!("input {keys:?}"));
        self.notify("nvim_input", vec![Value::from(keys)]);
    }

    pub fn input_mouse(&self, button: &str, action: &str, modifier: &str, row: i64, col: i64) {
        self.notify(
            "nvim_input_mouse",
            vec![
                Value::from(button),
                Value::from(action),
                Value::from(modifier),
                Value::from(0),
                Value::from(row),
                Value::from(col),
            ],
        );
    }

    pub fn try_resize(&self, cols: i64, rows: i64) {
        self.notify("nvim_ui_try_resize", vec![Value::from(cols), Value::from(rows)]);
    }
}

fn reader(stdout: std::process::ChildStdout, tx: Sender<Msg>) {
    let mut r = BufReader::new(stdout);
    loop {
        let v = match rmpv::decode::read_value(&mut r) {
            Ok(v) => v,
            Err(_) => break,
        };
        let arr = match v {
            Value::Array(a) => a,
            _ => continue,
        };
        if arr.is_empty() {
            continue;
        }
        match arr[0].as_i64() {
            Some(1) if arr.len() == 4 => {
                let id = arr[1].as_u64().unwrap_or(0);
                let res = if arr[2].is_nil() {
                    Ok(arr[3].clone())
                } else {
                    Err(arr[2].clone())
                };
                let _ = tx.send(Msg::Response(id, res));
            }
            Some(2) if arr.len() == 3 => {
                let name = arr[1].as_str().unwrap_or("").to_string();
                let params = match &arr[2] {
                    Value::Array(p) => p.clone(),
                    _ => vec![],
                };
                if name == "redraw" {
                    let _ = tx.send(Msg::Redraw(params));
                } else {
                    let _ = tx.send(Msg::Notify(name, params));
                }
            }
            _ => {}
        }
        wake();
    }
    let _ = tx.send(Msg::Exit);
    wake();
}

/// 値を map として引く補助
pub fn map_get<'a>(m: &'a [(Value, Value)], key: &str) -> Option<&'a Value> {
    m.iter().find(|(k, _)| k.as_str() == Some(key)).map(|(_, v)| v)
}
