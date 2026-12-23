//! 出片（`canvas_film`）：把一页的分步讲解做成带配音、字幕、音效和配乐的 MP4。
//!
//! 画面、声音、编码都在界面那一份代码里（`web/canvas/src/film.ts`，和播放时同一个画法）：这里起一个只听回环、
//! 路径带随机串的小 HTTP 服务，用本机的 Chrome 无头打开它，把剧本递进去、替它合成配音、收回成片。
//!
//! 一条片子要跑几分钟，而不少 MCP 宿主一次调用只等一分钟：每次调用最多等 [`WAIT`]，没做完就回进度，
//! 再调一次接着等（同一页、同一版不会重新开始）。

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use base64::Engine as _;
use dock_tts::{Tts, TtsConfig};
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::watch;

use super::scene::bool_arg;
use crate::stdio::tool_result;

/// 一次调用最多等多久。
const WAIT: Duration = Duration::from_secs(50);
/// 这么久没有任何进展就算卡死。
const STALL: Duration = Duration::from_secs(240);
const MAX_UPLOAD: usize = 2 << 30;
const MUSIC: &[&str] = &["bright", "calm", "curious", "none"];

#[derive(Clone, Debug, PartialEq)]
enum State {
    Running { stage: String, p: f64 },
    Done(Film),
    Failed(String),
}

#[derive(Clone, Debug, PartialEq, Default)]
struct Film {
    path: Option<PathBuf>,
    seconds: f64,
    muted: bool,
    /// 封面（PNG）或预览的分镜图（JPEG）。
    pictures: Vec<(Vec<u8>, &'static str)>,
    notes: Vec<String>,
}

struct Job {
    /// 同一页、同一版、同样的要求：接着等，不重新开始。
    key: String,
    state: watch::Receiver<State>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for Job {
    fn drop(&mut self) {
        self.task.abort();
    }
}

#[derive(Default)]
pub struct Studio {
    job: Mutex<Option<Job>>,
}

/// 要做的片子。
pub struct Order {
    pub trace: Vec<Value>,
    pub files: Value,
    pub rev: u64,
    pub page: String,
    pub page_title: String,
    pub cwd: Option<String>,
}

struct Spec {
    job: Value,
    out: Option<PathBuf>,
    preview: bool,
}

fn safe_name(raw: &str) -> String {
    let s: String = raw
        .chars()
        .map(|c| {
            if c.is_control() || "/\\:*?\"<>|".contains(c) {
                ' '
            } else {
                c
            }
        })
        .collect();
    let s = s.split_whitespace().collect::<Vec<_>>().join(" ");
    let s: String = s.trim_matches('.').chars().take(60).collect();
    if s.is_empty() {
        "讲解".into()
    } else {
        s
    }
}

fn home() -> PathBuf {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
}

/// 存哪：给了 `path` 就用它（相对路径从项目目录算）；没给放「影片 / Dock」，重名加序号，不覆盖旧的。
fn output_path(path: Option<&str>, title: &str, cwd: Option<&str>) -> PathBuf {
    if let Some(p) = path.map(str::trim).filter(|p| !p.is_empty()) {
        let p = match p.strip_prefix("~/") {
            Some(rest) => home().join(rest),
            None => PathBuf::from(p),
        };
        let p = if p.is_absolute() {
            p
        } else {
            cwd.map(PathBuf::from).unwrap_or_else(home).join(p)
        };
        if p.is_dir() {
            return p.join(format!("{}.mp4", safe_name(title)));
        }
        return if p.extension().is_some_and(|e| e.eq_ignore_ascii_case("mp4")) {
            p
        } else {
            PathBuf::from(format!("{}.mp4", p.display()))
        };
    }
    let videos = home().join(if cfg!(target_os = "macos") {
        "Movies"
    } else {
        "Videos"
    });
    let dir = videos.join("Dock");
    let name = safe_name(title);
    (1..)
        .map(|n| {
            dir.join(if n == 1 {
                format!("{name}.mp4")
            } else {
                format!("{name} {n}.mp4")
            })
        })
        .find(|p| !p.exists())
        .expect("unbounded")
}

/// 片名：给的 > 剧本里第一个大标题 > 第一场的名字 > 页名（界面按钮导出时同一套：film.ts `filmName`）。
fn title_of(args: &Value, order: &Order) -> String {
    if let Some(t) = args
        .get("title")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|t| !t.is_empty())
    {
        return t.to_string();
    }
    let first = order
        .trace
        .iter()
        .flat_map(|r| r["beats"].as_array().into_iter().flatten())
        .filter(|b| b["op"] == "title")
        .find_map(|b| {
            b["setPending"]
                .as_array()?
                .iter()
                .find_map(|e| e["text"].as_str().map(str::to_string))
        });
    first
        .or_else(|| {
            order
                .trace
                .iter()
                .find_map(|r| r.pointer("/scene/title")?.as_str().map(str::to_string))
        })
        .unwrap_or_else(|| order.page_title.clone())
}

fn spec(args: &Value, order: &Order) -> Result<Spec, String> {
    if order.trace.is_empty() {
        return Err("这一页还没有分步讲解：先用 canvas_run_steps 把它讲一遍，再出片".into());
    }
    let preview = args.get("preview").and_then(bool_arg).unwrap_or(false);
    let size = |k: &str, d: f64| -> Result<u64, String> {
        let n = super::scene::opt_num(args, k).unwrap_or(d);
        if !(240.0..=3840.0).contains(&n) {
            return Err(format!("{k} 要在 240 到 3840 之间"));
        }
        // 视频编码要偶数。
        Ok((n / 2.0).round() as u64 * 2)
    };
    let music = match args.get("music") {
        None | Some(Value::Null) | Some(Value::Bool(true)) => "bright".to_string(),
        Some(Value::Bool(false)) => "none".into(),
        Some(Value::String(s)) => {
            let s = s.trim().to_lowercase();
            if !MUSIC.contains(&s.as_str()) {
                return Err(format!("music 只能是 {}", MUSIC.join(" / ")));
            }
            s
        }
        Some(_) => return Err(format!("music 只能是 {}", MUSIC.join(" / "))),
    };
    let steps: Vec<u64> = args
        .get("steps")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Value::as_u64).collect())
        .unwrap_or_default();
    let mut job = json!({
        "trace": order.trace, "files": order.files,
        "width": size("width", 1920.0)?, "height": size("height", 1080.0)?,
        "music": music, "voice": args.get("voice").and_then(bool_arg).unwrap_or(true),
        "host": args.get("host").and_then(bool_arg).unwrap_or(true),
        "preview": preview,
    });
    if !steps.is_empty() {
        job["steps"] = json!(steps);
    }
    Ok(Spec {
        job,
        out: (!preview).then(|| {
            output_path(
                args.get("path").and_then(Value::as_str),
                &title_of(args, order),
                order.cwd.as_deref(),
            )
        }),
        preview,
    })
}

