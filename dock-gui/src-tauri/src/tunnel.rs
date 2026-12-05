//! GUI 自己开的 SSH 隧道：`ssh -N -L 127.0.0.1:<本机随机端口>:127.0.0.1:<远端端口> user@host`。
//!
//! - 每个已打开的远程连接一条（`ensure`），同一条连接的窗口共用；切换前台不拆别的。
//! - 「测试连接」另开临时的（`open_temp` / `close_temp`），不碰已经打开的。
//! - 隧道通了还要看远端 Dock 在不在：经隧道发一个 HTTP 请求，回 `HTTP/` 才算在。
//!   不在就经 SSH 拉起来：填了启动命令跑它；没填就 `nohup dock serve --remote` 放后台
//!   （pid、日志在远端 `$DOCK_HOME/serve-<端口>.pid|log`），不要求 systemd。
//! - 设备令牌不用手填：经 SSH 跑 `dock device add dock-gui-<连接 id>` 签一枚（同名的先撤掉）。
//! - 只用系统的 `ssh`：认证走 ssh-agent / 私钥文件 / ~/.ssh/config（`BatchMode`，不弹密码框）；
//!   选了密码登录的，`SSH_ASKPASS` 指回 GUI 自己（`askpass`），密码经环境变量交给它，
//!   不进命令行、不落盘。

use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::remote::{SshTarget, FATAL};

/// 隧道建起来（本机端口能连上）最多等这么久。
const TUNNEL_WAIT: Duration = Duration::from_secs(20);
/// 跑完启动命令后等远端 Dock 起来最多这么久（要挂整棵插件树）。
const START_WAIT: Duration = Duration::from_secs(40);
/// 启动命令本身最多跑这么久。
const COMMAND_WAIT: Duration = Duration::from_secs(30);

struct Running {
    /// 连接 id + 配置：配置改了就重开。
    key: String,
    child: Child,
    port: u16,
    stderr: Arc<Mutex<String>>,
}

#[derive(Clone, Default)]
pub struct Tunnels {
    /// 已打开的远程连接各一条。切换前台不拆别的隧道。
    open: Arc<Mutex<HashMap<String, Running>>>,
    temps: Arc<Mutex<HashMap<u16, Running>>>,
}

impl Tunnels {
    /// 这条连接的隧道：还活着、配置没变就复用，否则只重开这一条。回本机端口。
    pub fn ensure(&self, id: &str, ssh: &SshTarget, password: Option<&str>) -> Result<u16, String> {
        let key = format!("{id}:{ssh:?}");
        let mut open = self.open.lock().unwrap();
        if let Some(running) = open.get_mut(id) {
            let alive = matches!(running.child.try_wait(), Ok(None));
            if alive && running.key == key {
                return Ok(running.port);
            }
            kill(running);
            open.remove(id);
        }
        let running = open_tunnel(key, ssh, password)?;
        let port = running.port;
        open.insert(id.to_string(), running);
        Ok(port)
    }

    /// 关掉这一条连接的隧道。别的连接不动。
    pub fn stop_id(&self, id: &str) {
        if let Some(mut running) = self.open.lock().unwrap().remove(id) {
            kill(&mut running);
        }
    }

    /// 「测试连接」用的临时隧道，回本机端口（也是关它用的 id）。
    pub fn open_temp(&self, ssh: &SshTarget, password: Option<&str>) -> Result<u16, String> {
        let running = open_tunnel(String::new(), ssh, password)?;
        let port = running.port;
        self.temps.lock().unwrap().insert(port, running);
        Ok(port)
    }

    pub fn close_temp(&self, port: u16) {
        if let Some(mut running) = self.temps.lock().unwrap().remove(&port) {
            kill(&mut running);
        }
    }

    /// 重启远端 Dock：停掉（pid 文件 / 按命令行找），再照常拉起来，等它能连上。
    /// 隧道还开着就留着（只是转发，远端换了进程照样通）。
    pub fn restart(&self, id: &str, ssh: &SshTarget, password: Option<&str>) -> Result<(), String> {
        run_remote(ssh, password, &stop_script(ssh.remote_port), COMMAND_WAIT)
            .map_err(|e| format!("停远端 Dock 失败：{e}"))?;
        start_remote(ssh, password)?;
        let port = self.ensure(id, ssh, password)?;
        wait_up(port, ssh, password)
    }

    pub fn stop_all(&self) {
        for (_, mut running) in self.open.lock().unwrap().drain() {
            kill(&mut running);
        }
        for (_, mut running) in self.temps.lock().unwrap().drain() {
            kill(&mut running);
        }
    }
}

