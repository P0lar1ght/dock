//! Disk-backed Cordis plugins. Directory name is the stable pluginId.
//!
//! `{project}/.dock/plugins/<id>/` overlays `~/.dock/plugins/<id>/`. 这是模型侧
//! **唯一**的插件生命周期（对齐 DSH 的 Plugin Manager）：写文件 →
//! `cordis_plugin reload` → 用新能力验证。每次 reload 把 `source.rhai` 读成一个
//! 不可变的新 Package；跑不起来就回到上一版继续跑，原因留给 `cordis_inspect`。

use std::path::{Path, PathBuf};

use indexmap::IndexMap;
use serde::Deserialize;
use serde_json::json;

use super::registry::{PersistScope, PluginOrigin, Surface};
use super::{AttemptStatus, DefineReceipt, DefineTarget, DynamicRunner, RunMode, SourceInput};
use crate::host::slash::{slash_entry_from_define, SlashEntry};
use crate::names::PERMISSIONS;
use crate::tools::dynamic_runner::factories::RHAI_FACTORY;
use crate::tools::dynamic_runner::rhai_host::{FILE_TOO_LARGE, MAX_FILE_SOURCE};
use cordis::Context;
use dock_base::config::dock_home;

/// Session id of autoloaded disk plugins. Visible to every chat session.
pub const PERSIST_SESSION: &str = "*";

/// `plugin.toml` 里认得的键。认不得的不报错（老插件可能写了别的），但 reload
/// 回执里会提一句——`[permission]` 少个 s 这种错不该静默吞掉。
const MANIFEST_KEYS: &[&str] = &[
    "name",
    "purpose",
    "factory",
    "enabled",
    "command",
    "kind",
    "text",
    "title",
    "send",
    "description",
    "permissions",
];

#[derive(Clone, Debug, Default, Deserialize)]
struct PluginManifest {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    purpose: Option<String>,
    #[serde(default)]
    factory: Option<String>,
    #[serde(default)]
    enabled: Option<bool>,
    #[serde(default)]
    command: Option<String>,
    #[serde(default)]
    kind: Option<String>,
    #[serde(default)]
    text: Option<String>,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    send: Option<bool>,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    permissions: ManifestPermissions,
}

#[derive(Clone, Debug, Default, Deserialize)]
struct ManifestPermissions {
    /// 免逐次确认的 HTTP host：`api.example.com` 或 `*.example.com`。
    #[serde(default)]
    http: Vec<String>,
}

#[derive(Clone, Debug)]
pub struct DiskSpec {
    pub id: String,
    pub path: PathBuf,
    pub scope: PersistScope,
    pub name: String,
    pub purpose: String,
    pub factory: String,
    pub enabled: bool,
    pub source_path: Option<PathBuf>,
    pub contrib: Option<SlashEntry>,
    /// `[permissions] http`，已规范成小写。
    pub http_allow: Vec<String>,
    /// 读 `plugin.toml` 时发现的小问题（认不得的键）。不挡加载。
    pub warnings: Vec<String>,
}

/// 项目级 = **正在跑的那个会话**的工作目录（桌面 GUI 每个会话一个项目）；不在任何
/// 一轮里（启动、TUI 视图）就是进程 cwd——TUI 从哪启动就认哪的项目插件，和以前一样。
pub fn persist_root(scope: PersistScope) -> PathBuf {
    match scope {
        PersistScope::User => dock_home().join("plugins"),
        PersistScope::Project => project_root(&crate::session::cwd::current_cwd()),
    }
}

/// 某个项目目录下的插件根：`<项目>/.dock/plugins`。
pub fn project_root(project: &Path) -> PathBuf {
    project.join(".dock").join("plugins")
}

/// Dock 自带的插件（编译期嵌入，启动时物化到 `$DOCK_HOME/bundled/plugins/`），按用户级信任，
/// 优先级最低：同 id 的用户级 / 项目级插件盖住它。
///
/// harness 自己的策略都在这里（docs/HARNESS-POLICY.md）：系统提示怎么拼、规约 / 记忆 /
/// 目录 / 名册 / MCP 工具清单怎么进对话、循环什么时候算卡住、分出 agent 时的工作区。Rust 只给机制和
/// 视图（`host.view`）。
///
/// 开发时设 `DOCK_BUNDLED_DIR` 指向这份源码目录：同名文件盖住下面嵌入的副本，
/// `cordis_plugin reload` 会重新物化再读，改 `.rhai` 不用重编。见 [`bundled_payload`]。
pub(crate) const BUILTIN_FILES: &[(&str, &str)] = &[
    (
        "system-prompt/plugin.toml",
        include_str!("builtin/system-prompt/plugin.toml"),
    ),
    (
        "system-prompt/source.rhai",
        include_str!("builtin/system-prompt/source.rhai"),
    ),
    (
        "instructions/plugin.toml",
        include_str!("builtin/instructions/plugin.toml"),
    ),
    (
        "instructions/source.rhai",
        include_str!("builtin/instructions/source.rhai"),
    ),
    (
        "memory/plugin.toml",
        include_str!("builtin/memory/plugin.toml"),
    ),
    (
        "memory/source.rhai",
        include_str!("builtin/memory/source.rhai"),
    ),
    ("chat/plugin.toml", include_str!("builtin/chat/plugin.toml")),
    ("chat/source.rhai", include_str!("builtin/chat/source.rhai")),
    (
        "listings/plugin.toml",
        include_str!("builtin/listings/plugin.toml"),
    ),
    (
        "listings/source.rhai",
        include_str!("builtin/listings/source.rhai"),
    ),
    (
        "roster/plugin.toml",
        include_str!("builtin/roster/plugin.toml"),
    ),
    (
        "roster/source.rhai",
        include_str!("builtin/roster/source.rhai"),
    ),
    ("mcp/plugin.toml", include_str!("builtin/mcp/plugin.toml")),
    ("mcp/source.rhai", include_str!("builtin/mcp/source.rhai")),
    (
        "diagnostics/plugin.toml",
        include_str!("builtin/diagnostics/plugin.toml"),
    ),
    (
        "diagnostics/source.rhai",
        include_str!("builtin/diagnostics/source.rhai"),
    ),
    (
        "loop-guard/plugin.toml",
        include_str!("builtin/loop-guard/plugin.toml"),
    ),
    (
        "loop-guard/source.rhai",
        include_str!("builtin/loop-guard/source.rhai"),
    ),
    (
        "workspace/plugin.toml",
        include_str!("builtin/workspace/plugin.toml"),
    ),
    (
        "workspace/source.rhai",
        include_str!("builtin/workspace/source.rhai"),
    ),
];

/// `dir` 是不是自带插件根（`$DOCK_HOME/bundled/plugins/`）下的一个插件目录。
pub fn is_bundled_dir(dir: &Path) -> bool {
    dir.parent()
        .is_some_and(|root| same_dir(root, &bundled_plugins_root()))
}

fn bundled_plugins_root() -> PathBuf {
    dock_home().join("bundled").join("plugins")
}

/// 复制一个插件目录（连子目录，不跟符号链接）。
fn copy_dir(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        let dest = to.join(entry.file_name());
        if kind.is_dir() {
            copy_dir(&entry.path(), &dest)?;
        } else if kind.is_file() {
            std::fs::copy(entry.path(), dest)?;
        }
    }
    Ok(())
}

/// `id` 是不是一颗 Dock 自带插件的 id（不论现在跑的是自带那份，还是盖住它的同名插件）。
/// 预设的 `plugins` 名单不管它们（[`crate::agent::presets::AgentPresets::allows_plugin`]）。
/// 设了 `DOCK_BUNDLED_DIR` 时，那个目录里多出来的合法插件也算。
pub fn is_bundled_id(id: &str) -> bool {
    EMBEDDED_IDS.contains(id)
        || DEV_IDS
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .is_some_and(|ids| ids.contains(id))
}

/// 编译进二进制的自带插件 id。只算一次：`is_bundled_id` 在每次钩子调用、每次列工具表时
/// 都会走到（预设名单豁免），不能每次重拷一遍源码。
static EMBEDDED_IDS: std::sync::LazyLock<std::collections::HashSet<&'static str>> =
    std::sync::LazyLock::new(|| {
        BUILTIN_FILES
            .iter()
            .filter_map(|(rel, _)| rel.split('/').next())
            .collect()
    });

/// `DOCK_BUNDLED_DIR` 最近一次物化（[`bundled_root`]）带上的额外 id。只在物化时更新：
/// 热路径上不读开发目录。开发目录没设或不可用时是 `None`。
static DEV_IDS: std::sync::RwLock<Option<std::collections::HashSet<String>>> =
    std::sync::RwLock::new(None);

fn bundled_ids() -> std::collections::HashSet<String> {
    let mut ids: std::collections::HashSet<String> =
        EMBEDDED_IDS.iter().map(|id| id.to_string()).collect();
    if let Some(dev) = DEV_IDS.read().unwrap_or_else(|e| e.into_inner()).as_ref() {
        ids.extend(dev.iter().cloned());
    }
    ids
}

/// 这一次物化用的是哪一份清单。
#[derive(Clone, Copy, PartialEq, Eq)]
enum Payload {
    /// 只有编译进去的那份（没设 `DOCK_BUNDLED_DIR`）：清单之外的旧目录删掉（升级后改名 /
    /// 去掉的自带插件不留在盘上）。
    Embedded,
    /// 开发目录可用：按开发目录 + 编译进去的那份清理。
    Dev,
    /// 设了开发目录但这次不是目录 / 读不了：保留已物化的额外插件，但不加载它们。
    Fallback,
}