impl Studio {
    /// 开始（或接着等）一条片子。
    pub async fn film(&self, args: &Value, order: Order, dock_home: &Path, tts: Arc<Tts>) -> Value {
        let spec = match spec(args, &order) {
            Ok(s) => s,
            Err(e) => return tool_result(e, None, true),
        };
        let key = format!("{}#{}#{}", order.page, order.rev, args);
        let mut rx = {
            let mut slot = self.job.lock().unwrap_or_else(|e| e.into_inner());
            let same = slot.as_ref().is_some_and(|j| {
                // 做完的、失败的不接着等：再叫一次就是再做一条。
                j.key == key && matches!(*j.state.borrow(), State::Running { .. })
            });
            if !same {
                let chrome = match find_chrome() {
                    Ok(c) => c,
                    Err(e) => return tool_result(e, None, true),
                };
                let (tx, rx) = watch::channel(State::Running {
                    stage: "开始".into(),
                    p: 0.0,
                });
                let config = TtsConfig::load(dock_home);
                let task = tokio::spawn(async move {
                    let out = produce(spec, chrome, config, tts, &tx).await;
                    tx.send_replace(match out {
                        Ok(f) => State::Done(f),
                        Err(e) => State::Failed(e),
                    });
                });
                // 换下来的那条（另一页、旧版本）跟着停掉。
                *slot = Some(Job {
                    key,
                    state: rx.clone(),
                    task,
                });
                rx
            } else {
                slot.as_ref().map(|j| j.state.clone()).expect("上面刚看过")
            }
        };
        let job = rx.clone();
        let done =
            tokio::time::timeout(WAIT, rx.wait_for(|s| !matches!(s, State::Running { .. }))).await;
        let state = match done {
            Ok(Ok(s)) => s.clone(),
            Ok(Err(_)) => State::Failed("出片中断了".into()),
            Err(_) => job.borrow().clone(),
        };
        report(state)
    }
}