fn kill(running: &mut Running) {
    let _ = running.child.kill();
    let _ = running.child.wait();
}

/// 开一条隧道并确认远端 Dock 在（不在就按启动命令拉起来）。
fn open_tunnel(key: String, ssh: &SshTarget, password: Option<&str>) -> Result<Running, String> {
    let port = free_port()?;
    let mut cmd = ssh_command(ssh, password);
    cmd.args([
        "-N",
        "-o",
        "ExitOnForwardFailure=yes",
        "-o",
        "ServerAliveInterval=15",
        "-o",
        "ServerAliveCountMax=3",
    ])
    .arg("-L")
    .arg(format!("127.0.0.1:{port}:127.0.0.1:{}", ssh.remote_port))
    .arg(destination(ssh))
    .stdin(Stdio::null())
    .stdout(Stdio::null())
    .stderr(Stdio::piped());
    let mut child = cmd.spawn().map_err(|e| format!("启动 ssh 失败：{e}"))?;
    let stderr = Arc::new(Mutex::new(String::new()));
    if let Some(mut pipe) = child.stderr.take() {
        let sink = stderr.clone();
        std::thread::spawn(move || {
            let mut buf = [0u8; 1024];
            while let Ok(n) = pipe.read(&mut buf) {
                if n == 0 {
                    break;
                }
                sink.lock()
                    .unwrap()
                    .push_str(&String::from_utf8_lossy(&buf[..n]));
            }
        });
    }
    let mut running = Running {
        key,
        child,
        port,
        stderr,
    };

    // 等本机端口能连上；ssh 先退出了就把它的报错带回去。
    let deadline = Instant::now() + TUNNEL_WAIT;
    loop {
        if let Ok(Some(status)) = running.child.try_wait() {
            std::thread::sleep(Duration::from_millis(100));
            let said = running.stderr.lock().unwrap().clone();
            return Err(ssh_failure(&said, &status.to_string(), ssh));
        }
        if TcpStream::connect_timeout(&([127, 0, 0, 1], port).into(), Duration::from_millis(300))
            .is_ok()
        {
            break;
        }
        if Instant::now() > deadline {
            kill(&mut running);
            return Err(format!(
                "SSH 隧道 {} 秒没建起来（{}）",
                TUNNEL_WAIT.as_secs(),
                destination(ssh)
            ));
        }
        std::thread::sleep(Duration::from_millis(200));
    }

    if gateway_up(port) {
        return Ok(running);
    }
    let started = start_remote(ssh, password).and_then(|()| wait_up(port, ssh, password));
    match started {
        Ok(()) => Ok(running),
        Err(e) => {
            kill(&mut running);
            Err(e)
        }
    }
}

/// 远端 Dock 没在跑：填了启动命令跑它，没填就自己放后台。
fn start_remote(ssh: &SshTarget, password: Option<&str>) -> Result<(), String> {
    let script = match ssh.start_command.as_deref() {
        Some(custom) => custom.to_string(),
        None => start_script(ssh.remote_port),
    };
    run_remote(ssh, password, &script, COMMAND_WAIT)
        .map(|_| ())
        .map_err(|e| format!("{FATAL}启动远端 Dock 失败：{e}"))
}

/// 拉起来以后等网关能连上。超时就把远端日志最后一行带回去（自己拉起的才有日志）。
fn wait_up(port: u16, ssh: &SshTarget, password: Option<&str>) -> Result<(), String> {
    let deadline = Instant::now() + START_WAIT;
    while Instant::now() < deadline {
        if gateway_up(port) {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(500));
    }
    let hint = match ssh.start_command {
        Some(_) => String::new(),
        None => run_remote(
            ssh,
            password,
            &log_tail_script(ssh.remote_port),
            COMMAND_WAIT,
        )
        .ok()
        .and_then(|out| last_line(&out).map(|l| format!("：{l}")))
        .unwrap_or_default(),
    };
    Err(format!(
        "{FATAL}远端 Dock {} 秒内没起来（{}:{}）{hint}",
        START_WAIT.as_secs(),
        ssh.host,
        ssh.remote_port
    ))
}

/// 经 SSH 在远端签一枚设备令牌（同名的先撤掉，重签不会堆出一串旧设备）。
pub fn provision_token(
    ssh: &SshTarget,
    password: Option<&str>,
    device: &str,
) -> Result<String, String> {
    let out = run_remote(ssh, password, &provision_script(device), COMMAND_WAIT)
        .map_err(|e| format!("{FATAL}经 SSH 签设备令牌失败：{e}"))?;
    token_in(&out)
        .ok_or_else(|| format!("{FATAL}经 SSH 签设备令牌失败：dock device add 没有打印令牌"))
}

