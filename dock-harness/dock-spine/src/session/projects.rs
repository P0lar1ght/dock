//! 用户在里面用过 Dock 的项目：名册里认识的项目目录、按名字 / 路径解析一个项目、
//! 日常聊天自己的目录（不算项目）。
//!
//! 给聊天页的背景（[`crate::session::chat`]）和跨项目派活（`dock-orchestrator` 的
//! `project_task`）共用：认项目的规矩只写这一份。

use std::path::{Path, PathBuf};

use cordis::Context;

use crate::names::ROSTER;
use crate::session::roster::Roster;

/// 列「认识的项目」时最多列几个。
pub const MAX_LISTED_PROJECTS: usize = 20;

/// 用户在里面用过 Dock 的项目目录（名册里的 cwd，去重、新到旧；日常聊天的目录不算）。
pub fn known_projects(root: &Context) -> Vec<PathBuf> {
    let Some(roster) = root.get::<Roster>(ROSTER) else {
        return Vec::new();
    };
    let mut seen = Vec::<PathBuf>::new();
    for entry in roster.list() {
        if entry.cwd.as_os_str().is_empty() || is_chat_dir(&entry.cwd) || !entry.cwd.is_dir() {
            continue;
        }
        if !seen.contains(&entry.cwd) {
            seen.push(entry.cwd);
        }
    }
    seen
}

/// 日常聊天自己的目录（`$DOCK_HOME/chats/` 的直接子目录），不当项目。两边都按真实路径比：
/// macOS 的 `/var` 是 `/private/var` 的软链接，只规范一边就认不出来。
pub fn is_chat_dir(cwd: &Path) -> bool {
    let root = dock_base::config::dock_home().join("chats");
    let root = root.canonicalize().unwrap_or(root);
    let cwd = cwd.canonicalize().unwrap_or_else(|_| cwd.to_path_buf());
    cwd.parent() == Some(root.as_path())
}

fn home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .filter(|h| !h.is_empty())
        .map(PathBuf::from)
}

/// 一个项目参数 → 项目目录：路径（绝对 / `~/`）直接认，否则按名字在认识的项目里找。
pub fn resolve_project(root: &Context, raw: &str) -> Result<PathBuf, String> {
    let raw = raw.trim();
    let path = if raw == "~" {
        home_dir()
    } else if let Some(rest) = raw.strip_prefix("~/") {
        home_dir().map(|h| h.join(rest))
    } else if Path::new(raw).is_absolute() {
        Some(PathBuf::from(raw))
    } else {
        None
    };
    if let Some(path) = path {
        let dir = path
            .canonicalize()
            .map_err(|e| format!("项目目录 {} 打不开：{e}", path.display()))?;
        if !dir.is_dir() {
            return Err(format!("{} 不是目录", dir.display()));
        }
        if dir.parent().is_none() || home_dir().is_some_and(|h| h == dir) {
            return Err(format!("{} 太宽了，不能当项目", dir.display()));
        }
        if is_chat_dir(&dir) {
            return Err("那是一个日常聊天的目录，不是项目".into());
        }
        return Ok(dir);
    }
    let known = known_projects(root);
    let want = raw.to_lowercase();
    let hits: Vec<&PathBuf> = known
        .iter()
        .filter(|p| project_name(p).to_lowercase() == want)
        .collect();
    match hits.as_slice() {
        [one] => Ok((*one).clone()),
        [] => Err(format!(
            "不认识项目 {raw}。{}也可以直接给绝对路径。",
            list_projects(&known)
        )),
        many => Err(format!(
            "有 {} 个项目都叫 {raw}：{}。用绝对路径指定是哪一个。",
            many.len(),
            many.iter()
                .map(|p| p.display().to_string())
                .collect::<Vec<_>>()
                .join("、")
        )),
    }
}

/// 「认识的项目：dock（/work/dock）、…。」；一个都没有时说明还没打开过项目。
pub fn list_projects(known: &[PathBuf]) -> String {
    if known.is_empty() {
        return "还没有用 Dock 打开过任何项目。".into();
    }
    let shown: Vec<String> = known
        .iter()
        .take(MAX_LISTED_PROJECTS)
        .map(|p| format!("{}（{}）", project_name(p), p.display()))
        .collect();
    format!("认识的项目：{}。", shown.join("、"))
}

/// 项目的名字：目录名。
pub fn project_name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 聊天目录经软链接写过来也认得（macOS 的临时目录在 `/var` 下，真实路径是 `/private/var`）。
    #[cfg(unix)]
    #[test]
    fn a_chat_dir_is_recognised_through_a_symlink() {
        let chats = dock_base::config::dock_home().join("chats");
        let dir = chats.join(format!("dock-chat-link-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let link = std::env::temp_dir().join(format!("dock-chat-link-{}", std::process::id()));
        let _ = std::fs::remove_file(&link);
        std::os::unix::fs::symlink(&chats, &link).unwrap();
        let through = link.join(dir.file_name().unwrap());
        assert!(is_chat_dir(&through), "{}", through.display());
        assert!(!is_chat_dir(&link), "chats 目录本身不是某段聊天");
        let _ = std::fs::remove_file(&link);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 路径直接认；家目录、根、不存在的目录都拒；名字在不认识时列出认识的项目。
    #[test]
    fn projects_resolve_from_paths_and_refuse_too_wide_ones() {
        let root = Context::new();
        let dir = std::env::temp_dir().join(format!("dock-project-task-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let canonical = dir.canonicalize().unwrap();
        assert_eq!(
            resolve_project(&root, dir.to_str().unwrap()).unwrap(),
            canonical
        );
        assert!(resolve_project(&root, "/").unwrap_err().contains("太宽"));
        if home_dir().is_some() {
            assert!(resolve_project(&root, "~").unwrap_err().contains("太宽"));
        }
        assert!(resolve_project(&root, "/no/such/dir/dock-x")
            .unwrap_err()
            .contains("打不开"));
        let err = resolve_project(&root, "没有这个项目").unwrap_err();
        assert!(err.contains("不认识项目 没有这个项目"), "{err}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