fn report(state: State) -> Value {
    match state {
        State::Running { stage, p } => tool_result(
            format!(
                "正在出片：{stage} {:.0}%。用同样的参数再调一次 canvas_film 接着等（不会重新开始）。",
                p * 100.0
            ),
            Some(json!({ "status": "running", "stage": stage, "progress": p })),
            false,
        ),
        State::Failed(e) => tool_result(format!("没做成片子：{e}"), None, true),
        State::Done(f) => {
            let mut text = match &f.path {
                Some(p) => format!(
                    "成片好了（{} 分 {:02} 秒）：{}",
                    (f.seconds / 60.0) as u64,
                    (f.seconds % 60.0) as u64,
                    p.display()
                ),
                None => format!(
                    "分镜预览（每格左上角是第几步，按估算全长约 {:.0} 秒）。逐格看：人和东西有没有挡住、出画、挤在一起，字清不清楚；改好再正式出片。",
                    f.seconds
                ),
            };
            if f.muted {
                text.push_str("\n这台机器编不了音频，成片没有声音。");
            }
            for n in &f.notes {
                text.push_str(&format!("\n提示：{n}"));
            }
            let mut out = tool_result(
                text,
                Some(json!({
                    "status": "done",
                    "path": f.path.as_ref().map(|p| p.display().to_string()),
                    "seconds": f.seconds,
                    "muted": f.muted,
                })),
                false,
            );
            if let Some(content) = out.get_mut("content").and_then(Value::as_array_mut) {
                for (bytes, mime) in &f.pictures {
                    content.push(json!({
                        "type": "image", "mimeType": mime,
                        "data": base64::engine::general_purpose::STANDARD.encode(bytes),
                    }));
                }
            }
            out
        }
    }
}

// ---- 浏览器 ----

fn find_chrome() -> Result<PathBuf, String> {
    for key in ["CANVAS_BROWSER", "CHROME_PATH", "CHROME"] {
        if let Some(p) = std::env::var_os(key).filter(|v| !v.is_empty()) {
            let p = PathBuf::from(p);
            return if p.is_file() {
                Ok(p)
            } else {
                Err(format!("{key} 指的 {} 不存在", p.display()))
            };
        }
    }
    let mut places: Vec<PathBuf> = Vec::new();
    for app in [
        "Google Chrome.app/Contents/MacOS/Google Chrome",
        "Microsoft Edge.app/Contents/MacOS/Microsoft Edge",
        "Brave Browser.app/Contents/MacOS/Brave Browser",
        "Chromium.app/Contents/MacOS/Chromium",
    ] {
        places.push(Path::new("/Applications").join(app));
        places.push(home().join("Applications").join(app));
    }
    for (var, exe) in [
        ("ProgramFiles", "Google/Chrome/Application/chrome.exe"),
        ("ProgramFiles(x86)", "Google/Chrome/Application/chrome.exe"),
        ("LOCALAPPDATA", "Google/Chrome/Application/chrome.exe"),
        ("ProgramFiles(x86)", "Microsoft/Edge/Application/msedge.exe"),
    ] {
        if let Some(d) = std::env::var_os(var) {
            places.push(PathBuf::from(d).join(exe));
        }
    }
    for dir in std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()) {
        for exe in [
            "google-chrome",
            "google-chrome-stable",
            "chromium",
            "chromium-browser",
            "microsoft-edge",
        ] {
            places.push(dir.join(exe));
        }
    }
    places.into_iter().find(|p| p.is_file()).ok_or_else(|| {
        "出片要用本机的 Chrome（或 Edge / Brave / Chromium）来画，没找到；装一个，或用环境变量 CANVAS_BROWSER 指给它".into()
    })
}

/// 随机串：路径猜不到，本机别的网页就碰不到这个服务。
fn token() -> String {
    use std::hash::{BuildHasher, Hasher, RandomState};
    (0..2)
        .map(|_| format!("{:016x}", RandomState::new().build_hasher().finish()))
        .collect()
}

struct TempDir(PathBuf);
impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