/// 这一次要物化的自带插件文件：编译进去的那份，再被 `DOCK_BUNDLED_DIR` 盖住。
///
/// 环境变量指向仓库里的 `dynamic_runner/builtin/`（或同样形状的目录，每个插件一个子目录，
/// 里面是 `plugin.toml` 与 `source.rhai`）。同相对路径的文件用磁盘上的替换嵌入的；目录里
/// 多出来的合法插件一并带上。目录没设、是空的、不是目录、或读失败时，只用嵌入的那份，
/// 已经物化的不删。不跟符号链接。超过 [`MAX_FILE_SOURCE`] 的文件跳过（reload 也读不进去）。
/// 第二个返回值说这一份清单从哪来（[`Payload`]），决定清不清旧目录。
fn bundled_payload() -> (Vec<(String, Vec<u8>)>, Payload) {
    let mut files: IndexMap<String, Vec<u8>> = BUILTIN_FILES
        .iter()
        .map(|(rel, content)| ((*rel).to_string(), content.as_bytes().to_vec()))
        .collect();
    let dir = match bundled_dev_dir() {
        DevDir::Unset => return (files.into_iter().collect(), Payload::Embedded),
        // 设了但不是目录（拔掉的盘、拼错的路径）：和读不了一样，旧的额外插件留着。
        DevDir::Unusable => return (files.into_iter().collect(), Payload::Fallback),
        DevDir::Dir(dir) => dir,
    };
    match read_bundled_dev(&dir) {
        Ok(over) => {
            if over.is_empty() {
                warn_bundled_once(&format!(
                    "DOCK_BUNDLED_DIR（{}）里没有自带插件，仍用编译进二进制的那份",
                    dir.display()
                ));
            } else {
                warn_bundled_once(&format!(
                    "DOCK_BUNDLED_DIR：自带插件从 {} 读，改完 cordis_plugin reload 即生效",
                    dir.display()
                ));
                for (rel, bytes) in over {
                    files.insert(rel, bytes);
                }
                return (files.into_iter().collect(), Payload::Dev);
            }
        }
        Err(e) => warn_bundled_once(&format!(
            "读不了 DOCK_BUNDLED_DIR（{}）：{e}。自带插件仍用编译进二进制的那份",
            dir.display()
        )),
    }
    (files.into_iter().collect(), Payload::Fallback)
}

enum DevDir {
    /// 没设（或空串）。
    Unset,
    /// 设了但不是目录。
    Unusable,
    Dir(PathBuf),
}

/// `DOCK_BUNDLED_DIR` 设了且是个目录才算开发模式。空串当没设。不是目录就说一声，
/// 这次只用嵌入的那份。
fn bundled_dev_dir() -> DevDir {
    let Ok(raw) = std::env::var("DOCK_BUNDLED_DIR") else {
        return DevDir::Unset;
    };
    let raw = raw.trim();
    if raw.is_empty() {
        return DevDir::Unset;
    }
    let path = PathBuf::from(raw);
    if path.is_dir() {
        return DevDir::Dir(path);
    }
    warn_bundled_once(&format!(
        "DOCK_BUNDLED_DIR 不是目录（{raw}），自带插件仍用编译进二进制的那份"
    ));
    DevDir::Unusable
}

/// 读开发目录一层：每个合法 id 子目录里的普通文件。不递归、不跟符号链接。
/// 根目录列不出来才是错（调用方退回嵌入的那份）；单个文件读不了就跳过并说一声。
fn read_bundled_dev(dir: &Path) -> std::io::Result<Vec<(String, Vec<u8>)>> {
    let mut out = Vec::new();
    for entry in std::fs::read_dir(dir)? {
        let Ok(entry) = entry else {
            continue;
        };
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        if !kind.is_dir() {
            continue;
        }
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        if !valid_disk_id(name) {
            continue;
        }
        let plugin = entry.path();
        if !plugin.join("plugin.toml").is_file() && !plugin.join("source.rhai").is_file() {
            continue;
        }
        let Ok(files) = std::fs::read_dir(&plugin) else {
            warn_bundled_once(&format!("读不了 DOCK_BUNDLED_DIR 的 {name}/，跳过"));
            continue;
        };
        for file in files {
            let Ok(file) = file else {
                continue;
            };
            let Ok(kind) = file.file_type() else {
                continue;
            };
            if !kind.is_file() {
                continue;
            }
            let fname = file.file_name();
            let Some(fname) = fname.to_str() else {
                continue;
            };
            if fname.starts_with('.') {
                continue;
            }
            let path = file.path();
            let Ok(bytes) = std::fs::read(&path) else {
                warn_bundled_once(&format!("读不了 DOCK_BUNDLED_DIR 的 {name}/{fname}，跳过"));
                continue;
            };
            if bytes.len() > MAX_FILE_SOURCE {
                warn_bundled_once(&format!(
                    "DOCK_BUNDLED_DIR 的 {name}/{fname} 超过 1MiB，跳过"
                ));
                continue;
            }
            out.push((format!("{name}/{fname}"), bytes));
        }
    }
    Ok(out)
}

fn warn_bundled_once(msg: &str) {
    use std::sync::Mutex;
    static SEEN: Mutex<Vec<String>> = Mutex::new(Vec::new());
    let mut seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
    if seen.iter().any(|s| s == msg) {
        return;
    }
    seen.push(msg.to_string());
    eprintln!("[cordis] {msg}");
}

/// 把自带插件写到 `$DOCK_HOME/bundled/plugins/`，回这个根。源码跟着二进制走（变了就重写）；
/// 设了 `DOCK_BUNDLED_DIR` 时同名文件以那个目录为准，所以改源码再 reload 不用重编。
/// `plugin.toml` 只在没有时写——设置里停用写的 `enabled = false` 要留得住。
/// 开发目录提供有效清单时，清掉其中已移除的额外插件；回退到嵌入副本时保留物化目录。
pub fn bundled_root() -> PathBuf {
    let root = bundled_plugins_root();
    let (files, payload) = bundled_payload();
    // 热路径（`is_bundled_id`）只看这份缓存：开发目录里多出来的 id 在这里记下。
    *DEV_IDS.write().unwrap_or_else(|e| e.into_inner()) = (payload == Payload::Dev).then(|| {
        files
            .iter()
            .filter_map(|(rel, _)| rel.split('/').next())
            .filter(|id| !EMBEDDED_IDS.contains(id))
            .map(str::to_string)
            .collect()
    });
    let prune_stale = payload != Payload::Fallback;
    for (rel, content) in &files {
        let path = root.join(rel);
        let keep = if rel.ends_with("plugin.toml") {
            path.is_file()
        } else {
            std::fs::read(&path).is_ok_and(|old| old == content.as_slice())
        };
        if keep {
            continue;
        }
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let _ = std::fs::write(&path, content);
    }
    if prune_stale {
        if let Ok(entries) = std::fs::read_dir(&root) {
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().to_string();
                let known = files
                    .iter()
                    .any(|(rel, _)| rel.split('/').next() == Some(name.as_str()));
                if !known && entry.path().is_dir() {
                    let _ = std::fs::remove_dir_all(entry.path());
                }
            }
        }
    }
    root
}

/// 自带、用户级在前，项目级在后：扫描时后面的覆盖前面的（同 id 项目级胜出，用户级盖住自带）。
pub fn plugin_roots() -> Vec<(PersistScope, PathBuf)> {
    vec![
        (PersistScope::User, bundled_root()),
        (PersistScope::User, persist_root(PersistScope::User)),
        (PersistScope::Project, persist_root(PersistScope::Project)),
    ]
}

pub fn valid_disk_id(id: &str) -> bool {
    let bytes = id.as_bytes();
    (2..=32).contains(&bytes.len())
        && bytes[0].is_ascii_lowercase()
        && bytes
            .iter()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-')
}

/// `host` 在不在声明单里。`*.example.com` 只配子域（`a.example.com`），不配
/// `example.com` 本身——要两个都放就两行都写。
pub fn http_host_allowed(allow: &[String], host: &str) -> bool {
    let host = host.trim().trim_end_matches('.').to_ascii_lowercase();
    if host.is_empty() {
        return false;
    }
    allow.iter().any(|entry| match entry.strip_prefix("*.") {
        Some(suffix) => host.len() > suffix.len() + 1 && host.ends_with(&format!(".{suffix}")),
        None => *entry == host,
    })
}

/// 一行声明合不合法：只能是主机名（可带一个 `*.` 前缀），不许 scheme、端口、路径，
/// 也不许光一个 `*`——那等于放开全网，批准框上也看不出来。
fn normalize_http_entry(raw: &str) -> Result<String, String> {
    let entry = raw.trim().trim_end_matches('.').to_ascii_lowercase();
    let bare = entry.strip_prefix("*.").unwrap_or(&entry);
    let ok = !bare.is_empty()
        && bare.contains('.')
        && bare
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
        && !bare.starts_with('.')
        && !bare.contains("..");
    if ok || entry == "localhost" {
        Ok(entry)
    } else {
        Err(format!(
            "plugin.toml [permissions] http 只能写主机名（如 api.example.com 或 *.example.com），不能写 {raw:?}"
        ))
    }
}

