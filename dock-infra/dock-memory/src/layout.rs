//! On-disk layout under `$DOCK_HOME/memory/`.
//!
//! Per scope (Grok memory-v2 layout without the "v2" name):
//! ```text
//! {global,workspace-<slug>}/
//!   topics/
//!   observations/_inbox/   # new observations land here
//!   archive/               # dream / forget destination
//!   MEMORY.md              # generated index (read-only)
//!   memory_state.sqlite    # revisions / tombstones
//! ```
//! Shared FTS (+ optional vec) index: `$DOCK_HOME/memory/search.sqlite`.
//!
//! One-time migrate: flat `observations/*.md` → `observations/_inbox/`.
//! Reads still accept leftover flat paths until migrated.

use std::path::{Path, PathBuf};

use crate::slug::workspace_slug;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MemoryScope {
    Global,
    Workspace,
}

#[derive(Debug, Clone)]
pub struct ScopePaths {
    pub root: PathBuf,
    pub topics: PathBuf,
    /// Parent `observations/` directory (may still hold legacy flat `.md`).
    pub observations: PathBuf,
    /// Canonical write target: `observations/_inbox/`.
    pub inbox: PathBuf,
    pub archive: PathBuf,
}

impl ScopePaths {
    pub(crate) fn from_root(root: PathBuf) -> Self {
        let observations = root.join("observations");
        Self {
            topics: root.join("topics"),
            inbox: observations.join("_inbox"),
            archive: root.join("archive"),
            observations,
            root,
        }
    }

    pub(crate) fn ensure(&self) -> std::io::Result<()> {
        std::fs::create_dir_all(&self.topics)?;
        std::fs::create_dir_all(&self.observations)?;
        std::fs::create_dir_all(&self.inbox)?;
        std::fs::create_dir_all(&self.archive)?;
        ensure_state_db(&self.root.join("memory_state.sqlite"))?;
        migrate_flat_observations_once(self)?;
        Ok(())
    }

    /// Observation directories to scan (inbox first, then legacy flat).
    pub fn observation_read_dirs(&self) -> Vec<PathBuf> {
        let mut dirs = vec![self.inbox.clone()];
        // Legacy flat files (not yet migrated / race) — read-compat.
        if self.observations.is_dir() {
            dirs.push(self.observations.clone());
        }
        dirs
    }
}

/// Resolved memory roots for one cwd.
#[derive(Debug, Clone)]
pub struct MemoryRoot {
    pub home: PathBuf,
    pub slug: String,
    pub global: ScopePaths,
    pub workspace: ScopePaths,
}

impl MemoryRoot {
    pub fn open(dock_home: &Path, cwd: &Path) -> Self {
        let home = memory_home(dock_home);
        let slug = workspace_slug(cwd);
        let global_dir = home.join("global");
        let workspace_dir = home.join(format!("workspace-{slug}"));
        Self {
            home,
            slug,
            global: ScopePaths::from_root(global_dir),
            workspace: ScopePaths::from_root(workspace_dir),
        }
    }

    pub fn open_default(cwd: &Path) -> Self {
        Self::open(&dock_base::config::dock_home(), cwd)
    }

    pub fn search_db(&self) -> PathBuf {
        self.home.join("search.sqlite")
    }

    pub fn ensure_layout(&self) -> std::io::Result<()> {
        std::fs::create_dir_all(&self.home)?;
        self.global.ensure()?;
        self.workspace.ensure()?;
        // Refresh lean MEMORY.md indexes (idempotent; cheap when empty).
        let _ = crate::manifest::refresh_all(self);
        Ok(())
    }

    pub fn scope(&self, scope: MemoryScope) -> &ScopePaths {
        match scope {
            MemoryScope::Global => &self.global,
            MemoryScope::Workspace => &self.workspace,
        }
    }

