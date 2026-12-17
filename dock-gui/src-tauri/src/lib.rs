#[cfg(target_os = "macos")]
mod app_icon;
mod cua_pip;
mod dictation;
mod dock;
mod mcp_app;
mod pty;
mod remote;
mod secrets;
mod tunnel;
#[cfg(target_os = "macos")]
mod webkit;

use dictation::Dictation;
use dock::DockProcess;
use pty::Terminals;
use remote::{Remote, RemoteStore, Remotes, SshTarget, FATAL};
use serde::Serialize;
use tauri::ipc::Channel;
use tauri::{Emitter, Manager, RunEvent};
use tunnel::Tunnels;

/// 一次 WS 连接要的东西。本机：`ticket`（一次性，每次要新的）；远程：设备令牌 `token`。
/// `tunnel`：「测试连接」开的临时 SSH 隧道，测完前端拿它调 `remote_tunnel_close`。
#[derive(Serialize)]
struct Connection {
    ws: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    ticket: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    token: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tunnel: Option<u16>,
}

fn tunnel_ws(port: u16) -> String {
    format!("ws://127.0.0.1:{port}/api/ws")
}

/// ssh 经 `SSH_ASKPASS` 回调本程序要密码：环境变量里有就打印出来，回 `true`（main 直接退出）。
pub fn askpass() -> bool {
    let Some(password) = std::env::var_os(tunnel::ASKPASS_ENV) else {
        return false;
    };
    use std::io::Write;
    let mut out = std::io::stdout();
    let _ = out.write_all(password.to_string_lossy().as_bytes());
    let _ = out.write_all(b"\n");
    true
}

/// 一条已存远程连接的凭据：SSH 密码（密码登录才有）、隧道端口（走 SSH 的）、设备令牌。
/// 走 SSH 又没令牌的，经 SSH 在远端签一枚存进钥匙串。`temp` = 测试用的临时隧道。
fn remote_credentials(
    remotes: &RemoteStore,
    tunnels: &Tunnels,
    id: &str,
    temp: bool,
) -> Result<Connection, String> {
    let remote = remotes.get(id)?;
    let password = remotes.ssh_password(&remote)?;
    let (ws, tunnel) = match &remote.ssh {
        Some(ssh) if temp => {
            let port = tunnels.open_temp(ssh, password.as_deref())?;
            (tunnel_ws(port), Some(port))
        }
        Some(ssh) => (
            tunnel_ws(tunnels.ensure(&remote.id, ssh, password.as_deref())?),
            None,
        ),
        None => (remote::ws_url(&remote.url)?, None),
    };
    let token = match remotes.token(&remote.id) {
        Ok(Some(token)) => Ok(token),
        Ok(None) => match &remote.ssh {
            Some(ssh) => issue_token(remotes, &remote, ssh, password.as_deref()),
            None => Err(format!("{FATAL}钥匙串里没有这个连接的令牌，编辑连接重新填")),
        },
        Err(e) => Err(e),
    }
    .inspect_err(|_| {
        if let Some(port) = tunnel {
            tunnels.close_temp(port);
        }
    })?;
    Ok(Connection {
        ws,
        ticket: None,
        token: Some(token),
        tunnel,
    })
}

/// 经 SSH 在远端签一枚设备令牌，存进钥匙串。
fn issue_token(
    remotes: &RemoteStore,
    remote: &Remote,
    ssh: &SshTarget,
    password: Option<&str>,
) -> Result<String, String> {
    let token = tunnel::provision_token(ssh, password, &tunnel::device_name(&remote.id))?;
    remotes.set_token(&remote.id, token.clone())?;
    Ok(token)
}

/// 前端每次建 WS 连接前调一次。`id` 空 = 本机 Dock（一张新 ticket）；否则是那台远程
/// （设备令牌，走 SSH 的先确保这条连接自己的隧道，不拆别的）。
#[tauri::command]
async fn dock_connection(
    dock: tauri::State<'_, DockProcess>,
    remotes: tauri::State<'_, RemoteStore>,
    tunnels: tauri::State<'_, Tunnels>,
    id: Option<String>,
) -> Result<Connection, String> {
    let dock = dock.inner().clone();
    let remotes = remotes.inner().clone();
    let tunnels = tunnels.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        if let Some(id) = id.filter(|id| !id.is_empty()) {
            return remote_credentials(&remotes, &tunnels, &id, false);
        }
        let local = dock.connection()?;
        Ok(Connection {
            ws: local.ws,
            ticket: Some(local.ticket),
            token: None,
            tunnel: None,
        })
    })
    .await
    .map_err(|e| e.to_string())?
}

/// 连接名单（不含令牌）、打开了哪些、主界面正在看哪台（`foreground` 空 = 本机）。
#[tauri::command]
fn remote_list(remotes: tauri::State<'_, RemoteStore>) -> Remotes {
    remotes.load()
}

