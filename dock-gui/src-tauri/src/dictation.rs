//! 语音输入：拉起听写助手 `dock-dictation`（dictation/main.swift，本机 SpeechAnalyzer），
//! 它的 stdout 一行一个 JSON 事件，原样经 Channel 推给页面；进程退出时再推一条
//! `{"event":"exit"}`。同一时间只录一路：开新的先停掉旧的。
//! 页面重载时收掉那个 webview 开的，应用退出时全收，不留占着麦克风的孤儿进程。

use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use tauri::ipc::Channel;

struct Running {
    id: u32,
    owner: String,
    child: Child,
    stdin: Option<ChildStdin>,
}

#[derive(Clone, Default)]
pub struct Dictation {
    next: Arc<AtomicU32>,
    current: Arc<Mutex<Option<Running>>>,
}

/// 听写助手：开发构建用 build.rs 编到 binaries/ 的那份，打包版用 App 里 Contents/MacOS 的。
fn helper_bin() -> Option<PathBuf> {
    if let Some(bin) = std::env::var_os("DOCK_DICTATION_BIN") {
        return Some(PathBuf::from(bin));
    }
    let candidates = [
        std::env::current_exe()
            .ok()
            .and_then(|exe| exe.parent().map(|dir| dir.join("dock-dictation"))),
        cfg!(debug_assertions).then(|| {
            PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("binaries")
                .join(concat!("dock-dictation-", env!("DOCK_GUI_TARGET")))
        }),
    ];
    candidates.into_iter().flatten().find(|p| p.is_file())
}

impl Dictation {
    pub fn start(
        &self,
        owner: &str,
        locale: Option<String>,
        on_event: Channel<String>,
    ) -> Result<u32, String> {
        let bin = helper_bin()
            .ok_or("听写助手没编出来：语音输入要 macOS 26 和 Xcode 26 的 Swift 工具链")?;
        self.kill_current();
        let mut cmd = Command::new(bin);
        if let Some(locale) = locale.filter(|l| !l.is_empty()) {
            cmd.args(["--locale", &locale]);
        }
        let mut child = cmd
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("听写助手起不来：{e}"))?;
        let stdout = child.stdout.take().ok_or("听写助手没有输出")?;
        let id = self.next.fetch_add(1, Ordering::Relaxed) + 1;
        let stdin = child.stdin.take();
        *self.current.lock().unwrap() = Some(Running {
            id,
            owner: owner.to_string(),
            child,
            stdin,
        });
        let current = self.current.clone();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                let Ok(line) = line else { break };
                if !line.trim().is_empty() && on_event.send(line).is_err() {
                    break;
                }
            }
            // 输出关了 = 进程要退了：收尸（还是这一路的话），告诉页面。
            let mut slot = current.lock().unwrap();
            if slot.as_ref().is_some_and(|r| r.id == id) {
                if let Some(mut running) = slot.take() {
                    let _ = running.child.wait();
                }
            }
            drop(slot);
            let _ = on_event.send(r#"{"event":"exit"}"#.into());
        });
        Ok(id)
    }

    /// 停止录音，把已经录的识别完（助手发完 `done` 自己退出）。
    pub fn stop(&self, id: u32) {
        let mut slot = self.current.lock().unwrap();
        if let Some(running) = slot.as_mut().filter(|r| r.id == id) {
            if let Some(stdin) = running.stdin.as_mut() {
                let _ = stdin.write_all(b"stop\n");
                let _ = stdin.flush();
            }
        }
    }

    /// 不要了：立刻结束。
    pub fn cancel(&self, id: u32) {
        let mut slot = self.current.lock().unwrap();
        if slot.as_ref().is_some_and(|r| r.id == id) {
            if let Some(running) = slot.take() {
                end(running);
            }
        }
    }

    pub fn kill_owned_by(&self, owner: &str) {
        let mut slot = self.current.lock().unwrap();
        if slot.as_ref().is_some_and(|r| r.owner == owner) {
            if let Some(running) = slot.take() {
                end(running);
            }
        }
    }

    pub fn kill_current(&self) {
        if let Some(running) = self.current.lock().unwrap().take() {
            end(running);
        }
    }
}

fn end(mut running: Running) {
    // 关掉 stdin 助手就自己退出；再补一刀，免得卡在系统调用里占着麦克风。
    drop(running.stdin.take());
    let _ = running.child.kill();
    let _ = running.child.wait();
}
