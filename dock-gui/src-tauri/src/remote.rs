//! 远程 Dock（`dock serve --remote`）的连接配置。
//!
//! - 名单在 App 数据目录的 `remotes.json`：`{ opened, foreground, remotes: [{ id, name, url, ssh? }] }`。
//!   `opened` 是同时连着的远程连接；`foreground` 空 = 主界面正在看本机 Dock。
//!   旧文件里的 `active` 会在读的时候迁进 `opened` / `foreground`。
//! - 两种连法：直连 `url`（反向代理 / Tailscale / 自己开的隧道），或 `ssh`：GUI 自己开 SSH 隧道
//!   （见 tunnel.rs），远端 Dock 没在跑时还能经 SSH 跑一条启动命令。
//! - 设备令牌、SSH 密码只进 macOS 钥匙串，全部连接共用一条（见 secrets.rs）。
//!   走 SSH 的连接不用填令牌：第一次连时经 SSH 在远端 `dock device add` 签一枚（见 tunnel.rs）。
//! - `url` 存用户填的样子；连的时候规范成 `wss://…/api/ws`。和 SDK 同一条规矩：
//!   只认 `https`，`http` 只允许回环（SSH 隧道、本机测试）。

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Manager, Url};

use crate::secrets::Secrets;

const WS_PATH: &str = "/api/ws";
/// 不会自己好的错误带这个前缀（拿不到令牌、SSH 认证失败、远端 Dock 起不来）：前端认得出来，
/// 不再自动重连——再试只会再弹授权框 / 再撞一次认证。
pub const FATAL: &str = "[fatal] ";

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Remote {
    pub id: String,
    pub name: String,
    /// 直连地址；走 SSH 的连接是空串。
    #[serde(default)]
    pub url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ssh: Option<SshTarget>,
}

/// 经 SSH 隧道连远端 Dock：`ssh -L 本机随机端口:127.0.0.1:remote_port user@host`。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SshTarget {
    pub host: String,
    pub user: String,
    #[serde(default)]
    pub port: Option<u16>,
    /// 私钥文件；空着走 ssh-agent / ~/.ssh/config。
    #[serde(default)]
    pub identity: Option<String>,
    /// 用密码登录（密码在钥匙串里，经 `SSH_ASKPASS` 交给 ssh）。
    #[serde(default)]
    pub password_auth: bool,
    /// 远端 `dock serve --remote --bind 127.0.0.1:<这个>`。
    pub remote_port: u16,
    /// 远端 Dock 没在跑时经 SSH 跑这条（如 `systemctl start dock`）。
    /// 空着 = GUI 自己在远端 `nohup dock serve --remote` 拉起来（见 tunnel.rs）。
    #[serde(default)]
    pub start_command: Option<String>,
}