/// 新建 / 改一个远程连接。令牌只进钥匙串；改的时候 `token` 空着就保留原来的。
/// 改的是已经打开的那条（换了令牌 / 地址 / SSH）：只拆它自己的隧道，让那条连接重连。
/// 本机 Dock 和别的远程连接不动，页面不重载。
// 参数就是前端传来的字段（Tauri 命令按名字取），拆不开。
#[allow(clippy::too_many_arguments)]
#[tauri::command]
async fn remote_save(
    app: tauri::AppHandle,
    remotes: tauri::State<'_, RemoteStore>,
    tunnels: tauri::State<'_, Tunnels>,
    id: Option<String>,
    name: String,
    url: String,
    ssh: Option<SshTarget>,
    token: Option<String>,
    password: Option<String>,
) -> Result<Remote, String> {
    let remotes = remotes.inner().clone();
    let saved = tauri::async_runtime::spawn_blocking(move || {
        let saved = remotes.save(id, name, url, ssh, token, password)?;
        let opened = remotes.load().opened.iter().any(|x| x == &saved.id);
        Ok::<_, String>((saved, opened))
    })
    .await
    .map_err(|e| e.to_string())??;
    if saved.1 {
        tunnels.stop_id(&saved.0.id);
        let _ = app.emit("dock://gateway-reconnect", &saved.0.id);
    }
    Ok(saved.0)
}

/// 删一个远程连接。它正打开着就拆掉它的隧道；本机 Dock 继续跑，页面不重载。
#[tauri::command]
async fn remote_delete(
    app: tauri::AppHandle,
    remotes: tauri::State<'_, RemoteStore>,
    tunnels: tauri::State<'_, Tunnels>,
    id: String,
) -> Result<(), String> {
    let store = remotes.inner().clone();
    let was_open = {
        let id = id.clone();
        tauri::async_runtime::spawn_blocking(move || store.delete(&id))
    }
    .await
    .map_err(|e| e.to_string())??;
    if was_open {
        tunnels.stop_id(&id);
        let _ = app.emit("dock://gateway-closed", &id);
    }
    Ok(())
}

/// 打开一条远程连接：记下来，主界面可以切过去。不关本机 Dock，也不拆别的隧道。
#[tauri::command]
fn gateway_open(remotes: tauri::State<'_, RemoteStore>, id: String) -> Result<(), String> {
    remotes.retry_keychain();
    remotes.open_id(&id)
}

/// 「重新连接」：钥匙串上次被拒的话允许再问一次，拆掉这条的隧道，让它重连。
#[tauri::command]
fn gateway_retry(
    app: tauri::AppHandle,
    remotes: tauri::State<'_, RemoteStore>,
    tunnels: tauri::State<'_, Tunnels>,
    id: String,
) {
    remotes.retry_keychain();
    tunnels.stop_id(&id);
    let _ = app.emit("dock://gateway-reconnect", &id);
}

/// 重启一台走 SSH 的远程 Dock（停掉再拉起来，等它能连上），然后让这条连接重连。
/// 直连地址的没法从这里重启。
#[tauri::command]
async fn remote_restart(
    app: tauri::AppHandle,
    remotes: tauri::State<'_, RemoteStore>,
    tunnels: tauri::State<'_, Tunnels>,
    id: String,
) -> Result<(), String> {
    let remotes = remotes.inner().clone();
    let tunnels = tunnels.inner().clone();
    let rid = id.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let remote = remotes.get(&rid)?;
        let Some(ssh) = &remote.ssh else {
            return Err("直连地址的远程 Dock 要在那台机器上重启".to_string());
        };
        remotes.retry_keychain();
        let password = remotes.ssh_password(&remote)?;
        tunnels.restart(&remote.id, ssh, password.as_deref())
    })
    .await
    .map_err(|e| e.to_string())?
    .map_err(|e| e.replace(FATAL, ""))?;
    let _ = app.emit("dock://gateway-reconnect", &id);
    Ok(())
}

/// 走 SSH 的连接令牌失效（被撤销 / 远端换了 DOCK_HOME）：经 SSH 重签一枚，让它重连。
#[tauri::command]
async fn remote_reissue(
    app: tauri::AppHandle,
    remotes: tauri::State<'_, RemoteStore>,
    id: String,
) -> Result<(), String> {
    let remotes = remotes.inner().clone();
    let rid = id.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let remote = remotes.get(&rid)?;
        let Some(ssh) = &remote.ssh else {
            return Err("直连地址的连接要手动换令牌".to_string());
        };
        remotes.retry_keychain();
        let password = remotes.ssh_password(&remote)?;
        issue_token(&remotes, &remote, ssh, password.as_deref()).map(|_| ())
    })
    .await
    .map_err(|e| e.to_string())?
    .map_err(|e| e.replace(FATAL, ""))?;
    let _ = app.emit("dock://gateway-reconnect", &id);
    Ok(())
}