async fn produce(
    spec: Spec,
    chrome: PathBuf,
    config: Result<Option<TtsConfig>, String>,
    tts: Arc<Tts>,
    tx: &watch::Sender<State>,
) -> Result<Film, String> {
    let mut notes = Vec::new();
    let voice = if spec.preview || spec.job["voice"] == json!(false) {
        Voice::None
    } else {
        Voice::choose(config, &tts, &mut notes).await
    };
    let listener = TcpListener::bind(("127.0.0.1", 0))
        .await
        .map_err(|e| format!("起本机服务失败：{e}"))?;
    let port = listener.local_addr().map_err(|e| e.to_string())?.port();
    let secret = token();
    let dir = TempDir(std::env::temp_dir().join(format!("dock-film-{secret}")));
    std::fs::create_dir_all(&dir.0).map_err(|e| format!("建临时目录失败：{e}"))?;
    let mut browser = tokio::process::Command::new(&chrome)
        .args([
            "--headless=new",
            "--no-first-run",
            "--no-default-browser-check",
            "--disable-extensions",
            "--disable-sync",
            "--mute-audio",
            "--hide-scrollbars",
            "--disable-background-timer-throttling",
            "--disable-renderer-backgrounding",
            "--disable-backgrounding-occluded-windows",
            "--window-size=1280,720",
        ])
        .arg(format!(
            "--user-data-dir={}",
            dir.0.join("profile").display()
        ))
        .arg(format!("http://127.0.0.1:{port}/{secret}/canvas.html#film"))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| format!("打不开 {}：{e}", chrome.display()))?;
    let desk = Arc::new(Desk {
        prefix: format!("/{secret}/"),
        job: spec.job.to_string(),
        voice,
        tts,
        out: spec.out.clone(),
        tx: tx.clone(),
        film: Mutex::new(Film::default()),
        end: tokio::sync::Notify::new(),
        result: Mutex::new(None),
        beat: Mutex::new(Instant::now()),
        notes: Mutex::new(notes),
    });
    let serve = async {
        loop {
            let Ok((socket, _)) = listener.accept().await else {
                continue;
            };
            let desk = desk.clone();
            tokio::spawn(async move {
                let _ = desk.serve(socket).await;
            });
        }
    };
    let watch_stall = async {
        loop {
            tokio::time::sleep(Duration::from_secs(5)).await;
            let idle = desk.beat.lock().map(|b| b.elapsed()).unwrap_or_default();
            if idle > STALL {
                break;
            }
        }
    };
    let out = tokio::select! {
        _ = desk.end.notified() => desk.result.lock().ok().and_then(|mut r| r.take()).unwrap_or_else(|| Err("没有结果".into())),
        s = browser.wait() => Err(format!("浏览器自己退出了（{}）", s.map(|s| s.to_string()).unwrap_or_default())),
        _ = watch_stall => {
            let at = match &*tx.borrow() { State::Running { stage, .. } => stage.clone(), _ => String::new() };
            Err(format!("停在「{at}」{} 秒没有动静", STALL.as_secs()))
        }
        _ = serve => Err("本机服务停了".into()),
    };
    let _ = browser.kill().await;
    out?;
    let mut film = desk.film.lock().map(|f| f.clone()).unwrap_or_default();
    film.path = spec.out;
    film.notes = desk.notes.lock().map(|n| n.clone()).unwrap_or_default();
    Ok(film)
}

// ---- 配音 ----

enum Voice {
    None,
    Service(TtsConfig),
    /// macOS 自带的 `say`。
    System,
}

fn has_cjk(s: &str) -> bool {
    s.chars()
        .any(|c| matches!(c as u32, 0x3400..=0x9fff | 0xf900..=0xfaff))
}

/// `say` → WAV。
async fn system_say(text: &str) -> Result<Vec<u8>, String> {
    let file = std::env::temp_dir().join(format!("dock-say-{}.wav", token()));
    let voices: &[&str] = if has_cjk(text) {
        &["Tingting", "Lilian", ""]
    } else {
        &["Samantha", ""]
    };
    let mut last = String::new();
    for v in voices {
        let mut cmd = tokio::process::Command::new("/usr/bin/say");
        if !v.is_empty() {
            cmd.args(["-v", v]);
        }
        let out = cmd
            .args(["--file-format=WAVE", "--data-format=LEI16@24000", "-o"])
            .arg(&file)
            .arg("--")
            .arg(text)
            .stdin(Stdio::null())
            .kill_on_drop(true)
            .output()
            .await
            .map_err(|e| format!("系统朗读用不了：{e}"))?;
        if out.status.success() {
            let bytes = tokio::fs::read(&file)
                .await
                .map_err(|e| format!("读系统朗读的声音失败：{e}"));
            let _ = tokio::fs::remove_file(&file).await;
            return bytes;
        }
        last = String::from_utf8_lossy(&out.stderr).trim().to_string();
    }
    Err(format!("系统朗读失败：{last}"))
}