/// 源码里 `host.on("…")` 挂的钩子名（只认字面量）。给批准框和回执看的说明，不是
/// 安全边界——真正的门是「加载这个插件」本身要用户点头。
pub fn declared_hooks(source: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut rest = source;
    while let Some(at) = rest.find("host.on(") {
        rest = &rest[at + "host.on(".len()..];
        let trimmed = rest.trim_start();
        let Some(body) = trimmed.strip_prefix('"') else {
            continue;
        };
        let Some(end) = body.find('"') else {
            break;
        };
        let name = &body[..end];
        if !name.is_empty() && !out.iter().any(|n| n == name) {
            out.push(name.to_string());
        }
    }
    out
}

/// 批准加载一个磁盘插件，批的是这些：源码里挂的钩子（[`declared_hooks`]）和
/// `[permissions] http`（之后对这些 host 免逐次确认）。批准框照它列，「始终允许」按它的
/// [`Self::fingerprint`] 记：只改代码不动这两样，迭代不用每次点；多挂一个钩子、多声明
/// 一个 host 就是扩大权限，要再问一次。
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct DiskGrants {
    pub hooks: Vec<String>,
    pub http: Vec<String>,
}

impl DiskGrants {
    /// 现在磁盘上的样子（源文件读不到就当没有钩子）。
    pub fn of(spec: &DiskSpec) -> Self {
        let hooks = spec
            .source_path
            .as_ref()
            .and_then(|p| std::fs::read_to_string(p).ok())
            .map(|src| declared_hooks(&src))
            .unwrap_or_default();
        Self {
            hooks,
            http: spec.http_allow.clone(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.hooks.is_empty() && self.http.is_empty()
    }

    /// 8 位十六进制；两样都空的没有指纹。和书写顺序无关。
    pub fn fingerprint(&self) -> Option<String> {
        use sha2::{Digest, Sha256};
        if self.is_empty() {
            return None;
        }
        let sorted = |items: &[String]| {
            let mut v = items.to_vec();
            v.sort();
            v.dedup();
            v.join("\n")
        };
        let text = format!(
            "hooks\0{}\0http\0{}",
            sorted(&self.hooks),
            sorted(&self.http)
        );
        let digest = Sha256::digest(text.as_bytes());
        Some(digest.iter().take(4).map(|b| format!("{b:02x}")).collect())
    }

    /// 批准框里的附加行（每样一行，前面带换行）；两样都空的是空串。
    pub fn describe(&self) -> String {
        let mut out = String::new();
        if !self.hooks.is_empty() {
            out.push_str(&format!("\n钩子：{}", self.hooks.join("、")));
        }
        if !self.http.is_empty() {
            out.push_str(&format!("\nHTTP 免逐次确认：{}", self.http.join("、")));
        }
        out
    }
}

/// 读插件目录里的源文件：规范化后必须还在这个插件目录里（不许经软链读到别处），
/// 不超过 1MiB。
pub fn read_source_file(path: &Path, max_bytes: usize, dir: &Path) -> Result<String, String> {
    let canon = path
        .canonicalize()
        .map_err(|e| format!("{}: {e}", path.display()))?;
    if !canon.is_file() {
        return Err(format!("{} 不是文件", canon.display()));
    }
    let dir_canon = dir
        .canonicalize()
        .map_err(|e| format!("{}: {e}", dir.display()))?;
    if !canon.starts_with(&dir_canon) {
        return Err(format!(
            "源文件要在插件目录 {} 里，实际指向 {}",
            dir_canon.display(),
            canon.display()
        ));
    }
    let meta = std::fs::metadata(&canon).map_err(|e| format!("read {}: {e}", canon.display()))?;
    if meta.len() as usize > max_bytes {
        return Err(FILE_TOO_LARGE.into());
    }
    let text =
        std::fs::read_to_string(&canon).map_err(|e| format!("read {}: {e}", canon.display()))?;
    if text.len() > max_bytes {
        return Err(FILE_TOO_LARGE.into());
    }
    Ok(text)
}

pub fn scan(roots: &[(PersistScope, PathBuf)]) -> Vec<DiskSpec> {
    let (specs, broken) = scan_report(roots);
    for b in broken {
        eprintln!("[cordis] skip disk plugin {}: {}", b.id, b.error);
    }
    specs
}

/// 读不起来的磁盘插件目录（设置页要把原因列出来，不能只打到 stderr）。
#[derive(Clone, Debug)]
pub struct BrokenDisk {
    pub id: String,
    pub path: PathBuf,
    pub scope: PersistScope,
    pub error: String,
}

/// [`scan`] 的完整版：能加载的 + 加载失败的。同 id 后面的根（项目）覆盖前面的
/// （用户）；读不起来的不覆盖已经读起来的那份（和以前只打日志时一样）。
pub fn scan_report(roots: &[(PersistScope, PathBuf)]) -> (Vec<DiskSpec>, Vec<BrokenDisk>) {
    let mut by_id: IndexMap<String, DiskSpec> = IndexMap::new();
    let mut broken = Vec::new();
    for (scope, root) in roots {
        let active_bundled_ids = same_dir(root, &bundled_plugins_root()).then(bundled_ids);
        let Ok(entries) = std::fs::read_dir(root) else {
            continue;
        };
        for ent in entries.flatten() {
            let path = ent.path();
            if !path.is_dir() {
                continue;
            }
            let Some(id) = path.file_name().and_then(|s| s.to_str()) else {
                continue;
            };
            if !valid_disk_id(id) {
                continue;
            }
            // 回退时保留开发目录缓存，但不把不在当前内嵌 / 开发清单里的旧插件继续加载。
            if active_bundled_ids
                .as_ref()
                .is_some_and(|ids| !ids.contains(id))
            {
                continue;
            }
            // 既没有 plugin.toml 也没有 source.rhai 的目录不是插件（可能是别的东西）。
            if !path.join("plugin.toml").is_file() && !path.join("source.rhai").is_file() {
                continue;
            }
            match load_dir(&path, id, *scope) {
                Ok(spec) => {
                    by_id.insert(id.to_string(), spec);
                }
                Err(error) => broken.push(BrokenDisk {
                    id: id.to_string(),
                    path: path.clone(),
                    scope: *scope,
                    error,
                }),
            }
        }
    }
    (by_id.into_values().collect(), broken)
}

/// 按 id 找插件目录：给了 `scope` 只看那一层，否则项目级优先（和扫描时的覆盖顺序
/// 一致）。返回找到的那份，以及被它盖住的另一份（如果有）。
pub fn find_disk(
    id: &str,
    scope: Option<PersistScope>,
    roots: &[(PersistScope, PathBuf)],
) -> Result<(DiskSpec, Option<PathBuf>), String> {
    let id = id.trim();
    if !valid_disk_id(id) {
        return Err(format!(
            "插件 id {id:?} 不合法：2–32 位，小写字母开头，只含小写字母、数字和 -（它就是 .dock/plugins/ 下的目录名）"
        ));
    }
    let mut ordered: Vec<&(PersistScope, PathBuf)> = roots
        .iter()
        .filter(|(s, _)| scope.is_none_or(|want| want == *s))
        .collect();
    // 项目级优先；同一级里后面的根优先（用户级盖住自带）。排序是稳定的，先倒过来。
    ordered.reverse();
    ordered.sort_by_key(|(s, _)| match s {
        PersistScope::Project => 0,
        PersistScope::User => 1,
    });
    let mut found: Vec<(PersistScope, PathBuf)> = Vec::new();
    for (s, root) in ordered {
        if same_dir(root, &bundled_plugins_root()) && !is_bundled_id(id) {
            continue;
        }
        let dir = root.join(id);
        if dir.is_dir() && !found.iter().any(|(_, d)| same_dir(d, &dir)) {
            found.push((*s, dir));
        }
    }
    let Some((s, dir)) = found.first().cloned() else {
        let places: Vec<String> = roots
            .iter()
            .filter(|(s, _)| scope.is_none_or(|want| want == *s))
            .map(|(s, root)| format!("{} {}", s.as_str(), root.join(id).display()))
            .collect();
        return Err(format!(
            "没找到插件目录 {id}。先把 source.rhai（和可选的 plugin.toml）写进其中一处：{}",
            places.join("；")
        ));
    };
    let spec = load_dir(&dir, id, s).map_err(|e| format!("{}: {e}", dir.display()))?;
    Ok((spec, found.get(1).map(|(_, d)| d.clone())))
}

/// 改磁盘插件 `plugin.toml` 的 `enabled`（就地改，其余键不动）。没有 `plugin.toml`
/// 的插件（只有 `source.rhai`）就建一个只写这一行的。
pub fn write_disk_enabled(dir: &Path, enabled: bool) -> Result<(), String> {
    let path = dir.join("plugin.toml");
    let raw = match std::fs::read_to_string(&path) {
        Ok(raw) => raw,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(format!("read plugin.toml: {e}")),
    };
    let mut doc = raw
        .parse::<toml_edit::DocumentMut>()
        .map_err(|e| format!("plugin.toml: {e}"))?;
    doc["enabled"] = toml_edit::value(enabled);
    std::fs::write(&path, doc.to_string()).map_err(|e| format!("write plugin.toml: {e}"))
}

/// 读一个插件目录。`plugin.toml` 可以没有（只有 `source.rhai` 就是一个 Rhai 插件，
/// 名字取目录名）；有的话每个键都可选。
pub(crate) fn load_dir(dir: &Path, id: &str, scope: PersistScope) -> Result<DiskSpec, String> {
    let manifest_path = dir.join("plugin.toml");
    let mut warnings = Vec::new();
    let man: PluginManifest = match std::fs::read_to_string(&manifest_path) {
        Ok(raw) => {
            let table: toml::Table =
                toml::from_str(&raw).map_err(|e| format!("plugin.toml: {e}"))?;
            let unknown: Vec<&str> = table
                .keys()
                .map(String::as_str)
                .filter(|k| !MANIFEST_KEYS.contains(k))
                .collect();
            if !unknown.is_empty() {
                warnings.push(format!(
                    "plugin.toml 里有认不得的键：{}（认得的：{}）",
                    unknown.join("、"),
                    MANIFEST_KEYS.join("、")
                ));
            }
            toml::from_str(&raw).map_err(|e| format!("plugin.toml: {e}"))?
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => PluginManifest::default(),
        Err(e) => return Err(format!("read plugin.toml: {e}")),
    };
    let factory = man
        .factory
        .as_deref()
        .map(str::trim)
        .filter(|f| !f.is_empty())
        .unwrap_or(RHAI_FACTORY)
        .to_string();
    let source_path = if factory == RHAI_FACTORY {
        let p = dir.join("source.rhai");
        if !p.is_file() {
            return Err("Rhai 插件要有 source.rhai".into());
        }
        Some(p)
    } else {
        None
    };
    let name = man
        .name
        .as_deref()
        .map(str::trim)
        .filter(|n| !n.is_empty())
        .unwrap_or(id)
        .to_string();
    let purpose = man.purpose.as_deref().unwrap_or("").trim().to_string();
    let contrib = if factory == "slash" {
        let v = json!({
            "command": man.command,
            "kind": man.kind,
            "text": man.text,
            "title": man.title,
            "send": man.send,
            "description": man.description,
        });
        Some(slash_entry_from_define(&v, &purpose)?)
    } else if man.command.is_some() || man.kind.is_some() || man.text.is_some() {
        return Err("command/kind/text are only for factory \"slash\"".into());
    } else {
        None
    };
    let http_allow = man
        .permissions
        .http
        .iter()
        .map(|raw| normalize_http_entry(raw))
        .collect::<Result<Vec<_>, _>>()?;
    Ok(DiskSpec {
        id: id.to_string(),
        path: dir.to_path_buf(),
        scope,
        name,
        purpose,
        factory,
        enabled: man.enabled.unwrap_or(true),
        source_path,
        contrib,
        http_allow,
        warnings,
    })
}

/// 把插件目录读成一份源码快照（Rhai 插件），给 define 用。
fn snapshot(spec: &DiskSpec) -> Result<Option<SourceInput>, String> {
    let Some(path) = spec.source_path.as_ref() else {
        return Ok(None);
    };
    Ok(Some(SourceInput::Snapshot {
        text: read_source_file(path, MAX_FILE_SOURCE, &spec.path)?,
        dir: spec.path.clone(),
        http_allow: spec.http_allow.clone(),
    }))
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ReloadStatus {
    Running,
    /// 起来了，但 `inject` 的名字还没挂上。
    Waiting,
    Failed,
}

impl ReloadStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Running => "running",
            Self::Waiting => "waiting",
            Self::Failed => "failed",
        }
    }
}

/// `cordis_plugin reload` 的结果。
#[derive(Clone, Debug)]
pub struct ReloadReceipt {
    pub id: String,
    pub dir: PathBuf,
    pub scope: PersistScope,
    pub status: ReloadStatus,
    /// 跑不起来的原因（编译错带行列号）。
    pub error: Option<String>,
    /// 新版没起来、自动回到并仍在跑的上一版（Package id）。
    pub kept_previous: Option<String>,
    /// 这一版（或回滚后的那一版）实际登记的东西。
    pub surface: Surface,
    pub waiting_for: Vec<String>,
    pub warnings: Vec<String>,
    /// `plugin.toml` 原来写着 `enabled = false`，这次改成了 true。
    pub enabled_now: bool,
    pub http_allow: Vec<String>,
}

#[derive(Clone, Debug)]
pub struct DisableReceipt {
    pub id: String,
    pub dir: PathBuf,
    pub was_running: bool,
}

/// 项目插件的信任按「插件目录（规范化后）+ 内容指纹」记：`plugin.toml` 和 `source.rhai`
/// 一起算，改了哪个都要重新点头——和项目 hooks 文件一样。插件自己的存储在
/// `$DOCK_HOME/plugin-state/`，不在目录里，跑起来不会把自己的指纹改掉。
fn trust_key(spec: &DiskSpec) -> (PathBuf, String) {
    let read = |p: &Path| std::fs::read_to_string(p).unwrap_or_default();
    let manifest = read(&spec.path.join("plugin.toml"));
    let source = spec.source_path.as_deref().map(read).unwrap_or_default();
    let dir = spec
        .path
        .canonicalize()
        .unwrap_or_else(|_| spec.path.clone());
    let digest = crate::host::hooks_bridge::trust::digest(&format!(
        "plugin.toml\0{manifest}\0source.rhai\0{source}"
    ));
    (dir, digest)
}

impl DynamicRunner {
    /// 用户级的不问（用户自己的目录）；项目级的看现在这份内容点过头没有。
    pub fn disk_plugin_trusted(&self, spec: &DiskSpec) -> bool {
        if spec.scope == PersistScope::User {
            return true;
        }
        let (dir, digest) = trust_key(spec);
        crate::host::hooks_bridge::trust::is_trusted_at(&self.trust_store(), &dir, &digest)
    }