    /// 工具能读的目录：全局、当前工作区，加旧版项目内 `.dock/memory`（只读兼容）。
    ///
    /// 不含记忆根目录本身：那下面还有别的项目的工作区。旧版平铺在根目录下的笔记由
    /// [`crate::storage::read_memory_file`] 单独放行（只认直接放在根目录下的文件）。
    pub fn read_roots(&self) -> Vec<PathBuf> {
        let mut roots = vec![self.global.root.clone(), self.workspace.root.clone()];
        let legacy_project = std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("."))
            .join(".dock")
            .join("memory");
        if legacy_project.exists() {
            roots.push(legacy_project);
        }
        roots
    }

    /// 把记忆根目录下的路径换成以 [`Self::home`] 开头的写法；不在根目录下是 `None`。
    ///
    /// 文件监听报的是真实路径（macOS 上 `/var` 是 `/private/var` 的符号链接），检索库里存的
    /// 是按 `home` 拼出来的路径：不换过来同一个文件会存成两份，也对不上范围前缀。
    pub fn normalize(&self, path: &Path) -> Option<PathBuf> {
        if path.starts_with(&self.home) {
            return Some(path.to_path_buf());
        }
        let real_home = self.home.canonicalize().ok()?;
        let rel = path.strip_prefix(&real_home).ok()?;
        Some(self.home.join(rel))
    }

    /// 工具参数里的路径（相对 `cwd`、`~/` 开头或绝对）落在记忆根目录下时，换成以
    /// [`Self::home`] 开头的写法；不在根目录下（或根目录还没建）是 `None`。
    ///
    /// 按真实路径比（和智能授权的「项目里」同一个规则）：存在的那一截 canonicalize，解开
    /// 符号链接和 `..`；还不存在的尾巴原样接上，尾巴里有 `..` 说不清落在哪，算不在。
    /// 所以记忆目录里指向外面的符号链接不算记忆路径，外面指进来的算。
    pub fn locate(&self, raw: &str, cwd: &Path) -> Option<PathBuf> {
        locate_under(&self.home, raw, cwd)
    }

    /// 来源标签：按路径自己落在哪个范围里算（别的项目的工作区笔记也是 `workspace`），
    /// 不在任何范围目录下是 `legacy`。
    pub fn classify_source(&self, path: &Path) -> &'static str {
        let class = self
            .normalize(path)
            .map(|p| crate::access::classify_under_home(&self.home, &p))
            .unwrap_or(crate::access::PathClass::Outside);
        match class.scope() {
            Some(MemoryScope::Global) => "global",
            Some(MemoryScope::Workspace) => "workspace",
            None => "legacy",
        }
    }

    /// 这个文件该不该进检索库（任意范围的主题 / 观察 `.md`；归档、`MEMORY.md` 不进）。
    pub fn is_indexed_note(&self, path: &Path) -> bool {
        self.normalize(path).is_some_and(|p| {
            crate::access::is_indexed_class(crate::access::classify_under_home(&self.home, &p), &p)
        })
    }

    /// 这个项目检索时认的路径前缀：全局 + 当前工作区（带结尾分隔符，`workspace-a` 不会
    /// 匹配到 `workspace-ab`）。
    pub fn search_prefixes(&self) -> Vec<String> {
        [&self.global.root, &self.workspace.root]
            .into_iter()
            .map(|root| {
                let mut prefix = root.to_string_lossy().into_owned();
                if !prefix.ends_with(std::path::MAIN_SEPARATOR) {
                    prefix.push(std::path::MAIN_SEPARATOR);
                }
                prefix
            })
            .collect()
    }
}

/// `$DOCK_HOME` 下的记忆根目录。
pub fn memory_home(dock_home: &Path) -> PathBuf {
    dock_home.join("memory")
}

/// [`MemoryRoot::locate`]，只要记忆根目录 `home`：不用先算工作区（那要跑 `git`），
/// 适合先筛「这次到底碰没碰记忆目录」。
pub fn locate_under(home: &Path, raw: &str, cwd: &Path) -> Option<PathBuf> {
    let raw = raw.trim();
    if raw.is_empty() {
        return None;
    }
    let user_home = || std::env::var_os("HOME").map(PathBuf::from);
    let expanded = if raw == "~" {
        user_home()?
    } else if let Some(rest) = raw.strip_prefix("~/") {
        user_home()?.join(rest)
    } else {
        cwd.join(raw)
    };
    let real = real_path(&expanded)?;
    let real_home = home.canonicalize().ok()?;
    let rel = real.strip_prefix(&real_home).ok()?;
    Some(home.join(rel))
}

/// 存在的那一截 canonicalize，不存在的尾巴原样接上；尾巴里有 `..` 回 `None`。
fn real_path(path: &Path) -> Option<PathBuf> {
    let mut probe = path.to_path_buf();
    let mut tail = Vec::new();
    loop {
        if let Ok(mut real) = probe.canonicalize() {
            for part in tail.iter().rev() {
                real.push(part);
            }
            return Some(real);
        }
        match probe.components().next_back()? {
            std::path::Component::Normal(name) => tail.push(name.to_os_string()),
            std::path::Component::CurDir => {}
            _ => return None,
        }
        if !probe.pop() {
            return None;
        }
    }
}

const STATE_SCHEMA_VERSION: &str = "1";