impl Voice {
    /// 一条片子从头到尾同一个嗓子：先试一句，语音服务通就用它，不通整条都用系统的声音。
    async fn choose(
        config: Result<Option<TtsConfig>, String>,
        tts: &Tts,
        notes: &mut Vec<String>,
    ) -> Voice {
        let system = |notes: &mut Vec<String>, why: String| {
            if cfg!(target_os = "macos") {
                notes.push(format!("{why}，这条用 macOS 自带的声音配音"));
                Voice::System
            } else {
                notes.push(format!("{why}，这条没有配音（字幕照常）"));
                Voice::None
            }
        };
        match config {
            Err(e) => system(notes, e),
            Ok(None) => system(notes, "没配语音服务（config.toml 的 [tts]）".into()),
            Ok(Some(c)) => match tts.speak(&c, "你好").await {
                Ok(_) => Voice::Service(c),
                Err(e) => system(notes, e),
            },
        }
    }
}

// ---- 本机服务 ----

struct Desk {
    prefix: String,
    job: String,
    voice: Voice,
    tts: Arc<Tts>,
    out: Option<PathBuf>,
    tx: watch::Sender<State>,
    film: Mutex<Film>,
    end: tokio::sync::Notify,
    result: Mutex<Option<Result<(), String>>>,
    /// 上一次有动静的时刻。
    beat: Mutex<Instant>,
    notes: Mutex<Vec<String>>,
}

impl Desk {
    fn finish(&self, r: Result<(), String>) {
        if let Ok(mut slot) = self.result.lock() {
            slot.get_or_insert(r);
        }
        self.end.notify_one();
    }

    async fn serve(&self, socket: TcpStream) -> std::io::Result<()> {
        let (read, mut write) = socket.into_split();
        let mut read = BufReader::new(read);
        let mut line = String::new();
        read.read_line(&mut line).await?;
        let mut parts = line.split_whitespace();
        let (method, target) = (
            parts.next().unwrap_or("").to_string(),
            parts.next().unwrap_or("").to_string(),
        );
        let mut len = 0usize;
        loop {
            let mut h = String::new();
            if read.read_line(&mut h).await? == 0 || h.trim().is_empty() {
                break;
            }
            if let Some((k, v)) = h.split_once(':') {
                if k.eq_ignore_ascii_case("content-length") {
                    len = v.trim().parse().unwrap_or(0);
                }
            }
        }
        let Some(path) = target.strip_prefix(&self.prefix) else {
            return respond(&mut write, 404, "text/plain", b"not found").await;
        };
        if len > MAX_UPLOAD {
            return respond(&mut write, 413, "text/plain", b"too large").await;
        }
        if let Ok(mut b) = self.beat.lock() {
            *b = Instant::now();
        }
        let (path, query) = path.split_once('?').unwrap_or((path, ""));
        let q = |key: &str| {
            query
                .split('&')
                .filter_map(|kv| kv.split_once('='))
                .find(|(k, _)| *k == key)
                .and_then(|(_, v)| v.parse::<f64>().ok())
        };
        match (method.as_str(), path) {
            ("GET", "canvas.html") => {
                respond(
                    &mut write,
                    200,
                    "text/html; charset=utf-8",
                    super::BOARD_HTML.as_bytes(),
                )
                .await
            }
            ("GET", "job.json") => {
                respond(&mut write, 200, "application/json", self.job.as_bytes()).await
            }
            ("POST", "film.mp4") => {
                let saved = self.save(&mut read, len).await;
                if saved.is_ok() {
                    if let Ok(mut f) = self.film.lock() {
                        f.seconds = q("seconds").unwrap_or(0.0);
                        f.muted = q("muted") == Some(1.0);
                    }
                }
                respond(&mut write, 200, "text/plain", b"ok").await?;
                self.finish(saved);
                Ok(())
            }
            ("POST", _) => {
                let mut body = vec![0u8; len.min(64 << 20)];
                read.read_exact(&mut body).await?;
                match path {
                    "speech" => {
                        let v: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
                        let text = v["text"].as_str().unwrap_or("");
                        match self.speak(text).await {
                            Some(wav) => respond(&mut write, 200, "audio/wav", &wav).await,
                            None => respond(&mut write, 503, "text/plain", b"no voice").await,
                        }
                    }
                    "progress" => {
                        if let Ok(v) = serde_json::from_slice::<Value>(&body) {
                            self.tx.send_replace(State::Running {
                                stage: v["stage"].as_str().unwrap_or("").to_string(),
                                p: v["p"].as_f64().unwrap_or(0.0).clamp(0.0, 1.0),
                            });
                        }
                        respond(&mut write, 200, "text/plain", b"ok").await
                    }
                    "poster.png" | "sheet.jpg" => {
                        if let Ok(mut f) = self.film.lock() {
                            f.pictures.push((
                                body,
                                if path == "sheet.jpg" {
                                    "image/jpeg"
                                } else {
                                    "image/png"
                                },
                            ));
                        }
                        respond(&mut write, 200, "text/plain", b"ok").await
                    }
                    // 预览：分镜图都交完了。
                    "done" => {
                        if let Ok(mut f) = self.film.lock() {
                            f.seconds = q("seconds").unwrap_or(0.0);
                        }
                        respond(&mut write, 200, "text/plain", b"ok").await?;
                        self.finish(Ok(()));
                        Ok(())
                    }
                    "error" => {
                        respond(&mut write, 200, "text/plain", b"ok").await?;
                        self.finish(Err(String::from_utf8_lossy(&body).trim().to_string()));
                        Ok(())
                    }
                    _ => respond(&mut write, 404, "text/plain", b"not found").await,
                }
            }
            _ => respond(&mut write, 404, "text/plain", b"not found").await,
        }
    }