/// 关掉一条远程连接的 GUI 侧（套接字由前端关，这里拆隧道、从打开列表拿掉）。
/// 远端的 `dock serve` 继续跑。
#[tauri::command]
fn gateway_close(
    app: tauri::AppHandle,
    remotes: tauri::State<'_, RemoteStore>,
    tunnels: tauri::State<'_, Tunnels>,
    id: String,
) -> Result<(), String> {
    remotes.close_id(&id)?;
    tunnels.stop_id(&id);
    // 独立窗是另一份页面：靠这个事件停掉自己的重连。主窗口先把 store 卸了，再收到也是空操作。
    let _ = app.emit("dock://gateway-closed", &id);
    Ok(())
}

/// 主界面改看哪一台（`id` 空 = 本机）。不碰进程和隧道。
#[tauri::command]
fn gateway_focus(remotes: tauri::State<'_, RemoteStore>, id: Option<String>) -> Result<(), String> {
    remotes.focus(id.filter(|id| !id.is_empty()))
}

/// 「测试连接」：某个已存连接的地址和令牌（前端自己连一下试）。走 SSH 的开一条临时隧道。
#[tauri::command]
async fn remote_connection(
    remotes: tauri::State<'_, RemoteStore>,
    tunnels: tauri::State<'_, Tunnels>,
    id: String,
) -> Result<Connection, String> {
    let remotes = remotes.inner().clone();
    let tunnels = tunnels.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        remotes.retry_keychain();
        remote_credentials(&remotes, &tunnels, &id, true)
    })
    .await
    .map_err(|e| e.to_string())?
}

/// 「测试连接」还没存的 SSH 配置：开一条临时隧道（远端 Dock 没在跑会拉起来），回地址和隧道 id。
/// 密码登录没填密码、又是改已存的连接（`id`）：用存着的密码。
#[tauri::command]
async fn remote_tunnel_open(
    remotes: tauri::State<'_, RemoteStore>,
    tunnels: tauri::State<'_, Tunnels>,
    ssh: SshTarget,
    password: Option<String>,
    id: Option<String>,
) -> Result<Connection, String> {
    let remotes = remotes.inner().clone();
    let tunnels = tunnels.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let ssh = ssh.normalized()?;
        let password = match password.filter(|p| !p.is_empty()) {
            Some(pw) => Some(pw),
            None if ssh.password_auth => {
                let Some(id) = id else {
                    return Err("要填 SSH 密码".to_string());
                };
                remotes.retry_keychain();
                let mut saved = remotes.get(&id)?;
                saved.ssh = Some(ssh.clone());
                remotes.ssh_password(&saved)?
            }
            None => None,
        };
        let port = tunnels.open_temp(&ssh, password.as_deref())?;
        Ok(Connection {
            ws: tunnel_ws(port),
            ticket: None,
            token: None,
            tunnel: Some(port),
        })
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
fn remote_tunnel_close(tunnels: tauri::State<'_, Tunnels>, tunnel: u16) {
    tunnels.close_temp(tunnel);
}

/// 用户填的地址规范成 WS 地址（「测试连接」还没存的时候用），不合规矩回错。
#[tauri::command]
fn remote_ws_url(url: String) -> Result<String, String> {
    remote::ws_url(&url)
}

/// 独立窗 URL 带上它所属的网关（空 = 本机），这样这扇窗连同一台 Dock，而不是永远连本机。
fn with_gateway(url: String, gateway: &Option<String>) -> String {
    let Some(id) = gateway.as_deref().filter(|id| !id.is_empty()) else {
        return url;
    };
    let join = if url.contains('?') { '&' } else { '?' };
    format!("{url}{join}gateway={}", url_component(id))
}

/// 导出一段文本（MCP App 要下载的文本文件，比如画布卡片导出的 HTML）：弹「存储为」对话框，用户选了位置才写。
/// 写到哪儿只由对话框决定，前端给不了路径——内容出自模型 / 界面，不开任意写盘的口子。
/// 回写下的路径；用户取消回 `None`。
#[tauri::command]
async fn save_text_file(
    app: tauri::AppHandle,
    name: String,
    contents: String,
) -> Result<Option<String>, String> {
    use tauri_plugin_dialog::DialogExt;
    let picked = tauri::async_runtime::spawn_blocking(move || {
        let mut dialog = app.dialog().file().set_file_name(&name);
        if let Some(ext) = std::path::Path::new(&name)
            .extension()
            .and_then(|e| e.to_str())
        {
            dialog = dialog.add_filter(ext.to_uppercase(), &[ext]);
        }
        dialog.blocking_save_file()
    })
    .await
    .map_err(|e| e.to_string())?;
    let Some(path) = picked else { return Ok(None) };
    let path = path.into_path().map_err(|e| e.to_string())?;
    std::fs::write(&path, contents).map_err(|e| format!("写文件失败：{e}"))?;
    Ok(Some(path.display().to_string()))
}

/// 标准 Base64 解码（MCP Apps 的 `ui/download-file` 把文件内容放在 base64 里）。
fn decode_base64(input: &str) -> Result<Vec<u8>, String> {
    fn val(c: u8) -> Option<u32> {
        match c {
            b'A'..=b'Z' => Some((c - b'A') as u32),
            b'a'..=b'z' => Some((c - b'a') as u32 + 26),
            b'0'..=b'9' => Some((c - b'0') as u32 + 52),
            b'+' | b'-' => Some(62),
            b'/' | b'_' => Some(63),
            _ => None,
        }
    }
    let bytes: Vec<u8> = input
        .bytes()
        .filter(|c| !c.is_ascii_whitespace() && *c != b'=')
        .collect();
    let mut out = Vec::with_capacity(bytes.len() * 3 / 4);
    for chunk in bytes.chunks(4) {
        let mut acc = 0u32;
        for (i, &c) in chunk.iter().enumerate() {
            acc |= val(c).ok_or("文件内容不是合法的 base64")? << (18 - 6 * i);
        }
        let n = chunk.len();
        if n < 2 {
            return Err("文件内容不是合法的 base64".into());
        }
        out.push((acc >> 16) as u8);
        if n > 2 {
            out.push((acc >> 8) as u8);
        }
        if n > 3 {
            out.push(acc as u8);
        }
    }
    Ok(out)
}

/// MCP App 要下载的文件（`ui/download-file`，比如画布导出的视频）：弹「存储为」对话框，
/// 用户选了位置才写；写到哪儿只由对话框决定。回写下的路径；用户取消回 `None`。
#[tauri::command]
async fn save_base64_file(
    app: tauri::AppHandle,
    name: String,
    data: String,
) -> Result<Option<String>, String> {
    use tauri_plugin_dialog::DialogExt;
    let bytes = decode_base64(&data)?;
    // 只取文件名那一段：界面给的名字不能带路径。
    let name = std::path::Path::new(&name)
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|n| !n.is_empty())
        .unwrap_or("download")
        .to_string();
    let picked = tauri::async_runtime::spawn_blocking(move || {
        let mut dialog = app.dialog().file().set_file_name(&name);
        if let Some(ext) = std::path::Path::new(&name)
            .extension()
            .and_then(|e| e.to_str())
        {
            dialog = dialog.add_filter(ext.to_uppercase(), &[ext]);
        }
        dialog.blocking_save_file()
    })
    .await
    .map_err(|e| e.to_string())?;
    let Some(path) = picked else { return Ok(None) };
    let path = path.into_path().map_err(|e| e.to_string())?;
    std::fs::write(&path, bytes).map_err(|e| format!("写文件失败：{e}"))?;
    Ok(Some(path.display().to_string()))
}