/// `dock device add` 的输出里单独一行的 `dock_…`。
fn token_in(out: &str) -> Option<String> {
    out.lines()
        .map(str::trim)
        .find(|l| l.starts_with("dock_") && l.len() > 5 && !l.contains(char::is_whitespace))
        .map(str::to_string)
}

/// 这条连接在远端的设备名。只用连接 id（字母数字），进脚本不用转义。
pub fn device_name(id: &str) -> String {
    let id: String = id.chars().filter(char::is_ascii_alphanumeric).collect();
    format!("dock-gui-{id}")
}

/// 找远端的 `dock`：PATH → 登录 shell 的 PATH → 常见安装位置。都没有就退出 127。
const LOCATE_DOCK: &str = r#"D=$(command -v dock 2>/dev/null)
[ -n "$D" ] || D=$("${SHELL:-/bin/sh}" -lc "command -v dock" 2>/dev/null </dev/null | tail -n 1)
for p in "$HOME/.cargo/bin/dock" "$HOME/.local/bin/dock" /usr/local/bin/dock /usr/bin/dock /opt/dock/bin/dock; do
  [ -n "$D" ] && [ -x "$D" ] && break
  D=""
  [ -x "$p" ] && D="$p"
done
if [ -z "$D" ] || [ ! -x "$D" ]; then
  echo "远端找不到 dock（PATH、~/.cargo/bin、~/.local/bin、/usr/local/bin 都没有）" >&2
  exit 127
fi
H="${DOCK_HOME:-$HOME/.dock}"
mkdir -p "$H"
"#;

fn start_script(port: u16) -> String {
    format!(
        r#"{LOCATE_DOCK}S=""
command -v setsid >/dev/null 2>&1 && S=setsid
nohup $S "$D" serve --remote --bind 127.0.0.1:{port} >>"$H/serve-{port}.log" 2>&1 </dev/null &
echo $! >"$H/serve-{port}.pid"
"#
    )
}

/// 停掉这个端口上的 `dock serve --remote`：先认 pid 文件，再按命令行找（`[s]` 免得匹配到这段脚本自己）。
/// 默认端口 18990 的还认不带 `--bind` 的（systemd 单元常这么写）。
fn stop_script(port: u16) -> String {
    let pattern = if port == 18990 {
        "[s]erve --remote( --bind 127.0.0.1:18990)?$".to_string()
    } else {
        format!("[s]erve --remote --bind 127.0.0.1:{port}$")
    };
    format!(
        r#"H="${{DOCK_HOME:-$HOME/.dock}}"
P="$H/serve-{port}.pid"
if [ -f "$P" ]; then kill "$(cat "$P")" 2>/dev/null; rm -f "$P"; fi
pkill -f "{pattern}" 2>/dev/null
i=0
while pgrep -f "{pattern}" >/dev/null 2>&1 && [ $i -lt 50 ]; do sleep 0.2; i=$((i+1)); done
pkill -9 -f "{pattern}" 2>/dev/null
exit 0
"#
    )
}

fn provision_script(device: &str) -> String {
    format!(
        r#"{LOCATE_DOCK}"$D" device revoke {device} >/dev/null 2>&1
"$D" device add {device}
"#
    )
}

