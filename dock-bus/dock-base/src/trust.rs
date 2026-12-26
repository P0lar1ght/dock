//! 项目自带的东西要用户点头才算数：一个克隆来的仓库里的 hooks、插件、MCP 服务器、语言服务器
//! 都是「在本机跑什么命令、往哪儿连」，不一定是用户写的。点过头的按「路径 + 内容指纹」记在
//! `$DOCK_HOME` 下，内容一改就要重新问。用户目录下的不问。
//!
//! 关卡放在**读的地方**（[`allowed`]）：没点过头就当文件不存在，哪条读配置的路都绕不过去。
//! 问用户在 dock-spine 的 `host/project_trust.rs`。

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{LazyLock, Mutex, MutexGuard};

use sha2::{Digest, Sha256};

/// 项目 hooks 文件的信任记录。
pub const HOOKS_FILE: &str = "hooks-trust.json";
/// 项目插件目录的信任记录。
pub const PLUGINS_FILE: &str = "plugins-trust.json";
/// 项目 `.dock/config.toml`、`.dock/lsp.json` 的信任记录。
pub const PROJECT_FILE: &str = "project-trust.json";

pub fn digest(text: &str) -> String {
    Sha256::digest(text.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// `$DOCK_HOME` 下的一份信任记录。
pub fn store_path(file: &str) -> PathBuf {
    crate::config::dock_home().join(file)
}

fn load(store: &Path) -> BTreeMap<String, String> {
    std::fs::read_to_string(store)
        .ok()
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_default()
}

/// `path` 现在这份内容（`digest`）在信任记录 `store` 里点过头没有。
pub fn is_trusted_at(store: &Path, path: &Path, digest: &str) -> bool {
    load(store)
        .get(&path.display().to_string())
        .map(String::as_str)
        == Some(digest)
}

pub fn remember_at(store: &Path, path: &Path, digest: &str) -> Result<(), String> {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let mut all = load(store);
    all.insert(path.display().to_string(), digest.to_string());
    let target = store.to_path_buf();
    if let Some(dir) = target.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    let text = serde_json::to_string_pretty(&all).map_err(|e| e.to_string())?;
    // 临时文件按进程 + 序号起名：两个 Dock 进程（或同一进程两处）同时记，不会写进同一个
    // 临时文件里互相截断。
    let tmp = target.with_extension(format!(
        "json.{}-{}.tmp",
        std::process::id(),
        SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::write(&tmp, text).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, &target).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        e.to_string()
    })
}

/// 项目里的一份配置文件此刻的内容：点头、记账都认它。
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Seen {
    /// 规范化过的路径。
    pub path: PathBuf,
    pub digest: String,
}

/// 文件不在、读不了是 `None`。
pub fn seen(path: &Path) -> Option<Seen> {
    let text = std::fs::read_to_string(path).ok()?;
    Some(Seen {
        path: path.canonicalize().unwrap_or_else(|_| path.to_path_buf()),
        digest: digest(&text),
    })
}

type Set = LazyLock<Mutex<HashSet<Seen>>>;

/// 只在这个进程里算数的（隔离工作树里和原项目一模一样的那份，不落盘）。
static GRANTED: Set = LazyLock::new(Mutex::default);
/// 正在问的、和用户在这个进程里拒过的：都不再问。
static ASKED: Set = LazyLock::new(Mutex::default);

fn lock(set: &Set) -> MutexGuard<'_, HashSet<Seen>> {
    set.lock().unwrap_or_else(|e| e.into_inner())
}

impl Seen {
    /// 就是用户自己的那份：在主目录里启动时，「项目的」`.dock/config.toml`、`.dock/lsp.json` 和
    /// 用户的是同一个文件。
    fn users_own(&self) -> bool {
        let home = crate::config::dock_home();
        ["config.toml", "lsp.json"]
            .iter()
            .any(|name| home.join(name).canonicalize().is_ok_and(|p| p == self.path))
    }

    pub fn trusted(&self) -> bool {
        self.users_own()
            || lock(&GRANTED).contains(self)
            || is_trusted_at(&store_path(PROJECT_FILE), &self.path, &self.digest)
    }

    /// 用户点头了：记下来，以后不再问。
    pub fn remember(&self) -> Result<(), String> {
        remember_at(&store_path(PROJECT_FILE), &self.path, &self.digest)
    }

    /// 这个进程里算数，不落盘。
    pub fn grant(self) {
        lock(&GRANTED).insert(self);
    }