    /// 记下用户批准加载了这个项目插件现在这份内容。
    fn remember_disk_trust(&self, spec: &DiskSpec) {
        if spec.scope == PersistScope::User {
            return;
        }
        self.remember_trust_key(spec, &trust_key(spec));
    }

    fn remember_trust_key(&self, spec: &DiskSpec, (dir, digest): &(PathBuf, String)) {
        let store = self.trust_store();
        if let Err(e) = crate::host::hooks_bridge::trust::remember_at(&store, dir, digest) {
            eprintln!("[cordis] 记不下插件 {} 的信任：{e}", spec.id);
        }
    }

    /// 先把自带策略那几个 id 装上：系统提示、规约、记忆、循环守卫……都是它们给的
    /// （docs/HARNESS-POLICY.md），要在第一轮之前就位——[`Self::boot_disk`] 在后台跑。
    /// 装的是每个 id 的**赢家**：自带那份，或盖住它的同名用户级插件 / 已确认过的项目级
    /// 插件（先装了自带的，盖住它的那份就装不上了：同名已装的会跳过）。没确认过的项目级
    /// 同名插件留给 [`Self::boot_disk`] 去问；问之前这个 id 没有策略在跑。
    ///
    /// 自带插件 `inject: []`、只挂钩子，装起来是毫秒级。
    pub async fn boot_bundled(&self) {
        let roots = plugin_roots();
        for id in bundled_ids() {
            if let Some(spec) = self.bundled_winner(&id, &roots) {
                self.boot_one(&spec).await;
            }
        }
    }

    /// 自带 id `id` 现在该跑哪一份：按 项目级 > 用户级 > 自带 找第一份**已信任**的。
    /// 没确认过的项目级同名插件跳过、退回下一份——克隆来的仓库里放个同名目录，不能把
    /// 系统提示、循环守卫这些策略整个拿掉（问的时候在 [`Self::boot_disk_on`] 里问，点头了
    /// 再换上它）。
    fn bundled_winner(&self, id: &str, roots: &[(PersistScope, PathBuf)]) -> Option<DiskSpec> {
        roots
            .iter()
            .rev()
            .filter_map(|(scope, root)| {
                scan(&[(*scope, root.clone())])
                    .into_iter()
                    .find(|spec| spec.id == id)
            })
            .find(|spec| self.disk_plugin_trusted(spec))
    }

    /// 注册表里装的那份是不是 `dir`。
    fn loaded_from(&self, id: &str, dir: &Path) -> bool {
        let inner = self.inner.lock().unwrap();
        inner
            .registry
            .get(id)
            .is_some_and(|r| disk_path_of(r).is_some_and(|p| same_dir(p, dir)))
    }

    /// 停掉并摘下 `id` 现在装的那份（不碰它的文件和 `plugin.toml`）。
    async fn unload(&self, id: &str) -> Result<(), String> {
        let loaded = self.inner.lock().unwrap().registry.get(id).is_some();
        if loaded {
            self.stop_any(id).await?;
            self.inner.lock().unwrap().registry.delete(id);
        }
        Ok(())
    }

    /// 启动时装上用户级和进程 cwd 那个项目的插件。没确认过的项目插件在根页上问（TUI 的
    /// 第 1 页）。
    pub async fn boot_disk(&self) {
        let page = self.ctx.clone();
        self.boot_disk_on(&page, &plugin_roots()).await;
    }