    /// 边收边写临时文件，收全了再改名：断在一半不会留下打不开的 mp4。
    async fn save<R: tokio::io::AsyncRead + Unpin>(
        &self,
        read: &mut R,
        len: usize,
    ) -> Result<(), String> {
        let out = self.out.as_ref().ok_or("预览不存片子")?;
        if let Some(dir) = out.parent() {
            tokio::fs::create_dir_all(dir)
                .await
                .map_err(|e| format!("建目录 {} 失败：{e}", dir.display()))?;
        }
        let part = out.with_extension("mp4.part");
        let write = async {
            let mut f = tokio::fs::File::create(&part).await?;
            let n = tokio::io::copy(&mut read.take(len as u64), &mut f).await?;
            f.flush().await?;
            Ok::<u64, std::io::Error>(n)
        };
        let n = write
            .await
            .map_err(|e| format!("写 {} 失败：{e}", part.display()))?;
        if n != len as u64 || n == 0 {
            let _ = tokio::fs::remove_file(&part).await;
            return Err("成片没收全".into());
        }
        tokio::fs::rename(&part, out)
            .await
            .map_err(|e| format!("存 {} 失败：{e}", out.display()))
    }

    async fn speak(&self, text: &str) -> Option<Vec<u8>> {
        let r = match &self.voice {
            Voice::None => return None,
            Voice::Service(c) => self.tts.speak(c, text).await.map(|s| s.wav),
            Voice::System => system_say(text).await,
        };
        if let Ok(mut b) = self.beat.lock() {
            *b = Instant::now();
        }
        match r {
            Ok(wav) => Some(wav),
            Err(e) => {
                if let Ok(mut n) = self.notes.lock() {
                    n.push(format!("「{}」没配上音：{e}", super::scene::clip(text, 16)));
                }
                None
            }
        }
    }
}