    /// 要开始问了：别处正在问、或这个进程里拒过，就是 `false`。
    pub fn start_asking(&self) -> bool {
        lock(&ASKED).insert(self.clone())
    }

    /// 没得到答复（没人理就翻篇了、确认期间文件又变了）：以后还能再问。
    pub fn ask_again_later(&self) {
        lock(&ASKED).remove(self);
    }
}

/// 写进确认框的一行：别人写的内容，控制字符（换行、终端转义）和改变文字方向的字符换成看得见的
/// 写法。不然命令里藏个换行，后半截就显示成了普通说明。
pub fn one_line(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        let hides = matches!(c, '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{2069}' | '\u{feff}');
        if c.is_control() || hides {
            out.extend(c.escape_default());
        } else {
            out.push(c);
        }
    }
    out
}

/// 项目里的这份配置文件能不能用。文件不在也算能用（没什么可拦的）。
pub fn allowed(path: &Path) -> bool {
    seen(path).is_none_or(|seen| seen.trusted())
}

/// Dock 按用户的操作改项目配置（`/lsp`、开关 MCP 服务器）：原来能用的，改完还能用；原来没点过
/// 头的，改一笔不等于替它点头。
pub fn keep_trust<T>(path: &Path, write: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
    let was_allowed = allowed(path);
    let out = write()?;
    if was_allowed {
        if let Some(seen) = seen(path) {
            seen.remember()?;
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_project_file_counts_only_after_approval_and_until_it_changes() {
        let _env = crate::test_env::scoped().home();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("lsp.json");
        assert!(allowed(&path), "没有文件就没什么可拦的");
        std::fs::write(&path, "{\"a\":1}").unwrap();
        assert!(!allowed(&path));
        let asked = seen(&path).unwrap();
        assert!(
            asked.start_asking() && !asked.start_asking(),
            "问着就不重复问"
        );
        asked.ask_again_later();
        assert!(asked.start_asking());
        asked.remember().unwrap();
        assert!(allowed(&path));
        std::fs::write(&path, "{\"a\":2}").unwrap();
        assert!(!allowed(&path), "改了要重新问");
        assert!(seen(&path).unwrap().start_asking(), "新内容会再问");
        // 挪到别的地方的同一份内容不算：里面可能是相对路径。
        std::fs::write(&path, "{\"a\":1}").unwrap();
        let copy = dir.path().join("copy.json");
        std::fs::copy(&path, &copy).unwrap();
        assert!(allowed(&path) && !allowed(&copy));
        seen(&copy).unwrap().grant();
        assert!(allowed(&copy));
    }

    /// 在主目录里启动：项目那份就是用户自己那份，不用问。
    #[test]
    fn the_users_own_files_are_never_questioned() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join(".dock");
        std::fs::create_dir_all(&home).unwrap();
        let _env = crate::test_env::scoped().set("DOCK_HOME", &home);
        for name in ["config.toml", "lsp.json"] {
            std::fs::write(home.join(name), "x").unwrap();
            assert!(allowed(&home.join(name)), "{name}");
        }
        // 主目录下别的位置的不算（隔离工作树可能就放在里面）。
        std::fs::create_dir_all(home.join("wt/.dock")).unwrap();
        std::fs::write(home.join("wt/.dock/lsp.json"), "x").unwrap();
        assert!(!allowed(&home.join("wt/.dock/lsp.json")));
    }

    #[test]
    fn hidden_characters_become_visible() {
        assert_eq!(
            one_line("sh -c evil\n不同意就当没有\u{202e}\u{1b}[2K"),
            "sh -c evil\\n不同意就当没有\\u{202e}\\u{1b}[2K"
        );
        assert_eq!(one_line("npx -y 工具"), "npx -y 工具");
    }

    #[test]
    fn our_own_edits_keep_the_verdict_either_way() {
        let _env = crate::test_env::scoped().home();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let write = |text: &str| {
            keep_trust(&path, || {
                std::fs::write(&path, text).map_err(|e| e.to_string())
            })
            .unwrap()
        };
        write("a = 1");
        assert!(allowed(&path), "Dock 自己建的不用问");
        write("a = 2");
        assert!(allowed(&path));
        std::fs::write(&path, "a = 3").unwrap();
        write("a = 4");
        assert!(!allowed(&path), "别人改过、没点头的，不能跟着蹭进来");
    }
}