    /// 装上这些根下的插件。用户级的直接装；项目级的现在这份内容要点过头（见
    /// [`Self::disk_plugin_trusted`]）——一个克隆来的仓库自带的 `.dock/plugins/<id>/` 能改流程、
    /// 免确认出网、花模型额度、叫醒会话，和同仓库的 `.dock/hooks.json` 一样，第一次跑之前
    /// 要用户点头。信任过的先全部装上，再在 `page` 上一个一个问没信任过的（「始终允许」、
    /// 自动批准都不替它点头）。同一份内容这个进程里只问一次：问着的时候别的页再开同一个
    /// 项目不重复弹，拒绝过的不再问，要用就去设置页启用。
    pub async fn boot_disk_on(&self, page: &Context, roots: &[(PersistScope, PathBuf)]) {
        let mut untrusted = Vec::new();
        for spec in scan(roots) {
            if spec.enabled && !self.disk_plugin_trusted(&spec) {
                untrusted.push(spec);
            } else {
                self.boot_one(&spec).await;
            }
        }
        for spec in untrusted {
            // 同名的已经装着就不问了——除非装着的是 Dock 自带的那份（启动时没确认过的项目
            // 覆盖先退回自带的，见 `bundled_winner`）：照样问，点头了再换上项目这份。
            let replaces_bundled = is_bundled_id(&spec.id)
                && self
                    .inner
                    .lock()
                    .unwrap()
                    .registry
                    .get(&spec.id)
                    .is_some_and(|r| disk_path_of(r).is_some_and(is_bundled_dir));
            if self.inner.lock().unwrap().registry.get(&spec.id).is_some() && !replaces_bundled {
                continue;
            }
            // 批的是问的那一刻的内容：确认框开着时文件又被改了，就不认这次点头（下次打开再问）。
            let asked = trust_key(&spec);
            if self.ask_disk_trust(page, &spec, &asked).await {
                if trust_key(&spec) != asked {
                    eprintln!("[cordis] 项目插件 {} 在确认期间被改过，这次不加载", spec.id);
                    continue;
                }
                self.remember_trust_key(&spec, &asked);
                if replaces_bundled {
                    if let Err(e) = self.unload(&spec.id).await {
                        eprintln!("[cordis] 换上项目的 {} 之前停不下自带那份：{e}", spec.id);
                        continue;
                    }
                }
                self.boot_one(&spec).await;
                if replaces_bundled && !self.loaded_from(&spec.id, &spec.path) {
                    // 项目那份没装上：别让这项策略空着。
                    self.boot_bundled_id(&spec.id).await;
                }
            }
        }
    }

    async fn ask_disk_trust(
        &self,
        page: &Context,
        spec: &DiskSpec,
        key: &(PathBuf, String),
    ) -> bool {
        if !self.trust_asked.lock().unwrap().insert(key.clone()) {
            return false;
        }
        if page
            .get::<crate::host::permissions::Permissions>(PERMISSIONS)
            .is_none()
        {
            eprintln!(
                "[cordis] 项目插件 {}（{}）还没确认过，这里问不了，先不加载",
                spec.id,
                spec.path.display()
            );
            return false;
        }
        let summary = format!(
            "加载项目自带的插件 {}（{}）：以宿主权限运行它的代码，对所有会话生效。这个项目的插件还没确认过，或者文件改过了。{}",
            spec.id,
            spec.path.display(),
            DiskGrants::of(spec).describe()
        );
        let tool = format!("cordis_plugin {}", spec.id);
        let summary = crate::host::hooks_bridge::trust::one_line(&summary);
        let answer = crate::host::project_trust::ask_trust(page, &tool, &summary).await;
        if answer.is_none() {
            // 没人理就翻篇了：下次打开这个项目再问。
            self.trust_asked.lock().unwrap().remove(key);
        }
        answer.unwrap_or(false)
    }

    /// 装上这些根下的插件，**不查项目插件的信任**——调用方自己确认过（测试、已经点过头
    /// 的）。产品路径走 [`Self::boot_disk`] / [`Self::boot_project`]。
    pub async fn boot_disk_from(&self, roots: &[(PersistScope, PathBuf)]) {
        for spec in scan(roots) {
            self.boot_one(&spec).await;
        }
    }

    /// 装上一个磁盘插件（同名已装的跳过），`enabled` 的再跑起来。
    async fn boot_one(&self, spec: &DiskSpec) {
        if self.inner.lock().unwrap().registry.get(&spec.id).is_some() {
            return;
        }
        match self.install_disk(spec) {
            Ok(defined) => {
                if !spec.enabled {
                    return;
                }
                if let Err(e) = self
                    .run(
                        PERSIST_SESSION,
                        &defined.plugin_id,
                        &defined.package_id,
                        RunMode::Run,
                    )
                    .await
                {
                    eprintln!(
                        "[cordis] disk plugin {} defined but did not start: {e}",
                        spec.id
                    );
                }
            }
            Err(e) => eprintln!("[cordis] disk plugin {}: {e}", spec.id),
        }
    }

    #[allow(clippy::too_many_arguments)] // 绘制 / 布局 / 注册参数天然多，抽结构体只是把参数搬个家，留给需要时再拆
    pub fn define_persistent(
        &self,
        plugin_id: &str,
        name: &str,
        purpose: &str,
        factory: &str,
        contrib: Option<SlashEntry>,
        source: Option<SourceInput>,
        origin: PluginOrigin,
    ) -> Result<DefineReceipt, String> {
        self.define_at(
            PERSIST_SESSION,
            DefineTarget::Exact {
                plugin_id: plugin_id.to_string(),
                origin,
            },
            name,
            purpose,
            factory,
            contrib,
            source,
        )
    }

    fn install_disk(&self, spec: &DiskSpec) -> Result<DefineReceipt, String> {
        self.define_persistent(
            &spec.id,
            &spec.name,
            &spec.purpose,
            &spec.factory,
            spec.contrib.clone(),
            snapshot(spec)?,
            PluginOrigin::Disk {
                path: spec.path.clone(),
                scope: spec.scope,
            },
        )
    }

    /// 从插件目录装上 / 热换一个插件（`cordis_plugin reload`、设置页启用）。
    ///
    /// - 第一次：读目录、编译、跑。
    /// - 已经装着（同一个目录）：读成新 Package 换上去；新版跑不起来就回到上一版
    ///   继续跑——改坏一行不该让用户的工具一起消失。
    /// - `plugin.toml` 写着 `enabled = false` 的，顺手改成 true（reload 就是启用）。
    ///
    /// 只有「同名插件已经从别的目录装上了」这种没法开始的情况才回 `Err`；编译错、
    /// apply 抛错都在回执里（`status: failed`）。
    pub async fn reload_disk(&self, spec: &DiskSpec) -> Result<ReloadReceipt, String> {
        let (exists, prev_running, prev_pkg) = {
            let inner = self.inner.lock().unwrap();
            match inner.registry.get(&spec.id) {
                None => (false, false, None),
                Some(r) if disk_path_of(r).is_some_and(|p| same_dir(p, &spec.path)) => {
                    (true, r.run.is_some(), r.current_package_id.clone())
                }
                Some(r) => {
                    let other = disk_path_of(r)
                        .map(|p| p.display().to_string())
                        .unwrap_or_else(|| "程序侧定义的同名插件".into());
                    return Err(format!(
                        "已经装着同名插件 {}（{other}）。先 cordis_plugin disable 它（scope 指到那一层），或者给这个目录换个名字",
                        spec.id
                    ));
                }
            }
        };
        let enabled_now = !spec.enabled;
        if enabled_now {
            write_disk_enabled(&spec.path, true)?;
        }
        // reload 是用户批准过的加载（`cordis_plugin` 过了权限门、设置页点了启用）：记下
        // 这份内容，下次打开项目不用再问。放在改 `enabled` 之后，指纹按改完的文件算。
        self.remember_disk_trust(spec);
        let mut receipt = ReloadReceipt {
            id: spec.id.clone(),
            dir: spec.path.clone(),
            scope: spec.scope,
            status: ReloadStatus::Failed,
            error: None,
            kept_previous: None,
            surface: Surface::default(),
            waiting_for: Vec::new(),
            warnings: spec.warnings.clone(),
            enabled_now,
            http_allow: spec.http_allow.clone(),
        };
        let defined = snapshot(spec).and_then(|source| {
            if exists {
                self.define(
                    PERSIST_SESSION,
                    super::PluginSel::Existing {
                        plugin_id: spec.id.clone(),
                    },
                    &spec.name,
                    &spec.purpose,
                    &spec.factory,
                    spec.contrib.clone(),
                    source,
                )
            } else {
                self.install_disk(spec)
            }
        });
        let outcome = match defined {
            // 编译不过：什么都没动，上一版（如果在跑）照跑。
            Err(e) => Err(e),
            Ok(defined) => {
                let mode = if prev_pkg.is_some() {
                    RunMode::Update
                } else {
                    RunMode::Run
                };
                match self
                    .run(PERSIST_SESSION, &spec.id, &defined.package_id, mode)
                    .await
                {
                    Ok(_) => Ok(()),
                    Err(e) => {
                        // `update` 起新版之前已经把旧版的 fiber 拆了；current 指针
                        // 只在成功时才动，所以它还指着上一版，照原样再起一次。
                        if prev_running {
                            if let Some(prev) = prev_pkg.as_deref() {
                                if self
                                    .run(PERSIST_SESSION, &spec.id, prev, RunMode::Run)
                                    .await
                                    .is_ok()
                                {
                                    receipt.kept_previous = Some(prev.to_string());
                                }
                            }
                        }
                        Err(e)
                    }
                }
            }
        };
        if outcome.is_err() && prev_running && receipt.kept_previous.is_none() {
            // 编译期就失败的：上一版根本没被动过。
            let still = self
                .inspect_plugin(PERSIST_SESSION, &spec.id)
                .ok()
                .and_then(|r| r.active_run.map(|run| run.package_id));
            receipt.kept_previous = still;
        }
        {
            let mut inner = self.inner.lock().unwrap();
            if let Some(rec) = inner.registry.get_mut(&spec.id) {
                rec.reload_error = outcome.as_ref().err().cloned();
            }
        }
        if let Ok(row) = self.inspect_plugin(PERSIST_SESSION, &spec.id) {
            if let Some(run) = row.active_run {
                receipt.surface = run.surface;
                receipt.waiting_for = run.waiting_for;
            }
        }
        receipt.status = match &outcome {
            Err(e) => {
                receipt.error = Some(e.clone());
                ReloadStatus::Failed
            }
            Ok(()) if receipt.waiting_for.is_empty() => ReloadStatus::Running,
            Ok(()) => ReloadStatus::Waiting,
        };
        Ok(receipt)
    }