pub(crate) fn ensure_state_db(path: &Path) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let db = rusqlite::Connection::open(path)
        .map_err(|e| std::io::Error::other(format!("open state db: {e}")))?;
    db.execute_batch(
        "
        CREATE TABLE IF NOT EXISTS meta (
            key TEXT PRIMARY KEY,
            value TEXT NOT NULL
        );
        CREATE TABLE IF NOT EXISTS memory_tombstones (
            tombstone_id TEXT PRIMARY KEY,
            target_kind TEXT NOT NULL,
            relative_path TEXT NOT NULL UNIQUE,
            provenance_hash TEXT NOT NULL,
            created_at INTEGER NOT NULL,
            reason TEXT NOT NULL
        );
        ",
    )
    .map_err(|e| std::io::Error::other(format!("state schema: {e}")))?;
    db.execute(
        "INSERT OR REPLACE INTO meta(key, value) VALUES ('schema_version', ?1)",
        rusqlite::params![STATE_SCHEMA_VERSION],
    )
    .map_err(|e| std::io::Error::other(format!("state meta: {e}")))?;
    Ok(())
}

/// Move flat `observations/*.md` into `_inbox/` once (never move subdirs / `_inbox`).
fn migrate_flat_observations_once(scope: &ScopePaths) -> std::io::Result<()> {
    let Ok(entries) = std::fs::read_dir(&scope.observations) else {
        return Ok(());
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            continue;
        }
        if path.extension().and_then(|e| e.to_str()) != Some("md") {
            continue;
        }
        let Some(name) = path.file_name() else {
            continue;
        };
        let dest = scope.inbox.join(name);
        if dest.exists() {
            // Collision: leave flat file; indexer still reads both.
            continue;
        }
        match std::fs::rename(&path, &dest) {
            Ok(()) => {}
            Err(e) => {
                tracing::warn!(
                    from = %path.display(),
                    to = %dest.display(),
                    error = %e,
                    "failed to migrate flat observation into _inbox"
                );
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layout_dirs_created_with_inbox_and_archive() {
        let tmp = tempfile::tempdir().unwrap();
        let root = MemoryRoot::open(tmp.path(), Path::new("/tmp/proj-layout"));
        root.ensure_layout().unwrap();
        assert!(root.global.topics.is_dir());
        assert!(root.global.observations.is_dir());
        assert!(root.global.inbox.is_dir());
        assert!(root.global.archive.is_dir());
        assert!(root.workspace.inbox.is_dir());
        assert!(root.workspace.archive.is_dir());
        assert!(root.global.root.join("memory_state.sqlite").is_file());
        assert!(root
            .workspace
            .root
            .file_name()
            .unwrap()
            .to_str()
            .unwrap()
            .starts_with("workspace-"));
        assert_eq!(root.search_db(), tmp.path().join("memory/search.sqlite"));
    }

    #[test]
    fn migrates_flat_observations_into_inbox() {
        let tmp = tempfile::tempdir().unwrap();
        let root = MemoryRoot::open(tmp.path(), Path::new("/tmp/proj-migrate"));
        // Pre-create flat layout (Phase-1 style).
        std::fs::create_dir_all(&root.workspace.observations).unwrap();
        let flat = root.workspace.observations.join("flush-old.md");
        std::fs::write(&flat, "## Old\n\nflat note\n").unwrap();
        root.ensure_layout().unwrap();
        assert!(!flat.exists(), "flat file should move");
        assert!(root.workspace.inbox.join("flush-old.md").is_file());
    }

    #[test]
    fn migrate_skips_collision() {
        let tmp = tempfile::tempdir().unwrap();
        let root = MemoryRoot::open(tmp.path(), Path::new("/tmp/proj-collide"));
        std::fs::create_dir_all(&root.global.inbox).unwrap();
        std::fs::create_dir_all(&root.global.observations).unwrap();
        std::fs::write(root.global.inbox.join("same.md"), "inbox\n").unwrap();
        std::fs::write(root.global.observations.join("same.md"), "flat\n").unwrap();
        root.ensure_layout().unwrap();
        assert!(root.global.observations.join("same.md").is_file());
        assert_eq!(
            std::fs::read_to_string(root.global.inbox.join("same.md")).unwrap(),
            "inbox\n"
        );
    }
    /// 来源按路径自己属于哪个范围算，不拿当前项目去比：别的项目的笔记也是 `workspace`。
    #[test]
    fn classify_source_follows_the_path_not_the_current_workspace() {
        let tmp = tempfile::tempdir().unwrap();
        let a = MemoryRoot::open(tmp.path(), Path::new("/tmp/classify-a"));
        let b = MemoryRoot::open(tmp.path(), Path::new("/tmp/classify-b"));
        let other = a.workspace.topics.join("x.md");
        assert_eq!(b.classify_source(&other), "workspace");
        assert_eq!(b.classify_source(&b.global.topics.join("y.md")), "global");
        assert_eq!(b.classify_source(Path::new("/elsewhere/z.md")), "legacy");
    }
}