impl SshTarget {
    /// 去掉空白、空串当没填；必填项不全就报错。
    pub fn normalized(mut self) -> Result<Self, String> {
        self.host = self.host.trim().to_string();
        self.user = self.user.trim().to_string();
        if self.host.is_empty() {
            return Err("SSH 主机不能为空".into());
        }
        if self.user.is_empty() {
            return Err("SSH 用户不能为空".into());
        }
        if self.remote_port == 0 {
            return Err("远端端口不能为空".into());
        }
        let blank = |v: Option<String>| v.map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
        self.identity = if self.password_auth {
            None
        } else {
            blank(self.identity)
        };
        self.start_command = blank(self.start_command);
        Ok(self)
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Remotes {
    /// 同时打开的远程连接（本机 Dock 不写在这里，它跟 GUI 同寿命）。
    #[serde(default)]
    pub opened: Vec<String>,
    /// 主界面正在看的远程连接。空 = 本机。
    #[serde(default)]
    pub foreground: Option<String>,
    /// 旧字段：唯一的「当前连接」。读进来后迁走，不再写回。
    #[serde(default, skip_serializing)]
    pub active: Option<String>,
    #[serde(default)]
    pub remotes: Vec<Remote>,
}

/// 丢掉指着已经不存在的连接，并把旧的 `active` 迁成「打开且正在看」。
pub fn normalize(mut remotes: Remotes) -> Remotes {
    let known: std::collections::HashSet<String> =
        remotes.remotes.iter().map(|r| r.id.clone()).collect();
    if remotes.opened.is_empty() {
        if let Some(id) = remotes.active.clone().filter(|id| known.contains(id)) {
            remotes.opened.push(id.clone());
            if remotes.foreground.is_none() {
                remotes.foreground = Some(id);
            }
        }
    }
    remotes.opened.retain(|id| known.contains(id));
    let mut seen = std::collections::HashSet::new();
    remotes.opened.retain(|id| seen.insert(id.clone()));
    if remotes
        .foreground
        .as_deref()
        .is_some_and(|id| !remotes.opened.iter().any(|x| x == id))
    {
        remotes.foreground = None;
    }
    remotes.active = None;
    remotes
}

#[derive(Clone, Default)]
pub struct RemoteStore {
    inner: Arc<Mutex<Option<PathBuf>>>,
    /// 钥匙串里的令牌和 SSH 密码（进程内缓存，启动后只读一次）。
    secrets: Secrets,
}

impl RemoteStore {
    pub fn init(&self, app: &AppHandle) {
        *self.inner.lock().unwrap() = app
            .path()
            .app_data_dir()
            .ok()
            .map(|d| d.join("remotes.json"));
    }

    fn file(&self) -> Result<PathBuf, String> {
        self.inner
            .lock()
            .unwrap()
            .clone()
            .ok_or_else(|| "找不到 App 数据目录".into())
    }

    /// 读名单。文件不在 = 没配过；坏了也当没配过（只是连接名单，不值得卡住启动）。
    pub fn load(&self) -> Remotes {
        let Ok(file) = self.file() else {
            return Remotes::default();
        };
        std::fs::read_to_string(&file)
            .ok()
            .and_then(|s| serde_json::from_str::<Remotes>(&s).ok())
            .map(normalize)
            .unwrap_or_default()
    }

    fn store(&self, remotes: &Remotes) -> Result<(), String> {
        let file = self.file()?;
        if let Some(dir) = file.parent() {
            std::fs::create_dir_all(dir).map_err(|e| format!("建不了数据目录：{e}"))?;
        }
        let text = serde_json::to_string_pretty(remotes).map_err(|e| e.to_string())?;
        let tmp = file.with_extension("json.tmp");
        std::fs::write(&tmp, text).map_err(|e| format!("写连接名单失败：{e}"))?;
        std::fs::rename(&tmp, &file).map_err(|e| format!("写连接名单失败：{e}"))
    }

    /// 新建（`id` 空）或改一个连接。`token` / `password` 空着 = 保留原来的。
    /// 直连的新建必须给令牌；走 SSH 的可以不给（第一次连时经 SSH 签）。
    /// 选了密码登录的新建必须给密码；改成密钥登录就把存着的密码删掉。
    pub fn save(
        &self,
        id: Option<String>,
        name: String,
        url: String,
        ssh: Option<SshTarget>,
        token: Option<String>,
        password: Option<String>,
    ) -> Result<Remote, String> {
        let name = name.trim().to_string();
        if name.is_empty() {
            return Err("名字不能为空".into());
        }
        let ssh = ssh.map(SshTarget::normalized).transpose()?;
        let url = if ssh.is_some() {
            String::new()
        } else {
            url.trim().to_string()
        };
        if ssh.is_none() {
            ws_url(&url)?;
        }
        let token = token
            .map(|t| t.trim().to_string())
            .filter(|t| !t.is_empty());
        let password_auth = ssh.as_ref().is_some_and(|s| s.password_auth);
        let password = password.filter(|p| !p.is_empty() && password_auth);
        let mut remotes = self.load();
        let had_password = id
            .as_ref()
            .and_then(|id| remotes.remotes.iter().find(|r| &r.id == id))
            .and_then(|r| r.ssh.as_ref())
            .is_some_and(|s| s.password_auth);
        if remotes
            .remotes
            .iter()
            .any(|r| r.name == name && Some(&r.id) != id.as_ref())
        {
            return Err(format!("已经有叫「{name}」的连接了"));
        }
        let remote = match id {
            Some(id) => {
                let found = remotes
                    .remotes
                    .iter_mut()
                    .find(|r| r.id == id)
                    .ok_or_else(|| "这个连接已经不在了".to_string())?;
                found.name = name;
                found.url = url;
                found.ssh = ssh;
                found.clone()
            }
            None => {
                if token.is_none() && ssh.is_none() {
                    return Err("要填设备令牌（在远端跑 dock device add 拿到）".into());
                }
                if password_auth && password.is_none() {
                    return Err("要填 SSH 密码".into());
                }
                let remote = Remote {
                    id: new_id(),
                    name,
                    url,
                    ssh,
                };
                remotes.remotes.push(remote.clone());
                remote
            }
        };
        // 用户动了这条连接：钥匙串上次被拒的话允许再问一次。
        self.secrets.retry();
        let known: Vec<String> = remotes.remotes.iter().map(|r| r.id.clone()).collect();
        let id = remote.id.clone();
        // 只改名字 / 地址不碰钥匙串。从密码登录改成密钥登录：存着的密码删掉。
        if token.is_some() || password.is_some() || (had_password && !password_auth) {
            self.secrets.update(&known, |v| {
                if let Some(token) = token {
                    v.tokens.insert(id.clone(), token);
                }
                match password {
                    Some(pw) => {
                        v.passwords.insert(id.clone(), pw);
                    }
                    None if !password_auth => {
                        v.passwords.remove(&id);
                    }
                    None => {}
                }
            })?;
        }
        self.store(&remotes)?;
        Ok(remote)
    }

    /// 删一个连接，连同钥匙串里的令牌。它正打开着就从打开列表里拿掉，回 `true`。
    pub fn delete(&self, id: &str) -> Result<bool, String> {
        let mut remotes = self.load();
        let was_open = remotes.opened.iter().any(|x| x == id);
        remotes.remotes.retain(|r| r.id != id);
        remotes.opened.retain(|x| x != id);
        if remotes.foreground.as_deref() == Some(id) {
            remotes.foreground = None;
        }
        self.store(&remotes)?;
        let known: Vec<String> = remotes.remotes.iter().map(|r| r.id.clone()).collect();
        self.secrets.forget(id, &known);
        Ok(was_open)
    }

    /// 把一条远程连接记成打开（主界面可以切过去）。已经打开过就不变。
    pub fn open_id(&self, id: &str) -> Result<(), String> {
        let mut remotes = self.load();
        if !remotes.remotes.iter().any(|r| r.id == id) {
            return Err("这个连接已经不在了".into());
        }
        if !remotes.opened.iter().any(|x| x == id) {
            remotes.opened.push(id.to_string());
            self.store(&remotes)?;
        }
        Ok(())
    }

    /// 从打开列表拿掉。正在看它就退回本机。回它是否曾经是前台。
    pub fn close_id(&self, id: &str) -> Result<bool, String> {
        let mut remotes = self.load();
        let was_foreground = remotes.foreground.as_deref() == Some(id);
        remotes.opened.retain(|x| x != id);
        if was_foreground {
            remotes.foreground = None;
        }
        self.store(&remotes)?;
        Ok(was_foreground)
    }

    /// 主界面改看哪一台。`None` 是本机。远程的必须已经打开。
    pub fn focus(&self, id: Option<String>) -> Result<(), String> {
        let mut remotes = self.load();
        if let Some(id) = &id {
            if !remotes.opened.iter().any(|x| x == id) {
                return Err("这个连接还没打开".into());
            }
        }
        remotes.foreground = id;
        self.store(&remotes)?;
        Ok(())
    }

    pub fn get(&self, id: &str) -> Result<Remote, String> {
        self.load()
            .remotes
            .into_iter()
            .find(|r| r.id == id)
            .ok_or_else(|| "这个连接已经不在了".to_string())
    }

    fn known(&self) -> Vec<String> {
        self.load().remotes.into_iter().map(|r| r.id).collect()
    }

    /// 这个连接的设备令牌。没有回 `None`（走 SSH 的由调用方经 SSH 去签一枚）。
    pub fn token(&self, id: &str) -> Result<Option<String>, String> {
        self.secrets.token(id, &self.known())
    }

    /// 经 SSH 签到的令牌存起来。
    pub fn set_token(&self, id: &str, token: String) -> Result<(), String> {
        self.secrets.update(&self.known(), |v| {
            v.tokens.insert(id.to_string(), token);
        })
    }

    /// 这条连接的 SSH 密码（只有选了密码登录的才要）。
    pub fn ssh_password(&self, remote: &Remote) -> Result<Option<String>, String> {
        match &remote.ssh {
            Some(ssh) if ssh.password_auth => {
                match self.secrets.password(&remote.id, &self.known())? {
                    Some(pw) => Ok(Some(pw)),
                    None => Err(format!(
                        "{FATAL}钥匙串里没有这个连接的 SSH 密码，编辑连接重新填"
                    )),
                }
            }
            _ => Ok(None),
        }
    }

    /// 用户主动重连 / 测试：钥匙串上次被拒的话允许再问一次。
    pub fn retry_keychain(&self) {
        self.secrets.retry();
    }
}

fn new_id() -> String {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or_default();
    format!("r{nanos:x}")
}

/// 用户填的地址 → WS 地址。`https://host[/前缀]` → `wss://host[/前缀]/api/ws`；
/// 已经写到 `/api/ws` 的不再追加。`http` / `ws` 只允许回环。
pub fn ws_url(raw: &str) -> Result<String, String> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Err("地址不能为空".into());
    }
    let mut url = Url::parse(raw).map_err(|_| format!("看不懂的地址：{raw}"))?;
    let secure = match url.scheme() {
        "https" | "wss" => true,
        "http" | "ws" => false,
        other => return Err(format!("地址要用 https://（不认 {other}://）")),
    };
    let host = url.host_str().unwrap_or("").to_string();
    if host.is_empty() {
        return Err(format!("地址里没有主机名：{raw}"));
    }
    if !secure && !is_loopback(&host) {
        return Err(
            "远程地址要用 https://；http:// 只允许 127.0.0.1 / localhost（SSH 隧道）".into(),
        );
    }
    url.set_scheme(if secure { "wss" } else { "ws" })
        .map_err(|_| format!("看不懂的地址：{raw}"))?;
    let path = url.path().trim_end_matches('/').to_string();
    if !path.ends_with(WS_PATH) {
        url.set_path(&format!("{path}{WS_PATH}"));
    }
    url.set_query(None);
    url.set_fragment(None);
    Ok(url.to_string())
}

