//! 日常聊天：不选项目开的会话。每个会话一个空目录 `$DOCK_HOME/chats/<时间>-<短 id>`，
//! 由网关建（远程 Dock 也一样），会话、项目层设置都按它落盘。`thread/start { chat: true }`
//! 用 [`new_chat_dir`]；会话摘要按 [`is_chat_dir`] 带 `chat: true`，GUI 侧栏据此归类。

use std::path::{Path, PathBuf};

use dock_base::config;

use crate::protocol::RpcError;

/// 所有日常聊天目录的上一级。
pub fn chats_dir() -> PathBuf {
    config::dock_home().join("chats")
}

/// 建一个新的日常聊天目录，回它的绝对路径（已 canonicalize，和会话记的 cwd 同形）。
pub fn new_chat_dir() -> Result<PathBuf, RpcError> {
    let root = chats_dir();
    let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S");
    let short = &uuid::Uuid::new_v4().simple().to_string()[..6];
    let dir = root.join(format!("{stamp}-{short}"));
    std::fs::create_dir_all(&dir)
        .and_then(|_| dir.canonicalize())
        .map_err(|e| RpcError::app("chat_dir", format!("建日常聊天目录失败：{e}")))
}

/// 网关自己用的临时目录前缀（`preset/preview` 不选项目时借的那一个）：放在 `chats/` 下才
/// 像一次真的日常聊天，但它不是谁的会话。真的日常聊天目录以时间开头，不会撞上。
pub const SCRATCH_PREFIX: &str = "_";

/// `cwd` 是不是某个日常聊天自己的目录（`chats/` 下的直接子目录，网关的临时目录除外）。
pub fn is_chat_dir(cwd: &Path) -> bool {
    let root = chats_dir();
    let root = root.canonicalize().unwrap_or(root);
    cwd.parent() == Some(root.as_path())
        && !cwd
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.starts_with(SCRATCH_PREFIX))
}

/// 日常聊天关掉（没落盘）或删掉之后收掉它的目录——只在目录还是空的时候：里面有东西
/// （agent 写的文件、项目层设置）一律不动。不是日常聊天目录的不管。GUI 每次打开新对话页
/// 都预开一个会话，没说话就关，不收的话 `chats/` 下会攒一堆空目录。
pub fn remove_if_empty(cwd: &Path) {
    if !is_chat_dir(cwd) {
        return;
    }
    let empty = std::fs::read_dir(cwd).is_ok_and(|mut d| d.next().is_none());
    if empty {
        // `remove_dir` 只删空目录：检查和删除之间有东西写进来也不会误删。
        let _ = std::fs::remove_dir(cwd);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_direct_children_of_chats_count() {
        let root = chats_dir();
        let root = root.canonicalize().unwrap_or(root);
        assert!(is_chat_dir(&root.join("20261203-101010-abcdef")));
        assert!(!is_chat_dir(&root));
        assert!(!is_chat_dir(&root.join("a").join("b")));
        assert!(
            !is_chat_dir(&root.join("_preview-abc123")),
            "预览借的临时目录不是会话"
        );
        assert!(!is_chat_dir(Path::new("/tmp/project")));
    }
}