fn log_tail_script(port: u16) -> String {
    format!(r#"tail -n 5 "${{DOCK_HOME:-$HOME/.dock}}/serve-{port}.log" 2>/dev/null"#)
}

/// 远端登录 shell 不一定是 sh（zsh、fish）：脚本整个包进 `sh -c '…'`。
fn sh_c(script: &str) -> String {
    format!("sh -c '{}'", script.replace('\'', "'\\''"))
}

/// 经隧道问一下 `/api/ws`：网关在会回 HTTP 响应（400，因为没升级）；远端端口没人听时
/// ssh 会直接关掉这条通道，读到 EOF。
fn gateway_up(port: u16) -> bool {
    let Ok(mut stream) =
        TcpStream::connect_timeout(&([127, 0, 0, 1], port).into(), Duration::from_secs(2))
    else {
        return false;
    };
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let request =
        format!("GET /api/ws HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n");
    if stream.write_all(request.as_bytes()).is_err() {
        return false;
    }
    let mut head = [0u8; 5];
    matches!(stream.read_exact(&mut head), Ok(())) && &head == b"HTTP/"
}

/// 经 SSH 在远端跑一段 sh 脚本，回它的 stdout。非零退出就把最后一行输出带回去。
fn run_remote(
    ssh: &SshTarget,
    password: Option<&str>,
    script: &str,
    wait: Duration,
) -> Result<String, String> {
    let mut child = ssh_command(ssh, password)
        .arg(destination(ssh))
        .arg("--")
        .arg(sh_c(script))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("启动 ssh 失败：{e}"))?;
    // 边跑边读，输出多了也不会把管道塞满卡住。
    let collect = |pipe: Option<Box<dyn Read + Send>>| {
        std::thread::spawn(move || {
            let mut out = String::new();
            if let Some(mut pipe) = pipe {
                let _ = pipe.read_to_string(&mut out);
            }
            out
        })
    };
    let stdout = collect(
        child
            .stdout
            .take()
            .map(|p| Box::new(p) as Box<dyn Read + Send>),
    );
    let stderr = collect(
        child
            .stderr
            .take()
            .map(|p| Box::new(p) as Box<dyn Read + Send>),
    );
    let deadline = Instant::now() + wait;
    let status = loop {
        if let Some(status) = child.try_wait().map_err(|e| e.to_string())? {
            break status;
        }
        if Instant::now() > deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Err(format!("远端命令跑了 {} 秒还没结束", wait.as_secs()));
        }
        std::thread::sleep(Duration::from_millis(200));
    };
    let out = stdout.join().unwrap_or_default();
    let err = stderr.join().unwrap_or_default();
    if status.success() {
        return Ok(out);
    }
    if status.code() == Some(255) {
        // ssh 自己失败（连不上 / 认证）。
        return Err(ssh_failure(&err, &status.to_string(), ssh).replace(FATAL, ""));
    }
    Err(format!(
        "（{status}）{}",
        last_line(&err)
            .or_else(|| last_line(&out))
            .unwrap_or("没有输出")
    ))
}

/// ssh 经 `SSH_ASKPASS` 回调 GUI 自己时，密码放在这个环境变量里（main.rs 认它）。
pub const ASKPASS_ENV: &str = "DOCK_GUI_SSH_PASSWORD";

/// 隧道和远端命令共用的 ssh 参数：新主机自动记下指纹、连不上 10 秒放弃。
/// 密钥登录用 `BatchMode`（不弹框）；密码登录让 ssh 经 askpass 问 GUI 自己要，只问一次。
fn ssh_command(ssh: &SshTarget, password: Option<&str>) -> Command {
    let mut cmd = Command::new("ssh");
    cmd.args([
        "-o",
        "StrictHostKeyChecking=accept-new",
        "-o",
        "ConnectTimeout=10",
    ]);
    match (password, std::env::current_exe()) {
        (Some(password), Ok(exe)) => {
            cmd.args([
                "-o",
                "BatchMode=no",
                "-o",
                "NumberOfPasswordPrompts=1",
                "-o",
                "PreferredAuthentications=keyboard-interactive,password,publickey",
            ])
            .env("SSH_ASKPASS", exe)
            .env("SSH_ASKPASS_REQUIRE", "force")
            .env(ASKPASS_ENV, password);
            // 老版本 ssh 没有 DISPLAY 就不用 askpass。
            if std::env::var_os("DISPLAY").is_none() {
                cmd.env("DISPLAY", "dock-gui");
            }
        }
        _ => {
            cmd.args(["-o", "BatchMode=yes"]);
        }
    }
    if let Some(port) = ssh.port {
        cmd.arg("-p").arg(port.to_string());
    }
    if let Some(identity) = &ssh.identity {
        cmd.arg("-i")
            .arg(expand_home(identity))
            .args(["-o", "IdentitiesOnly=yes"]);
    }
    cmd
}

fn destination(ssh: &SshTarget) -> String {
    format!("{}@{}", ssh.user, ssh.host)
}

fn expand_home(path: &str) -> String {
    match (path.strip_prefix("~/"), std::env::var("HOME")) {
        (Some(rest), Ok(home)) => format!("{home}/{rest}"),
        _ => path.to_string(),
    }
}

/// 问系统要一个空闲端口再放掉给 ssh 用（中间被别人抢了的话 ssh 会 ExitOnForwardFailure）。
fn free_port() -> Result<u16, String> {
    let listener = TcpListener::bind("127.0.0.1:0").map_err(|e| format!("找不到空闲端口：{e}"))?;
    listener
        .local_addr()
        .map(|a| a.port())
        .map_err(|e| e.to_string())
}