fn is_loopback(host: &str) -> bool {
    let host = host.trim_start_matches('[').trim_end_matches(']');
    host == "localhost"
        || host
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback())
}

#[cfg(test)]
mod tests {
    use super::ws_url;

    #[test]
    fn old_active_remote_becomes_opened_foreground() {
        let raw = super::Remotes {
            active: Some("abc".into()),
            remotes: vec![super::Remote {
                id: "abc".into(),
                name: "办公室".into(),
                url: "https://dock.example".into(),
                ssh: None,
            }],
            ..super::Remotes::default()
        };
        let next = super::normalize(raw);
        assert_eq!(next.opened, vec!["abc".to_string()]);
        assert_eq!(next.foreground.as_deref(), Some("abc"));
        assert!(next.active.is_none());
    }

    #[test]
    fn foreground_must_be_one_of_the_opened() {
        let raw = super::Remotes {
            opened: vec!["abc".into()],
            foreground: Some("gone".into()),
            remotes: vec![super::Remote {
                id: "abc".into(),
                name: "办公室".into(),
                url: String::new(),
                ssh: None,
            }],
            ..super::Remotes::default()
        };
        let next = super::normalize(raw);
        assert!(next.foreground.is_none());
        assert_eq!(next.opened, vec!["abc".to_string()]);
    }