/// 工作台把一格拖出窗口：给这个会话开一扇独立的聊天窗。
///
/// 新窗口是另一个 WebView，自己调 `dock_connection` 连一份 WS（ticket 一次性，
/// 复用不了），但连的是同一个 Dock 进程：两边订阅同一批线程，事件各推一份，
/// 状态自然对齐。窗口 label 形如 `chat-<会话 id>`，已经开着就只是聚焦。
#[tauri::command]
async fn open_chat_window(
    app: tauri::AppHandle,
    session_id: String,
    gateway: Option<String>,
    x: f64,
    y: f64,
) -> Result<(), String> {
    let gw = gateway.as_deref().filter(|id| !id.is_empty());
    let label = match gw {
        Some(id) => format!("chat-{}-{}", safe_label(id), safe_label(&session_id)),
        None => format!("chat-{}", safe_label(&session_id)),
    };
    let url = with_gateway(format!("index.html?session={session_id}"), &gateway);
    open_detached(&app, &label, url, (760.0, 840.0), x, y)
}

/// 右侧面板（浏览器 / 文件 / 桌面 / 子代理，以及画布等功能面板）拖出主窗口：开一扇只画这个面板的窗，跟着这个会话。
/// label 形如 `panel-<种类>-<会话 id>`：同一会话同一种面板只开一扇，已经开着就只是聚焦。
///
/// 插件面板（`plugin:<面板 id>`）不属于哪个会话：label 是 `panel-plugin-<面板 id>`，
/// 一个插件面板全局只开一扇；窗口小一点（监控 / 遥控用）。
///
/// MCP App 常驻面板（`mcp-app:<server>:<uri>`，两段各自 encodeURIComponent）跟着拖出时的会话
/// （项目也就定了）：label 是 `panel-mcpapp-<kind 的哈希>-<会话 id>`。kind 原样转进 URL 要再编码一层。
///
/// 跟会话的功能面板（SESSION_FEATURE_PANELS，如行为轨迹 `sandbox:trace`）同内置面板：
/// label 是 `panel-<kind 把 : 换成 ->-<会话 id>`，同一会话只开一扇。
#[tauri::command]
async fn open_panel_window(
    app: tauri::AppHandle,
    panel: String,
    session_id: String,
    gateway: Option<String>,
    x: f64,
    y: f64,
) -> Result<(), String> {
    if panel.starts_with("mcp-app:") {
        if !valid_app_panel(&panel) {
            return Err(format!("MCP App 面板不合法：{panel}"));
        }
        let label = match gateway.as_deref().filter(|id| !id.is_empty()) {
            Some(id) => format!(
                "panel-mcpapp-{:08x}-{}-{}",
                fnv32(&panel),
                safe_label(id),
                safe_label(&session_id)
            ),
            None => format!(
                "panel-mcpapp-{:08x}-{}",
                fnv32(&panel),
                safe_label(&session_id)
            ),
        };
        let url = with_gateway(
            format!(
                "index.html?session={session_id}&panel={}",
                url_component(&panel)
            ),
            &gateway,
        );
        return open_detached(&app, &label, url, (1000.0, 760.0), x, y);
    }
    if let Some(id) = panel.strip_prefix("plugin:") {
        if !valid_plugin_panel(id) {
            return Err(format!("插件面板 id 不合法：{id}"));
        }
        let label = match gateway.as_deref().filter(|g| !g.is_empty()) {
            Some(gw) => format!("panel-plugin-{}-{}", safe_label(gw), safe_label(id)),
            None => format!("panel-plugin-{}", safe_label(id)),
        };
        let url = with_gateway(format!("index.html?panel=plugin:{id}"), &gateway);
        return open_detached(&app, &label, url, (440.0, 680.0), x, y);
    }
    let (label, url) = session_panel_window(&panel, &session_id, &gateway)?;
    open_detached(&app, &label, url, (900.0, 760.0), x, y)
}