fn last_line(text: &str) -> Option<&str> {
    text.lines().map(str::trim).rfind(|l| !l.is_empty())
}

/// ssh 退出了：认证 / 主机指纹 / 私钥问题再试也没用，标成 fatal；网络问题留给重连。
fn ssh_failure(stderr: &str, status: &str, ssh: &SshTarget) -> String {
    let line = last_line(stderr).unwrap_or(status).to_string();
    let fatal = [
        "Permission denied",
        "Host key verification failed",
        "Identity file",
        "no such identity",
        "Bad configuration",
    ]
    .iter()
    .any(|needle| stderr.contains(needle));
    let message = format!("SSH 连不上（{}）：{line}", destination(ssh));
    if fatal {
        format!("{FATAL}{message}")
    } else {
        message
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn target() -> SshTarget {
        SshTarget {
            host: "h.example.com".into(),
            user: "root".into(),
            port: None,
            identity: None,
            password_auth: false,
            remote_port: 18990,
            start_command: None,
        }
    }

    #[test]
    fn auth_failures_are_fatal_network_ones_are_not() {
        let denied = ssh_failure(
            "root@h: Permission denied (publickey).\n",
            "exit status: 255",
            &target(),
        );
        assert!(denied.starts_with(FATAL), "{denied}");
        assert!(denied.contains("Permission denied"), "{denied}");
        let timeout = ssh_failure(
            "ssh: connect to host h port 22: Operation timed out\n",
            "exit status: 255",
            &target(),
        );
        assert!(!timeout.starts_with(FATAL), "{timeout}");
    }

    /// 远端登录 shell 收到的就是 `sh_c` 的结果：本机用 sh 再解释一遍，脚本原样跑到。
    #[test]
    fn scripts_survive_the_remote_shell() {
        let script = "printf '%s|' \"it's\" '$HOME' \"a\\\\b\"";
        let out = Command::new("sh")
            .arg("-c")
            .arg(sh_c(script))
            .output()
            .unwrap();
        assert_eq!(String::from_utf8_lossy(&out.stdout), "it's|$HOME|a\\b|");
        for script in [
            start_script(18990),
            stop_script(18990),
            stop_script(19001),
            provision_script(&device_name("r18f3a")),
            log_tail_script(18990),
        ] {
            let checked = Command::new("sh")
                .arg("-n")
                .arg("-c")
                .arg(&script)
                .output()
                .unwrap();
            assert!(
                checked.status.success(),
                "{script}\n{}",
                String::from_utf8_lossy(&checked.stderr)
            );
        }
    }

    #[test]
    fn stop_pattern_does_not_match_its_own_script() {
        let script = stop_script(19001);
        let pattern = "serve --remote --bind 127.0.0.1:19001";
        assert!(
            !script.contains(pattern),
            "脚本自己的命令行会被 pkill 匹配到"
        );
        assert!(script.contains("[s]erve --remote --bind 127.0.0.1:19001$"));
    }

    #[test]
    fn issued_token_is_read_from_device_add_output() {
        let out = "已添加设备「dock-gui-r1」（id ab12）。令牌只显示这一次：\n\ndock_AbC-_9\n\n客户端连接时填：wss://<你的域名>/api/ws 和这个令牌。\n";
        assert_eq!(token_in(out).as_deref(), Some("dock_AbC-_9"));
        assert_eq!(token_in("dock_\n"), None);
        assert_eq!(device_name("r1a-b"), "dock-gui-r1ab");
    }

    #[test]
    fn gateway_probe_tells_http_from_closed_channel() {
        // 回 HTTP 的「网关」。
        let http = TcpListener::bind("127.0.0.1:0").unwrap();
        let http_port = http.local_addr().unwrap().port();
        std::thread::spawn(move || {
            let (mut s, _) = http.accept().unwrap();
            let mut buf = [0u8; 256];
            let _ = s.read(&mut buf);
            let _ = s.write_all(b"HTTP/1.1 400 Bad Request\r\n\r\n");
        });
        assert!(gateway_up(http_port));
        // 收下连接就关（ssh 在远端端口没人听时就是这样）。
        let closed = TcpListener::bind("127.0.0.1:0").unwrap();
        let closed_port = closed.local_addr().unwrap().port();
        std::thread::spawn(move || {
            let (s, _) = closed.accept().unwrap();
            drop(s);
        });
        assert!(!gateway_up(closed_port));
    }
}