    /// 停用一个磁盘插件：`plugin.toml` 写 `enabled = false`（下次启动不装），装着
    /// 的话立刻停掉。文件都留着。
    pub async fn disable_disk(&self, spec: &DiskSpec) -> Result<DisableReceipt, String> {
        write_disk_enabled(&spec.path, false)?;
        let ours = {
            let inner = self.inner.lock().unwrap();
            inner
                .registry
                .get(&spec.id)
                .is_some_and(|r| disk_path_of(r).is_some_and(|p| same_dir(p, &spec.path)))
        };
        let was_running = if ours {
            self.stop_any(&spec.id).await?.was_running
        } else {
            false
        };
        if ours {
            let mut inner = self.inner.lock().unwrap();
            if let Some(rec) = inner.registry.get_mut(&spec.id) {
                if let Some(latest) = rec.latest.as_mut() {
                    latest.status = AttemptStatus::Stopped;
                }
            }
        }
        Ok(DisableReceipt {
            id: spec.id.clone(),
            dir: spec.path.clone(),
            was_running,
        })
    }

    pub fn overlay_listing(&self, session_id: &str) -> String {
        self.overlay_listing_from(session_id, &plugin_roots())
    }

    pub fn overlay_listing_from(
        &self,
        _session_id: &str,
        roots: &[(PersistScope, PathBuf)],
    ) -> String {
        let views = self.disk_plugins_in(roots);
        let mut lines = vec![
            "插件就是一个目录：.dock/plugins/<id>/（项目级，覆盖同名的用户级）或 ~/.dock/plugins/<id>/。".into(),
            "启动时自动装上；改了文件让 agent 用 cordis_plugin reload 重载，停用写 enabled = false。".into(),
            String::new(),
        ];
        if views.is_empty() {
            lines.push("（还没有插件）".into());
            for (scope, root) in roots {
                lines.push(format!("  {} {}", scope.as_str(), root.display()));
            }
        } else {
            for v in &views {
                let state = if v.running {
                    "运行中"
                } else if v.error.is_some() {
                    "出错"
                } else if !v.enabled {
                    "已停用"
                } else if v.shadowed_by.is_some() {
                    "被同名插件盖住"
                } else if v.untrusted {
                    "等用户确认"
                } else {
                    "未装载"
                };
                let purpose = if v.purpose.is_empty() {
                    String::new()
                } else {
                    format!(" — {}", v.purpose)
                };
                lines.push(format!(
                    "  {} [{}] {}{purpose} ({state})",
                    v.id,
                    v.scope.as_str(),
                    v.name
                ));
                lines.push(format!("    {}", v.path.display()));
                if let Some(err) = &v.error {
                    lines.push(format!("    错误：{}", first_line(err)));
                }
            }
        }
        lines.join("\n")
    }
}

fn first_line(text: &str) -> &str {
    text.lines().next().unwrap_or(text)
}

/// 设置页「永久插件」的一行：磁盘上的一个插件目录。按**目录**认，不按 id——
/// 不同项目里可以有同名插件，注册表里同一时间只能装其中一个。
#[derive(Clone, Debug)]
pub struct DiskPluginView {
    pub id: String,
    pub name: String,
    pub purpose: String,
    pub scope: PersistScope,
    /// 插件根（`~/.dock/plugins` 或 `<项目>/.dock/plugins`）。
    pub root: PathBuf,
    pub path: PathBuf,
    /// `plugin.toml` 的 `enabled`。
    pub enabled: bool,
    /// 注册表里装的就是这个目录（项目还没开过会话时是 false）。
    pub loaded: bool,
    pub running: bool,
    /// 同名插件已经从别的目录装上了：这一份装不进来。
    pub shadowed_by: Option<PathBuf>,
    /// 读不起来、启动失败、或最近一次 reload 失败的原因。
    pub error: Option<String>,
    /// 在跑，但回调出过错（钩子拼错函数名这类）。
    pub fault: Option<super::registry::Fault>,
    /// 项目自带的插件，现在这份内容用户还没点过头，所以没装（见
    /// [`DynamicRunner::disk_plugin_trusted`]）。
    /// 用户自己触发的加载（设置页「立即加载」、`cordis_plugin reload`）就是点头。
    pub untrusted: bool,
}

/// 两个路径是不是同一个目录：先比字面，不同再比规范化后的真实路径（符号链接、
/// macOS 的 `/var` ↔ `/private/var`）。界面传来的是规范化后的路径，注册表里记的
/// 是装载时的写法，只比字面会把同一个插件当成「别处的同名插件」。
pub(crate) fn same_dir(a: &Path, b: &Path) -> bool {
    a == b
        || matches!(
            (a.canonicalize(), b.canonicalize()),
            (Ok(x), Ok(y)) if x == y
        )
}

pub(crate) fn disk_path_of(rec: &super::registry::PluginRec) -> Option<&Path> {
    match &rec.origin {
        PluginOrigin::Disk { path, .. } => Some(path.as_path()),
        PluginOrigin::Session => None,
    }
}

fn failure(rec: &super::registry::PluginRec) -> Option<String> {
    rec.reload_error.clone().or_else(|| {
        rec.latest
            .as_ref()
            .filter(|a| a.status == AttemptStatus::Failed)
            .map(|a| a.host_error.clone().unwrap_or_else(|| "启动失败".into()))
    })
}

impl DynamicRunner {
    /// `roots` 里每个根下的插件目录（含读不起来的），各自装没装、跑没跑。
    /// 不合并同名：每个根单独扫，界面按根分组。
    pub fn disk_plugins_in(&self, roots: &[(PersistScope, PathBuf)]) -> Vec<DiskPluginView> {
        let inner = self.inner.lock().unwrap();
        let mut out = Vec::new();
        let mut seen = std::collections::HashSet::new();
        for (scope, root) in roots {
            if !seen.insert(root.clone()) {
                continue;
            }
            let (specs, broken) = scan_report(&[(*scope, root.clone())]);
            for spec in specs {
                let rec = inner.registry.get(&spec.id);
                let here = rec
                    .and_then(disk_path_of)
                    .is_some_and(|p| same_dir(p, &spec.path));
                let shadowed_by = rec.filter(|_| !here).map(|r| {
                    disk_path_of(r)
                        .map(Path::to_path_buf)
                        .unwrap_or_else(|| PathBuf::from("（程序侧定义的插件）"))
                });
                let untrusted = spec.enabled && rec.is_none() && !self.disk_plugin_trusted(&spec);
                out.push(DiskPluginView {
                    id: spec.id,
                    name: spec.name,
                    purpose: spec.purpose,
                    scope: spec.scope,
                    root: root.clone(),
                    path: spec.path,
                    enabled: spec.enabled,
                    loaded: here,
                    running: here && rec.is_some_and(|r| r.run.is_some()),
                    shadowed_by,
                    error: if here { rec.and_then(failure) } else { None },
                    fault: rec
                        .filter(|_| here)
                        .and_then(|r| r.run.as_ref())
                        .and_then(|run| run.fault.lock().unwrap().clone()),
                    untrusted,
                });
            }
            out.extend(broken.into_iter().map(|b| DiskPluginView {
                name: b.id.clone(),
                id: b.id,
                purpose: String::new(),
                scope: b.scope,
                root: root.clone(),
                path: b.path,
                enabled: false,
                loaded: false,
                running: false,
                shadowed_by: None,
                error: Some(b.error),
                fault: None,
                untrusted: false,
            }));
        }
        out
    }

    /// 按目录找一个磁盘插件（`dir` 必须在某个插件根下）。
    fn disk_spec_at(dir: &Path) -> Result<DiskSpec, String> {
        let id = dir
            .file_name()
            .and_then(|s| s.to_str())
            .ok_or("不是插件目录")?;
        let root = dir.parent().ok_or("不是插件目录")?;
        let scope = if same_dir(root, &persist_root(PersistScope::User))
            || same_dir(root, &dock_home().join("bundled").join("plugins"))
        {
            PersistScope::User
        } else {
            PersistScope::Project
        };
        load_dir(dir, id, scope)
    }