/// 跟会话的面板（内置面板、SESSION_FEATURE_PANELS）的独立窗：窗口 label 和 URL。不认的 kind 报错。
fn session_panel_window(
    panel: &str,
    session_id: &str,
    gateway: &Option<String>,
) -> Result<(String, String), String> {
    if !matches!(panel, "browser" | "files" | "desktop" | "subagents")
        && !SESSION_FEATURE_PANELS.contains(&panel)
    {
        return Err(format!("未知面板：{panel}"));
    }
    let name = panel.replace(':', "-");
    let label = match gateway.as_deref().filter(|id| !id.is_empty()) {
        Some(id) => format!("panel-{name}-{}-{}", safe_label(id), safe_label(session_id)),
        None => format!("panel-{name}-{}", safe_label(session_id)),
    };
    let url = with_gateway(
        format!(
            "index.html?session={session_id}&panel={}",
            url_component(panel)
        ),
        gateway,
    );
    Ok((label, url))
}

/// 能拖出成独立窗、跟着会话的功能面板（前端 registerPanel 时 `poppable` + `perSession`）。
/// 只认这几个固定的 kind：它们原样进窗口 label 和 URL。
const SESSION_FEATURE_PANELS: &[&str] = &["sandbox:trace"];

/// 插件面板已经开成独立窗了就把它提到前面，回 `true`；没开回 `false`（调用方在主窗口右侧打开）。
/// 点状态项时用：别在主窗口再开一份。
#[tauri::command]
fn focus_panel_window(app: tauri::AppHandle, panel: String, gateway: Option<String>) -> bool {
    let Some(id) = panel.strip_prefix("plugin:") else {
        return false;
    };
    if !valid_plugin_panel(id) {
        return false;
    }
    let label = match gateway.as_deref().filter(|g| !g.is_empty()) {
        Some(gw) => format!("panel-plugin-{}-{}", safe_label(gw), safe_label(id)),
        None => format!("panel-plugin-{}", safe_label(id)),
    };
    match app.get_webview_window(&label) {
        Some(win) => {
            let _ = win.unminimize();
            win.set_focus().is_ok()
        }
        None => false,
    }
}

/// `mcp-app:<server>:<uri>`：两段都是 encodeURIComponent 的输出（只有这些字符），冒号正好两个，最长 1024。
fn valid_app_panel(kind: &str) -> bool {
    let Some(rest) = kind.strip_prefix("mcp-app:") else {
        return false;
    };
    kind.len() <= 1024
        && rest.split(':').count() == 2
        && rest.split(':').all(|part| !part.is_empty())
        && rest.chars().all(|c| {
            c.is_ascii_alphanumeric()
                || matches!(
                    c,
                    '-' | '_' | '.' | '!' | '~' | '*' | '\'' | '(' | ')' | '%' | ':'
                )
        })
}