    #[test]
    fn ws_url_normalizes_and_guards_plain_http() {
        assert_eq!(
            ws_url("https://dock.example.com").unwrap(),
            "wss://dock.example.com/api/ws"
        );
        assert_eq!(
            ws_url("https://dock.example.com/").unwrap(),
            "wss://dock.example.com/api/ws"
        );
        assert_eq!(
            ws_url("https://h.example.com/dock/").unwrap(),
            "wss://h.example.com/dock/api/ws"
        );
        assert_eq!(
            ws_url("wss://h.example.com/api/ws").unwrap(),
            "wss://h.example.com/api/ws"
        );
        assert_eq!(
            ws_url("http://127.0.0.1:18990").unwrap(),
            "ws://127.0.0.1:18990/api/ws"
        );
        assert_eq!(
            ws_url("http://localhost:18990").unwrap(),
            "ws://localhost:18990/api/ws"
        );
        assert_eq!(
            ws_url("http://[::1]:18990").unwrap(),
            "ws://[::1]:18990/api/ws"
        );
        assert!(ws_url("http://dock.example.com").is_err());
        assert!(ws_url("ws://10.0.0.2:18990").is_err());
        assert!(ws_url("ftp://dock.example.com").is_err());
        assert!(ws_url("dock.example.com").is_err());
        assert!(ws_url("").is_err());
    }
}