    /// 设置页启用 / 停用一个磁盘插件：启用 = reload（读最新的文件跑起来），
    /// 停用 = 写 `enabled = false` 并停掉。
    pub async fn set_disk_enabled_at(&self, dir: &Path, enabled: bool) -> Result<(), String> {
        let spec = Self::disk_spec_at(dir)?;
        if !enabled {
            return self.disable_disk(&spec).await.map(|_| ());
        }
        let receipt = self.reload_disk(&spec).await?;
        match (receipt.error, receipt.kept_previous) {
            (Some(e), Some(prev)) => Err(format!("{e}\n（新版没跑起来，仍在运行上一版 {prev}）")),
            (Some(e), None) => Err(e),
            (None, _) => Ok(()),
        }
    }

    /// 删一个磁盘插件：装着就先停、从注册表摘掉，再删目录。
    pub async fn delete_disk_at(&self, dir: &Path) -> Result<(), String> {
        let id = dir
            .file_name()
            .and_then(|s| s.to_str())
            .filter(|id| valid_disk_id(id))
            .ok_or("不是插件目录")?
            .to_string();
        if is_bundled_dir(dir) {
            return Err(format!(
                "{id} 是 Dock 自带的插件，不能删（删了下次启动也会放回来）。不想要它就停用；想改就复制一份到用户级去改"
            ));
        }
        if !dir.join("plugin.toml").is_file() && !dir.is_dir() {
            return Err(format!("{} 不存在", dir.display()));
        }
        let ours = {
            let inner = self.inner.lock().unwrap();
            inner
                .registry
                .get(&id)
                .is_some_and(|r| disk_path_of(r).is_some_and(|p| same_dir(p, dir)))
        };
        if ours {
            self.stop_any(&id).await?;
            self.inner.lock().unwrap().registry.delete(&id);
        }
        std::fs::remove_dir_all(dir).map_err(|e| format!("删除 {} 失败：{e}", dir.display()))?;
        // 删的是盖住自带策略的那份：把自带的装回来，这项策略不能一直缺到下次重启。
        if ours && is_bundled_id(&id) {
            self.boot_bundled_id(&id).await;
        }
        Ok(())
    }

    /// 把自带插件 `dir` 复制一份到用户级（`~/.dock/plugins/<id>/`）并换上它：自带那份的源码
    /// 随 Dock 更新、启动时重写，要改就改这份。卸下自带那份时不碰它的 `plugin.toml`（删掉
    /// 用户那份，[`Self::delete_disk_at`] 会把自带的装回来）。用户那份跑不起来就回滚：删掉
    /// 复制出来的目录、装回自带的。回用户那份的目录。
    pub async fn customize_bundled(&self, dir: &Path) -> Result<PathBuf, String> {
        if !is_bundled_dir(dir) {
            return Err("只有 Dock 自带的插件能这样复制".into());
        }
        let spec = Self::disk_spec_at(dir)?;
        let target = persist_root(PersistScope::User).join(&spec.id);
        if target.exists() {
            return Err(format!(
                "用户级已经有 {}（{}），直接改那份",
                spec.id,
                target.display()
            ));
        }
        copy_dir(dir, &target).map_err(|e| {
            let _ = std::fs::remove_dir_all(&target);
            format!("复制到 {} 失败：{e}", target.display())
        })?;
        let ours = self.loaded_from(&spec.id, dir);
        if ours {
            if let Err(e) = self.unload(&spec.id).await {
                // 自带那份还在跑：只收掉复制出来的目录。
                let _ = std::fs::remove_dir_all(&target);
                return Err(format!("停不下自带的 {}：{e}", spec.id));
            }
        }
        // 从这里起自带那份已经摘下：任何失败都要换回它，不能让这项策略空着。
        let failed = match Self::disk_spec_at(&target) {
            Ok(copied) => match self.reload_disk(&copied).await {
                Ok(receipt) => receipt.error,
                Err(e) => Some(e),
            },
            Err(e) => Some(e),
        };
        if let Some(e) = failed {
            {
                let mut inner = self.inner.lock().unwrap();
                let landed = inner
                    .registry
                    .get(&spec.id)
                    .is_some_and(|r| disk_path_of(r).is_some_and(|p| same_dir(p, &target)));
                if landed {
                    inner.registry.delete(&spec.id);
                }
            }
            let _ = std::fs::remove_dir_all(&target);
            self.boot_bundled_id(&spec.id).await;
            return Err(format!("复制出来的那份没跑起来，已经换回自带的：{e}"));
        }
        Ok(target)
    }

    /// 装上自带 id `id` 现在的赢家（自带那份，或盖住它的已信任插件）。
    async fn boot_bundled_id(&self, id: &str) {
        if let Some(spec) = self.bundled_winner(id, &plugin_roots()) {
            self.boot_one(&spec).await;
        }
    }

    /// 打开某个项目的会话时装上它的永久插件（同名已装的跳过）。没确认过的在打开它的
    /// 那一页 `page` 上问，见 [`Self::boot_disk_on`]。
    pub async fn boot_project(&self, page: &Context, project: &Path) {
        self.boot_disk_on(page, &[(PersistScope::Project, project_root(project))])
            .await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 桌面 GUI：进程 cwd 是 App 数据目录，每个会话钉着自己的项目目录。项目级插件根
    /// 要跟着**这个会话的**项目走，不是进程 cwd。
    #[tokio::test]
    async fn project_root_follows_the_running_session_not_the_process() {
        // 断言里读进程 cwd：拿住进程环境锁，别的用例切 cwd 时不会读到两个不同的目录。
        let _env = dock_base::test_env::scoped();
        let project = tempfile::tempdir().unwrap();
        let ctx = cordis::Context::new();
        let sessions = crate::session::log::Sessions::tab(ctx.clone(), 2);
        sessions.pin_workspace_cwd(project.path());
        let _reg = ctx.provide(crate::names::SESSIONS, sessions).unwrap();
        let root = crate::tools::registry::with_exec_ctx_async(ctx, async {
            persist_root(PersistScope::Project)
        })
        .await;
        assert_eq!(root, project.path().join(".dock").join("plugins"));
        // 不在任何一轮里（启动时）照旧是进程 cwd：TUI 从哪启动就认哪的项目插件。
        assert_eq!(
            persist_root(PersistScope::Project),
            std::env::current_dir()
                .unwrap()
                .join(".dock")
                .join("plugins")
        );
    }

    #[test]
    fn valid_disk_id_shape() {
        assert!(valid_disk_id("ab"));
        assert!(valid_disk_id("memo"));
        assert!(valid_disk_id("session-memo"));
        assert!(valid_disk_id("cyberspace"));
        assert!(!valid_disk_id("a"));
        assert!(!valid_disk_id("Memo"));
        assert!(!valid_disk_id("1abc"));
        assert!(!valid_disk_id(""));
    }

    fn write(dir: &Path, rel: &str, text: &str) {
        let path = dir.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    #[test]
    fn a_source_file_alone_is_a_plugin_named_after_its_directory() {
        let root = tempfile::tempdir().unwrap();
        write(
            root.path(),
            "memo/source.rhai",
            "#{ inject: [], apply: |host| {} }",
        );
        let specs = scan(&[(PersistScope::Project, root.path().to_path_buf())]);
        assert_eq!(specs.len(), 1);
        assert_eq!(specs[0].id, "memo");
        assert_eq!(specs[0].name, "memo");
        assert_eq!(specs[0].purpose, "");
        assert_eq!(specs[0].factory, RHAI_FACTORY);
        assert!(specs[0].enabled);
        assert!(specs[0].warnings.is_empty());
    }

    #[test]
    fn manifest_keys_are_optional_and_unknown_ones_are_reported() {
        let root = tempfile::tempdir().unwrap();
        write(
            root.path(),
            "api/source.rhai",
            "#{ inject: [], apply: |host| {} }",
        );
        write(
            root.path(),
            "api/plugin.toml",
            "name = \"接口\"\n[permission]\nhttp = [\"api.example.com\"]\n",
        );
        let (spec, _) = find_disk(
            "api",
            None,
            &[(PersistScope::Project, root.path().to_path_buf())],
        )
        .unwrap();
        assert_eq!(spec.name, "接口");
        assert!(spec.http_allow.is_empty(), "拼错的段不该生效");
        assert!(
            spec.warnings[0].contains("permission"),
            "{:?}",
            spec.warnings
        );
    }

    #[test]
    fn declared_http_hosts_are_normalized_and_matched() {
        let root = tempfile::tempdir().unwrap();
        write(
            root.path(),
            "api/source.rhai",
            "#{ inject: [], apply: |host| {} }",
        );
        write(
            root.path(),
            "api/plugin.toml",
            "[permissions]\nhttp = [\"API.Example.com\", \"*.qianxin.com\"]\n",
        );
        let (spec, _) = find_disk(
            "api",
            None,
            &[(PersistScope::Project, root.path().to_path_buf())],
        )
        .unwrap();
        assert_eq!(spec.http_allow, vec!["api.example.com", "*.qianxin.com"]);
        assert!(http_host_allowed(&spec.http_allow, "api.example.com"));
        assert!(http_host_allowed(&spec.http_allow, "hunter.qianxin.com"));
        assert!(!http_host_allowed(&spec.http_allow, "qianxin.com"));
        assert!(!http_host_allowed(&spec.http_allow, "evil-api.example.com"));
        assert!(!http_host_allowed(&spec.http_allow, "example.com"));
    }

    #[test]
    fn a_bare_wildcard_or_a_url_is_not_a_host() {
        for bad in ["*", "https://api.example.com", "api.example.com/v1", "a:80"] {
            assert!(normalize_http_entry(bad).is_err(), "{bad}");
        }
        assert_eq!(normalize_http_entry("localhost").unwrap(), "localhost");
    }

    #[test]
    fn declared_hooks_reads_string_literals() {
        let src = r#"#{ apply: |host| {
            host.on("tools/pre-execute", |c| { () });
            host.on( "agent/turn-end", |t| { () });
            host.on("tools/pre-execute", |c| { () });
            host.on(name, |x| { () });
        } }"#;
        assert_eq!(
            declared_hooks(src),
            vec!["tools/pre-execute", "agent/turn-end"]
        );
    }