/// 进 URL 查询串的一段：字母数字和 `-_.~` 以外都按字节转 `%XX`。
fn url_component(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// FNV-1a 32 位：窗口 label 里给 MCP App 面板一个短而稳定的名字。
fn fnv32(s: &str) -> u32 {
    s.bytes().fold(0x811c9dc5u32, |h, b| {
        (h ^ b as u32).wrapping_mul(0x0100_0193)
    })
}

/// 插件面板 id 进窗口 label 和 URL：只认字母数字和 `_` `-` `.`，最长 64。
fn valid_plugin_panel(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
}

/// 窗口 label 只能是字母数字和 `-`。
fn safe_label(id: &str) -> String {
    id.replace(|c: char| !c.is_alphanumeric(), "-")
}

/// 开一扇独立窗（聊天 / 面板共用）；`x`、`y` 都是 0 = 系统默认位置。
fn open_detached(
    app: &tauri::AppHandle,
    label: &str,
    url: String,
    size: (f64, f64),
    x: f64,
    y: f64,
) -> Result<(), String> {
    if let Some(win) = app.get_webview_window(label) {
        return win.set_focus().map_err(|e| e.to_string());
    }
    // 落在拖手松开的地方，不要每扇都叠在屏幕左上角；夹回屏幕内，免得开在看不见的位置。
    let (w, h) = size;
    let pos = (x > 0.0 || y > 0.0).then(|| {
        let (mut x, mut y) = (x, y);
        if let Ok(Some(mon)) = app.monitor_from_point(x, y) {
            let sf = mon.scale_factor();
            let pos = mon.position().to_logical::<f64>(sf);
            let size = mon.size().to_logical::<f64>(sf);
            x = x.clamp(pos.x, (pos.x + size.width - w).max(pos.x));
            y = y.clamp(pos.y, (pos.y + size.height - h).max(pos.y));
        }
        (x, y)
    });
    #[cfg(target_os = "macos")]
    {
        // webview 配置只能在主线程建（webkit.rs）：整个 build 挪到主线程，结果捎回来。
        let (tx, rx) = std::sync::mpsc::channel();
        let (handle, label) = (app.clone(), label.to_string());
        app.run_on_main_thread(move || {
            let mtm = objc2::MainThreadMarker::new().expect("run_on_main_thread 在主线程");
            let built = detached_builder(&handle, &label, url, size, pos)
                .with_webview_configuration(webkit::configuration(mtm))
                .build();
            let _ = tx.send(built.map(|_| ()).map_err(|e| e.to_string()));
        })
        .map_err(|e| e.to_string())?;
        rx.recv().map_err(|e| e.to_string())?
    }
    #[cfg(not(target_os = "macos"))]
    detached_builder(app, label, url, size, pos)
        .build()
        .map(|_| ())
        .map_err(|e| e.to_string())
}

fn detached_builder<'a>(
    app: &'a tauri::AppHandle,
    label: &str,
    url: String,
    (w, h): (f64, f64),
    pos: Option<(f64, f64)>,
) -> tauri::WebviewWindowBuilder<'a, tauri::Wry, tauri::AppHandle> {
    let mut builder =
        tauri::WebviewWindowBuilder::new(app, label, tauri::WebviewUrl::App(url.into()))
            .title("Dock")
            .inner_size(w, h)
            .min_inner_size(420.0, 400.0);
    #[cfg(target_os = "macos")]
    {
        // 透明窗口（同主窗口）：玻璃材质下网页放透明，露出 macOS 原生材质（prefs.ts 的 syncNativeGlass）；
        // 平面模式靠页面自己的不透底。
        builder = builder
            .title_bar_style(tauri::TitleBarStyle::Overlay)
            .hidden_title(true)
            .traffic_light_position(tauri::LogicalPosition::new(16.0, 18.0))
            .transparent(true);
    }
    if let Some((x, y)) = pos {
        builder = builder.position(x, y);
    }
    builder
}

/// 工作台格子 / 右侧面板的拖手按下时调：等鼠标左键松开（最多一分钟），松手时光标在发起拖拽的
/// 窗口外，就在光标处开独立窗：带 `panel` 开那个面板，不带开这个会话的聊天窗。
/// 回 `true` = 开了（或聚焦了已开的那扇）。
///
/// 不靠 WebView 的 pointerup：光标出了窗口以后 WKWebView 还收不收得到松手不可靠，
/// 按下还会被当成选字。这里直接问系统鼠标键状态。
#[tauri::command]
async fn pop_out_drag(
    app: tauri::AppHandle,
    window: tauri::WebviewWindow,
    session_id: String,
    panel: Option<String>,
    gateway: Option<String>,
) -> Result<bool, String> {
    let released = tauri::async_runtime::spawn_blocking(|| {
        let start = std::time::Instant::now();
        while left_button_down() {
            if start.elapsed() > std::time::Duration::from_secs(60) {
                return false;
            }
            std::thread::sleep(std::time::Duration::from_millis(16));
        }
        true
    })
    .await
    .map_err(|e| e.to_string())?;
    if !released {
        return Ok(false);
    }
    let cursor = app.cursor_position().map_err(|e| e.to_string())?;
    let pos = window.outer_position().map_err(|e| e.to_string())?;
    let size = window.outer_size().map_err(|e| e.to_string())?;
    let inside = cursor.x >= pos.x as f64
        && cursor.x < pos.x as f64 + size.width as f64
        && cursor.y >= pos.y as f64
        && cursor.y < pos.y as f64 + size.height as f64;
    if inside {
        return Ok(false);
    }
    let sf = app
        .monitor_from_point(cursor.x, cursor.y)
        .ok()
        .flatten()
        .map(|m| m.scale_factor())
        .unwrap_or(window.scale_factor().map_err(|e| e.to_string())?);
    // 新窗口左上角稍微让开光标，松手处正好落在它的头栏上。
    let (x, y) = (cursor.x / sf - 40.0, cursor.y / sf - 16.0);
    match panel {
        Some(panel) => open_panel_window(app, panel, session_id, gateway, x, y).await?,
        None => open_chat_window(app, session_id, gateway, x, y).await?,
    }
    Ok(true)
}