async fn respond<W: tokio::io::AsyncWrite + Unpin>(
    w: &mut W,
    status: u16,
    mime: &str,
    body: &[u8],
) -> std::io::Result<()> {
    let head = format!(
        "HTTP/1.1 {status} X\r\ncontent-type: {mime}\r\ncontent-length: {}\r\ncache-control: no-store\r\nconnection: close\r\n\r\n",
        body.len()
    );
    w.write_all(head.as_bytes()).await?;
    w.write_all(body).await?;
    w.flush().await?;
    w.shutdown().await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn order() -> Order {
        Order {
            trace: vec![
                json!({ "say": "x", "beats": [{ "op": "title", "setPending": [{ "text": "网页：怎么/来的？" }] }] }),
            ],
            files: json!({}),
            rev: 1,
            page: "main".into(),
            page_title: "画布 1".into(),
            cwd: Some("/work".into()),
        }
    }

    #[test]
    fn the_file_is_named_after_the_title_and_never_overwrites() {
        assert_eq!(title_of(&json!({}), &order()), "网页：怎么/来的？");
        assert_eq!(title_of(&json!({ "title": " 自定 " }), &order()), "自定");
        let mut plain = order();
        plain.trace[0]["beats"] = json!([]);
        assert_eq!(title_of(&json!({}), &plain), "画布 1");
        plain
            .trace
            .push(json!({ "scene": { "id": "shop", "title": "漏掉的数量" }, "beats": [] }));
        assert_eq!(title_of(&json!({}), &plain), "漏掉的数量");
        assert_eq!(safe_name("a/b:c?  d"), "a b c d");
        assert_eq!(safe_name("///"), "讲解");
        assert_eq!(
            output_path(Some("out/x"), "t", Some("/work")),
            Path::new("/work/out/x.mp4")
        );
        assert_eq!(
            output_path(Some("/a/x.mp4"), "t", None),
            Path::new("/a/x.mp4")
        );
        let p = output_path(None, "标题", None);
        assert!(
            p.ends_with("Dock/标题.mp4") || p.to_string_lossy().contains("标题 "),
            "{p:?}"
        );
    }

    #[test]
    fn a_page_without_a_script_and_bad_options_say_why() {
        let mut o = order();
        o.trace.clear();
        assert!(spec(&json!({}), &o)
            .err()
            .unwrap()
            .contains("canvas_run_steps"));
        assert!(spec(&json!({ "music": "metal" }), &order())
            .err()
            .unwrap()
            .contains("calm"));
        assert!(spec(&json!({ "width": 99999 }), &order()).is_err());
        let s = spec(
            &json!({ "width": 1281, "preview": true, "steps": [2] }),
            &order(),
        )
        .ok()
        .unwrap();
        assert_eq!(
            (&s.job["width"], &s.job["steps"], s.out),
            (&json!(1282), &json!([2]), None)
        );
    }

    /// 服务只认带随机串的路径；剧本给得出去，成片收得回来。
    #[tokio::test]
    async fn the_desk_hands_out_the_script_and_takes_back_the_film() {
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("deep/film.mp4");
        let (tx, rx) = watch::channel(State::Running {
            stage: String::new(),
            p: 0.0,
        });
        let desk = Arc::new(Desk {
            prefix: "/s3cret/".into(),
            job: "{\"trace\":[]}".into(),
            voice: Voice::None,
            tts: Arc::new(Tts::new(dir.path())),
            out: Some(out.clone()),
            tx,
            film: Mutex::default(),
            end: tokio::sync::Notify::new(),
            result: Mutex::new(None),
            beat: Mutex::new(Instant::now()),
            notes: Mutex::default(),
        });
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let addr = listener.local_addr().unwrap();
        let d = desk.clone();
        tokio::spawn(async move {
            loop {
                let (s, _) = listener.accept().await.unwrap();
                let d = d.clone();
                tokio::spawn(async move { d.serve(s).await });
            }
        });
        let ask = |req: String| async move {
            let mut s = TcpStream::connect(addr).await.unwrap();
            s.write_all(req.as_bytes()).await.unwrap();
            let mut out = String::new();
            s.read_to_string(&mut out).await.unwrap();
            out
        };
        let post = |path: &str, body: &str| {
            format!(
                "POST {path} HTTP/1.1\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            )
        };
        assert!(ask("GET /job.json HTTP/1.1\r\n\r\n".into())
            .await
            .starts_with("HTTP/1.1 404"));
        assert!(ask("GET /s3cret/job.json HTTP/1.1\r\n\r\n".into())
            .await
            .ends_with("{\"trace\":[]}"));
        ask(post("/s3cret/progress", "{\"stage\":\"画面\",\"p\":0.5}")).await;
        assert_eq!(
            *rx.borrow(),
            State::Running {
                stage: "画面".into(),
                p: 0.5
            }
        );
        assert!(ask(post("/s3cret/speech", "{\"text\":\"x\"}"))
            .await
            .starts_with("HTTP/1.1 503"));
        ask(post("/s3cret/film.mp4?seconds=12.5&muted=1", "MP4!")).await;
        assert_eq!(std::fs::read(&out).unwrap(), b"MP4!");
        let f = desk.film.lock().unwrap().clone();
        assert_eq!((f.seconds, f.muted), (12.5, true));
        assert_eq!(desk.result.lock().unwrap().clone(), Some(Ok(())));
    }
}