    #[test]
    fn project_overlays_user() {
        let user = tempfile::tempdir().unwrap();
        let project = tempfile::tempdir().unwrap();
        write(
            user.path(),
            "echo/plugin.toml",
            "name = \"home\"\nfactory = \"echo\"\n",
        );
        write(
            project.path(),
            "echo/plugin.toml",
            "name = \"proj\"\nfactory = \"echo\"\n",
        );
        let roots = [
            (PersistScope::User, user.path().to_path_buf()),
            (PersistScope::Project, project.path().to_path_buf()),
        ];
        let specs = scan(&roots);
        assert_eq!(specs.len(), 1);
        assert_eq!(specs[0].name, "proj");
        assert_eq!(specs[0].scope, PersistScope::Project);
        // 按 id 找也是项目级优先，并报出被盖住的那份；给了 scope 就只看那一层。
        let (found, shadowed) = find_disk("echo", None, &roots).unwrap();
        assert_eq!(found.name, "proj");
        assert_eq!(shadowed.unwrap(), user.path().join("echo"));
        let (found, shadowed) = find_disk("echo", Some(PersistScope::User), &roots).unwrap();
        assert_eq!(found.name, "home");
        assert!(shadowed.is_none());
    }

    #[test]
    fn a_missing_directory_says_where_to_write_it() {
        let root = tempfile::tempdir().unwrap();
        let err = find_disk(
            "nope",
            None,
            &[(PersistScope::Project, root.path().to_path_buf())],
        )
        .unwrap_err();
        assert!(err.contains("source.rhai"), "{err}");
        assert!(
            err.contains(&root.path().join("nope").display().to_string()),
            "{err}"
        );
        let err = find_disk("Bad_Id", None, &[]).unwrap_err();
        assert!(err.contains("不合法"), "{err}");
    }

    #[test]
    fn write_disk_enabled_creates_a_manifest_when_there_is_none() {
        let root = tempfile::tempdir().unwrap();
        write(
            root.path(),
            "memo/source.rhai",
            "#{ inject: [], apply: |host| {} }",
        );
        let dir = root.path().join("memo");
        write_disk_enabled(&dir, false).unwrap();
        let (spec, _) = find_disk(
            "memo",
            None,
            &[(PersistScope::Project, root.path().to_path_buf())],
        )
        .unwrap();
        assert!(!spec.enabled);
    }

    /// 源文件换成指向插件目录外的软链：读快照时要拒，也不能把外面的内容带出来。
    #[test]
    fn read_source_file_refuses_a_symlink_out_of_the_plugin_directory() {
        let root = tempfile::tempdir().unwrap();
        write(
            root.path(),
            "demo/source.rhai",
            "#{ inject: [], apply: |host| {} }",
        );
        let dir = root.path().join("demo");
        let file = dir.join("source.rhai");
        assert!(read_source_file(&file, MAX_FILE_SOURCE, &dir).is_ok());

        let outside = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(outside.path(), "TOP SECRET").unwrap();
        std::fs::remove_file(&file).unwrap();
        std::os::unix::fs::symlink(outside.path(), &file).unwrap();
        let err = read_source_file(&file, MAX_FILE_SOURCE, &dir).unwrap_err();
        assert!(err.contains("插件目录"), "{err}");
        assert!(!err.contains("TOP SECRET"), "{err}");
    }

    /// `DOCK_BUNDLED_DIR` 盖住同名源码、带上目录里多出来的插件；已有的 `plugin.toml`
    /// （停用）不重写。拿掉之后那颗多出来的从物化目录删掉。目录无效时仍是嵌入的那份。
    #[test]
    fn dock_bundled_dir_overlays_sources_and_keeps_a_disabled_manifest() {
        let home = tempfile::tempdir().unwrap();
        let dev = tempfile::tempdir().unwrap();
        let _env = dock_base::test_env::scoped()
            .set("DOCK_HOME", home.path())
            .set("DOCK_BUNDLED_DIR", dev.path());
        write(dev.path(), "memory/plugin.toml", "enabled = true\n");
        write(dev.path(), "memory/source.rhai", "DEV-COPY-1");
        write(dev.path(), "devhook/plugin.toml", "name = \"devhook\"\n");
        write(dev.path(), "devhook/source.rhai", "DEV-HOOK");
        // 非法目录名、符号链接文件都不进物化结果。
        write(dev.path(), "NotAPlugin/source.rhai", "NO");
        let link = dev.path().join("memory/linked.rhai");
        std::os::unix::fs::symlink(dev.path().join("memory/source.rhai"), &link).unwrap();

        let root = bundled_root();
        assert_eq!(
            std::fs::read_to_string(root.join("memory/source.rhai")).unwrap(),
            "DEV-COPY-1"
        );
        assert!(root.join("workspace/source.rhai").is_file());
        assert_eq!(
            std::fs::read_to_string(root.join("devhook/source.rhai")).unwrap(),
            "DEV-HOOK"
        );
        assert!(!root.join("NotAPlugin").exists());
        assert!(!root.join("memory/linked.rhai").exists());
        assert!(is_bundled_id("devhook"));
        assert!(is_bundled_id("memory"));

        std::fs::write(root.join("memory/plugin.toml"), "enabled = false\n").unwrap();
        write(dev.path(), "memory/source.rhai", "DEV-COPY-2");
        write(dev.path(), "memory/plugin.toml", "enabled = true\n");
        let root = bundled_root();
        assert_eq!(
            std::fs::read_to_string(root.join("memory/source.rhai")).unwrap(),
            "DEV-COPY-2"
        );
        assert_eq!(
            std::fs::read_to_string(root.join("memory/plugin.toml")).unwrap(),
            "enabled = false\n"
        );

        std::fs::remove_dir_all(dev.path().join("devhook")).unwrap();
        let root = bundled_root();
        assert!(!root.join("devhook").exists());
        assert!(root.join("workspace/source.rhai").is_file());
    }

    #[test]
    fn an_unavailable_bundled_dir_keeps_previously_materialized_extra_plugins() {
        let home = tempfile::tempdir().unwrap();
        let dev = tempfile::tempdir().unwrap();
        let _env = dock_base::test_env::scoped()
            .set("DOCK_HOME", home.path())
            .set("DOCK_BUNDLED_DIR", dev.path());
        write(dev.path(), "memory/plugin.toml", "enabled = true\n");
        write(dev.path(), "memory/source.rhai", "DEV-COPY");
        write(dev.path(), "devhook/plugin.toml", "name = \"devhook\"\n");
        write(dev.path(), "devhook/source.rhai", "DEV-HOOK");

        let root = bundled_root();
        assert!(root.join("devhook/source.rhai").is_file());
        std::env::set_var("DOCK_BUNDLED_DIR", home.path().join("missing"));

        let root = bundled_root();
        assert!(root.join("devhook/source.rhai").is_file());
        assert!(root.join("memory/source.rhai").is_file());
        let roots = [(PersistScope::User, root.clone())];
        assert!(!scan(&roots).iter().any(|spec| spec.id == "devhook"));
        assert!(find_disk("devhook", None, &roots).is_err());

        std::env::set_var("DOCK_BUNDLED_DIR", dev.path());
        let root = bundled_root();
        let roots = [(PersistScope::User, root)];
        assert!(scan(&roots).iter().any(|spec| spec.id == "devhook"));
    }

    /// 没设开发目录：物化目录里不在清单上的旧目录（升级后改名 / 去掉的自带插件）删掉，
    /// 不然它们会被当成自带插件继续扫到。
    #[test]
    fn the_embedded_bundle_prunes_plugins_it_no_longer_ships() {
        let home = tempfile::tempdir().unwrap();
        let _env = dock_base::test_env::scoped()
            .set("DOCK_HOME", home.path())
            .remove("DOCK_BUNDLED_DIR");
        let root = bundled_root();
        write(&root, "retired/source.rhai", "OLD");
        let root = bundled_root();
        assert!(!root.join("retired").exists());
        assert!(root.join("memory/source.rhai").is_file());
    }

    #[test]
    fn a_missing_bundled_dir_keeps_the_embedded_plugins() {
        let home = tempfile::tempdir().unwrap();
        let _env = dock_base::test_env::scoped()
            .set("DOCK_HOME", home.path())
            .set("DOCK_BUNDLED_DIR", home.path().join("no-such-dir"));
        let root = bundled_root();
        assert!(root.join("memory/source.rhai").is_file());
        assert!(root.join("workspace/source.rhai").is_file());
        assert!(is_bundled_id("loop-guard"));
        assert!(!is_bundled_id("devhook"));
    }
}