/// 系统此刻鼠标左键按没按着。只在 macOS 上问得到；别的平台当作已经松开（拖出不生效）。
#[cfg(target_os = "macos")]
fn left_button_down() -> bool {
    #[link(name = "CoreGraphics", kind = "framework")]
    extern "C" {
        fn CGEventSourceButtonState(state_id: i32, button: u32) -> bool;
    }
    // kCGEventSourceStateCombinedSessionState = 0，kCGMouseButtonLeft = 0。
    unsafe { CGEventSourceButtonState(0, 0) }
}

#[cfg(not(target_os = "macos"))]
fn left_button_down() -> bool {
    false
}

/// 设置页「关于」：GUI 拉起的是哪个 Dock 可执行文件（规范化后的绝对路径）。
#[tauri::command]
fn dock_path() -> String {
    let bin = dock::dock_bin();
    std::fs::canonicalize(&bin)
        .unwrap_or(bin)
        .display()
        .to_string()
}

/// Dock 退出后，「重新启动」按钮调这个。
#[tauri::command]
fn dock_restart(app: tauri::AppHandle, dock: tauri::State<'_, DockProcess>) {
    dock.restart(app);
}

/// 底部终端：开一个登录 shell，输出走 `out`。返回终端 id。
#[tauri::command]
fn pty_spawn(
    webview: tauri::Webview,
    terms: tauri::State<'_, Terminals>,
    cwd: String,
    cols: u16,
    rows: u16,
    out: Channel,
) -> Result<u32, String> {
    terms.spawn(webview.label(), &cwd, cols, rows, out)
}

#[tauri::command]
fn pty_write(terms: tauri::State<'_, Terminals>, id: u32, data: String) -> Result<(), String> {
    terms.write(id, &data)
}

#[tauri::command]
fn pty_resize(
    terms: tauri::State<'_, Terminals>,
    id: u32,
    cols: u16,
    rows: u16,
) -> Result<(), String> {
    terms.resize(id, cols, rows)
}

#[tauri::command]
fn pty_kill(terms: tauri::State<'_, Terminals>, id: u32) {
    terms.kill(id);
}

/// 语音输入：拉起听写助手，事件（一行一个 JSON）走 `on_event`。返回这一路的 id。
#[tauri::command]
fn dictation_start(
    webview: tauri::Webview,
    dictation: tauri::State<'_, Dictation>,
    locale: Option<String>,
    on_event: Channel<String>,
) -> Result<u32, String> {
    dictation.start(webview.label(), locale, on_event)
}

/// 停止录音，已经录的识别完再结束。
#[tauri::command]
fn dictation_stop(dictation: tauri::State<'_, Dictation>, id: u32) {
    dictation.stop(id);
}

/// 不要了：立刻结束。
#[tauri::command]
fn dictation_cancel(dictation: tauri::State<'_, Dictation>, id: u32) {
    dictation.cancel(id);
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let dock = DockProcess::default();
    let terms = Terminals::default();
    let dictation = Dictation::default();
    let tunnels = Tunnels::default();
    tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_notification::init())
        .manage(dock.clone())
        .manage(terms.clone())
        .manage(dictation.clone())
        // 页面重载（开发时热更新、⌘R）：旧页面的终端标签没了，它开的 shell 一并收掉，不留孤儿。
        // 它开着的语音输入也一样（不然一直占着麦克风）。
        .on_page_load({
            let terms = terms.clone();
            let dictation = dictation.clone();
            move |webview, payload| {
                if payload.event() == tauri::webview::PageLoadEvent::Started {
                    terms.kill_owned_by(webview.label());
                    dictation.kill_owned_by(webview.label());
                }
            }
        })
        .manage(RemoteStore::default())
        // MCP App 界面的独立源（mcp_app.rs）：iframe 拿真实源，才能给 allow-same-origin。
        .manage(mcp_app::AppDocs::default())
        .register_uri_scheme_protocol(mcp_app::SCHEME, mcp_app::protocol)
        .manage(tunnels.clone())
        .setup(|app| {
            // 主窗口照 tauri.conf.json 的那份配置建（"create": false），macOS 上带 webkit.rs 的配置：
            // 60 帧封顶的开关只能在建 webview 前关。
            let main = app
                .config()
                .app
                .windows
                .iter()
                .find(|w| w.label == "main")
                .cloned()
                .expect("tauri.conf.json 缺 main 窗口");
            let builder = tauri::WebviewWindowBuilder::from_config(app.handle(), &main)?;
            #[cfg(target_os = "macos")]
            let builder = builder.with_webview_configuration(webkit::configuration(
                objc2::MainThreadMarker::new().expect("setup 在主线程"),
            ));
            builder.build()?;
            // 程序坞图标跟白天 / 黑夜走（app_icon.rs）。
            #[cfg(target_os = "macos")]
            app_icon::follow_system(app.handle());
            let remotes = app.state::<RemoteStore>();
            remotes.init(app.handle());
            // 本机 Dock 跟 GUI 同寿命。看远程的时候它也留着，上面的回合不会被停掉。
            app.state::<DockProcess>().spawn(app.handle().clone());
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            dock_connection,
            remote_list,
            remote_save,
            remote_delete,
            remote_connection,
            remote_tunnel_open,
            remote_tunnel_close,
            remote_ws_url,
            gateway_open,
            gateway_close,
            gateway_focus,
            gateway_retry,
            remote_restart,
            remote_reissue,
            dock_restart,
            dock_path,
            open_chat_window,
            open_panel_window,
            focus_panel_window,
            cua_pip::cua_pip_show,
            pop_out_drag,
            save_text_file,
            save_base64_file,
            pty_spawn,
            pty_write,
            pty_resize,
            pty_kill,
            dictation_start,
            dictation_stop,
            dictation_cancel,
            mcp_app::mcp_app_doc
        ])
        .build(tauri::generate_context!())
        .expect("error while building tauri application")
        .run(move |app, event| match event {
            // 窗口没了告诉各个窗口（载荷是 label）：关窗时那扇窗自己发的事件不一定发得出去，
            // 别的窗口靠这条把它开着的面板（MCP App 跨窗口路由）认作已关。
            RunEvent::WindowEvent {
                label,
                event: tauri::WindowEvent::Destroyed,
                ..
            } => {
                let _ = app.emit("window/destroyed", label);
            }
            RunEvent::Exit => {
                dock.shutdown();
                terms.kill_all();
                dictation.kill_current();
                tunnels.stop_all();
            }
            _ => {}
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_panels_include_sandbox_trace() {
        // 行为轨迹能开成独立窗：label 里冒号换成横杠，URL 里 kind 编码一层。
        let (label, url) = session_panel_window("sandbox:trace", "s1", &None).unwrap();
        assert_eq!(label, "panel-sandbox-trace-s1");
        assert_eq!(url, "index.html?session=s1&panel=sandbox%3Atrace");
        // 内置面板照旧。
        let (label, url) = session_panel_window("files", "s1", &None).unwrap();
        assert_eq!(label, "panel-files-s1");
        assert_eq!(url, "index.html?session=s1&panel=files");
        // 别的功能 kind 不认（各自要先登记）。
        assert!(session_panel_window("sandbox:other", "s1", &None).is_err());
        assert!(session_panel_window("changes:worktree", "s1", &None).is_err());
    }

    #[test]
    fn app_panel_kinds_are_checked_and_encoded() {
        // 前端 panelKind("canvas", "ui://canvas/board.html")。
        let kind = "mcp-app:canvas:ui%3A%2F%2Fcanvas%2Fboard.html";
        assert!(valid_app_panel(kind));
        assert!(!valid_app_panel("mcp-app:canvas"), "少一段");
        assert!(!valid_app_panel("mcp-app:a:b:c"), "多一段");
        assert!(!valid_app_panel("mcp-app::b"), "空段");
        assert!(!valid_app_panel("mcp-app:a:ui://x"), "没编码的 / 不认");
        assert!(!valid_app_panel("mcp-app:a&session=x:b"), "& 会拆查询串");
        assert!(!valid_app_panel(&format!("mcp-app:a:{}", "b".repeat(1100))));
        // 再编码一层：前端 query.get("panel") 解一层，拿回原样的 kind。
        assert_eq!(
            url_component(kind),
            "mcp-app%3Acanvas%3Aui%253A%252F%252Fcanvas%252Fboard.html"
        );
        assert_ne!(fnv32(kind), fnv32("mcp-app:canvas:ui%3A%2F%2Fother"));
    }
}

#[cfg(test)]
mod base64_tests {
    use super::decode_base64;

    #[test]
    fn decodes_standard_and_url_safe_base64() {
        assert_eq!(decode_base64("aGVsbG8=").unwrap(), b"hello");
        assert_eq!(decode_base64("aGVsbG8h").unwrap(), b"hello!");
        assert_eq!(decode_base64("aGk").unwrap(), b"hi");
        assert_eq!(decode_base64("/+8=").unwrap(), vec![0xff, 0xef]);
        assert_eq!(decode_base64("_-8=").unwrap(), vec![0xff, 0xef]);
        assert_eq!(decode_base64("aGVs\nbG8=").unwrap(), b"hello");
        assert!(decode_base64("a*b=").is_err());
        assert!(
            decode_base64("aGVsb").is_err(),
            "单个多余字符不是合法 base64"
        );
    }
}
