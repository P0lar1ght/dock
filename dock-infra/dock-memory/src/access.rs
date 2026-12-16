//! Filesystem access policy + forget for Dock memory.
//!
//! Writes only to `topics/*.md` and `observations/_inbox/*.md`.
//! `MEMORY.md`, `archive/`, and databases are read-only.
//! `/memory` delete goes through [`forget`] (tombstone + archive + index).

use std::path::{Component, Path, PathBuf};

use crate::index::MemoryIndex;
use crate::layout::{MemoryRoot, MemoryScope, ScopePaths};

/// Largest file [`forget`] will hash and remove (Grok-scale).
pub const MAX_FORGET_FILE_BYTES: u64 = 256 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PathClass {
    Outside,
    Manifest(MemoryScope),
    Topic(MemoryScope),
    Observation(MemoryScope),
    Archive(MemoryScope),
    Protected(MemoryScope),
    Nested(MemoryScope),
}

impl PathClass {
    pub fn is_writable(self) -> bool {
        matches!(self, Self::Topic(_) | Self::Observation(_))
    }

    pub fn scope(self) -> Option<MemoryScope> {
        match self {
            Self::Outside => None,
            Self::Manifest(s)
            | Self::Topic(s)
            | Self::Observation(s)
            | Self::Archive(s)
            | Self::Protected(s)
            | Self::Nested(s) => Some(s),
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum AccessError {
    #[error("记忆路径必须是绝对路径：{0}")]
    RelativePath(PathBuf),
    #[error("记忆路径包含越界组件：{0}")]
    Traversal(PathBuf),
    #[error("不允许写入受保护的记忆路径：{0}")]
    Protected(PathBuf),
    #[error("记忆文件必须直接位于 topics/ 或 observations/_inbox/ 下：{0}")]
    NestedPath(PathBuf),
    #[error("记忆写入要求 .md 文件：{0}")]
    NonMarkdown(PathBuf),
    #[error("记忆路径不在已配置的作用域内：{0}")]
    Outside(PathBuf),
    #[error("记忆文件过大，无法遗忘（{size} 字节；上限 {limit} 字节）：{path}")]
    TooLarge {
        path: PathBuf,
        size: u64,
        limit: u64,
    },
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error(transparent)]
    Index(#[from] rusqlite::Error),
}

pub type AccessResult<T> = Result<T, AccessError>;

#[derive(Debug)]
pub struct MemoryAccessPolicy {
    global_root: PathBuf,
    workspace_root: PathBuf,
}

impl MemoryAccessPolicy {
    pub fn new(root: &MemoryRoot) -> Self {
        Self {
            global_root: root.global.root.clone(),
            workspace_root: root.workspace.root.clone(),
        }
    }

    pub fn classify(&self, path: &Path) -> PathClass {
        if path.components().any(|c| matches!(c, Component::ParentDir)) {
            return PathClass::Outside;
        }
        for (scope, scope_root) in [
            (MemoryScope::Global, &self.global_root),
            (MemoryScope::Workspace, &self.workspace_root),
        ] {
            if let Ok(rel) = path.strip_prefix(scope_root) {
                return classify_relative(rel, scope);
            }
        }
        PathClass::Outside
    }

    /// Validate a write target: only topics/ or observations/_inbox/ `.md`.
    pub fn assert_writable(&self, path: &Path) -> AccessResult<PathClass> {
        if !path.is_absolute() {
            return Err(AccessError::RelativePath(path.to_path_buf()));
        }
        if path.components().any(|c| matches!(c, Component::ParentDir)) {
            return Err(AccessError::Traversal(path.to_path_buf()));
        }
        let class = self.classify(path);
        match class {
            PathClass::Topic(_) | PathClass::Observation(_) => {
                if path.extension().and_then(|e| e.to_str()) != Some("md") {
                    return Err(AccessError::NonMarkdown(path.to_path_buf()));
                }
                Ok(class)
            }
            PathClass::Nested(_) => Err(AccessError::NestedPath(path.to_path_buf())),
            PathClass::Outside => Err(AccessError::Outside(path.to_path_buf())),
            _ => Err(AccessError::Protected(path.to_path_buf())),
        }
    }
}

/// 一次写文件落在记忆目录的哪里（[`write_target`]）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WriteTarget {
    /// 全局 / 当前工作区直接放在 `topics/`、`observations/_inbox/` 下的 `.md`：记忆笔记。
    Note,
    /// Dock 维护的东西：生成的 `MEMORY.md`、`archive/`、数据库，以及记忆根目录下
    /// 不属于任何范围的文件（检索库、旧版平铺笔记）。
    Protected,
    /// 记忆目录里的其他路径（别的项目的笔记、嵌套目录、非 `.md`）：按普通写文件处理。
    Other,
}

/// 写文件工具的目标路径（`raw` 原样取自参数，相对 `cwd`）落在记忆目录的哪里；
/// 不在记忆根目录下是 `None`。
pub fn write_target(root: &MemoryRoot, raw: &str, cwd: &Path) -> Option<WriteTarget> {
    let path = root.locate(raw, cwd)?;
    if MemoryAccessPolicy::new(root).assert_writable(&path).is_ok() {
        return Some(WriteTarget::Note);
    }
    Some(match classify_under_home(&root.home, &path) {
        PathClass::Manifest(_)
        | PathClass::Archive(_)
        | PathClass::Protected(_)
        | PathClass::Outside => WriteTarget::Protected,
        PathClass::Topic(_) | PathClass::Observation(_) | PathClass::Nested(_) => {
            WriteTarget::Other
        }
    })
}

/// 记忆根目录 `home` 下任意一个范围里的路径属于哪一类：`global/` 是全局，`workspace-*/`
/// 是某个工作区（不管是不是当前这个）。不在任何范围目录下（含 `home` 本身下的文件）是
/// [`PathClass::Outside`]。
pub fn classify_under_home(home: &Path, path: &Path) -> PathClass {
    let Ok(rel) = path.strip_prefix(home) else {
        return PathClass::Outside;
    };
    if rel.components().any(|c| !matches!(c, Component::Normal(_))) {
        return PathClass::Outside;
    }
    let mut parts = rel.components();
    let scope = match parts.next() {
        Some(Component::Normal(dir)) if dir == "global" => MemoryScope::Global,
        Some(Component::Normal(dir)) if dir.to_string_lossy().starts_with("workspace-") => {
            MemoryScope::Workspace
        }
        _ => return PathClass::Outside,
    };
    let rest = parts.as_path();
    if rest.as_os_str().is_empty() {
        return PathClass::Protected(scope);
    }
    classify_relative(rest, scope)
}

/// 这一类路径的 `.md` 进不进检索库：主题、收件箱观察，以及只读的嵌套主题 / 旧版平铺观察。
/// 生成的 `MEMORY.md`、归档、数据库一律不进。
pub fn is_indexed_class(class: PathClass, path: &Path) -> bool {
    matches!(
        class,
        PathClass::Topic(_) | PathClass::Observation(_) | PathClass::Nested(_)
    ) && path.extension().and_then(|e| e.to_str()) == Some("md")
}

/// 相对 scope 目录的路径属于哪一类（`rel` 不含 `..`，调用方先查过）。
pub(crate) fn classify_relative(rel: &Path, scope: MemoryScope) -> PathClass {
    let parts: Vec<_> = rel.components().collect();
    match parts.as_slice() {
        [Component::Normal(a)] if *a == "MEMORY.md" => PathClass::Manifest(scope),
        [Component::Normal(a), Component::Normal(file)]
            if *a == "topics"
                && Path::new(file).extension().and_then(|e| e.to_str()) == Some("md") =>
        {
            PathClass::Topic(scope)
        }
        [Component::Normal(a), Component::Normal(b), Component::Normal(file)]
            if *a == "observations"
                && *b == "_inbox"
                && Path::new(file).extension().and_then(|e| e.to_str()) == Some("md") =>
        {
            PathClass::Observation(scope)
        }
        [Component::Normal(a), ..] if *a == "archive" => PathClass::Archive(scope),
        [Component::Normal(a), ..] if *a == "topics" || *a == "observations" => {
            PathClass::Nested(scope)
        }
        [Component::Normal(a), ..]
            if matches!(
                a.to_str(),
                Some("memory_state.sqlite" | "index.sqlite" | "search.sqlite")
            ) || a.to_string_lossy().ends_with(".sqlite")
                || a.to_string_lossy().ends_with(".db") =>
        {
            PathClass::Protected(scope)
        }
        [] => PathClass::Protected(scope),
        _ => PathClass::Protected(scope),
    }
}

#[derive(Debug, Clone)]
pub struct ForgetResult {
    pub archived_to: Option<PathBuf>,
    pub tombstone_id: String,
    pub index_removed: usize,
}

/// Forget a memory file: verify content hash, archive under `archive/`, tombstone in state db, drop index rows.
pub fn forget(
    root: &MemoryRoot,
    path: &Path,
    expected_content_hash: &str,
    index: &mut MemoryIndex,
) -> AccessResult<ForgetResult> {
    let policy = MemoryAccessPolicy::new(root);
    let class = policy.classify(path);
    if !matches!(class, PathClass::Topic(_) | PathClass::Observation(_)) {
        return Err(AccessError::Protected(path.to_path_buf()));
    }
    let scope = class.scope().expect("scoped");
    forget_in_scope(root.scope(scope), scope, path, expected_content_hash, index)
}

/// [`forget`] for a note in an arbitrary scope directory.
///
/// [`forget`] only knows the global scope and the workspace of one cwd; the memory
/// graph manages every workspace on disk, so it names the scope itself. The same
/// rule applies: only `topics/*.md` and `observations/_inbox/*.md` can be forgotten.
pub fn forget_in_scope(
    scope_paths: &ScopePaths,
    scope: MemoryScope,
    path: &Path,
    expected_content_hash: &str,
    index: &mut MemoryIndex,
) -> AccessResult<ForgetResult> {
    let writable = path
        .strip_prefix(&scope_paths.root)
        .ok()
        .filter(|rel| !rel.components().any(|c| matches!(c, Component::ParentDir)))
        .is_some_and(|rel| classify_relative(rel, scope).is_writable());
    if !writable {
        return Err(AccessError::Protected(path.to_path_buf()));
    }

    let meta = std::fs::metadata(path)?;
    if !meta.is_file() {
        return Err(AccessError::Protected(path.to_path_buf()));
    }
    if meta.len() > MAX_FORGET_FILE_BYTES {
        return Err(AccessError::TooLarge {
            path: path.to_path_buf(),
            size: meta.len(),
            limit: MAX_FORGET_FILE_BYTES,
        });
    }
    // Bound the read so a racing grow cannot inflate into a huge allocation.
    let mut bytes = Vec::with_capacity(meta.len() as usize);
    {
        use std::io::Read as _;
        std::fs::File::open(path)?
            .take(MAX_FORGET_FILE_BYTES + 1)
            .read_to_end(&mut bytes)?;
    }
    if bytes.len() as u64 > MAX_FORGET_FILE_BYTES {
        return Err(AccessError::TooLarge {
            path: path.to_path_buf(),
            size: bytes.len() as u64,
            limit: MAX_FORGET_FILE_BYTES,
        });
    }
    let actual = blake3::hash(&bytes);
    let actual_hex = actual.to_hex().to_string();
    if actual_hex != expected_content_hash {
        return Err(AccessError::Io(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!(
                "内容哈希不匹配（期望 {expected_content_hash}，实际 {actual_hex}）；请重新打开并确认删除"
            ),
        )));
    }

    let rel = path
        .strip_prefix(&scope_paths.root)
        .unwrap_or(path)
        .to_string_lossy()
        .replace('\\', "/");
    let tombstone_id = format!(
        "{}",
        blake3::hash(format!("forget:{rel}:{actual_hex}").as_bytes()).to_hex()
    );

    insert_tombstone(scope_paths, &tombstone_id, &rel, &actual_hex)?;

    std::fs::create_dir_all(&scope_paths.archive)?;
    let name = path
        .file_name()
        .map(|n| n.to_owned())
        .unwrap_or_else(|| std::ffi::OsString::from("forgotten.md"));
    let dest = unique_archive_path(&scope_paths.archive, &name);
    std::fs::rename(path, &dest)?;

    let index_removed = index.delete_path(path)?;
    let _ = crate::manifest::regenerate_scope(scope_paths, scope);

    Ok(ForgetResult {
        archived_to: Some(dest),
        tombstone_id,
        index_removed,
    })
}

/// Pick a non-colliding path under `archive/` (used by forget and dream).
pub fn unique_archive_path(archive: &Path, name: &std::ffi::OsStr) -> PathBuf {
    let base = archive.join(name);
    if !base.exists() {
        return base;
    }
    let stem = Path::new(name)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("file");
    let ext = Path::new(name)
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("md");
    for i in 1..10_000 {
        let candidate = archive.join(format!("{stem}-{i}.{ext}"));
        if !candidate.exists() {
            return candidate;
        }
    }
    archive.join(format!("{stem}-{}.{}", std::process::id(), ext))
}

fn insert_tombstone(
    scope: &ScopePaths,
    tombstone_id: &str,
    relative_path: &str,
    hash: &str,
) -> AccessResult<()> {
    let path = scope.root.join("memory_state.sqlite");
    let db = rusqlite::Connection::open(&path)?;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64;
    db.execute(
        "INSERT OR REPLACE INTO memory_tombstones(
            tombstone_id, target_kind, relative_path, provenance_hash, created_at, reason
         ) VALUES (?1, 'file', ?2, ?3, ?4, 'user_forget')",
        rusqlite::params![tombstone_id, relative_path, hash, now],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writable_only_topics_and_inbox() {
        let tmp = tempfile::tempdir().unwrap();
        let root = MemoryRoot::open(tmp.path(), Path::new("/tmp/access-proj"));
        root.ensure_layout().unwrap();
        let policy = MemoryAccessPolicy::new(&root);
        let topic = root.global.topics.join("prefs.md");
        assert!(policy.assert_writable(&topic).is_ok());
        let inbox = root.workspace.inbox.join("note.md");
        assert!(policy.assert_writable(&inbox).is_ok());
        assert!(policy
            .assert_writable(&root.global.root.join("MEMORY.md"))
            .is_err());
        assert!(policy
            .assert_writable(&root.global.archive.join("x.md"))
            .is_err());
    }

    #[test]
    fn forget_archives_and_drops_index() {
        let tmp = tempfile::tempdir().unwrap();
        let root = MemoryRoot::open(tmp.path(), Path::new("/tmp/forget-proj"));
        root.ensure_layout().unwrap();
        let path = root.global.topics.join("bye.md");
        let body = "## Bye\n\nforget this\n";
        std::fs::write(&path, body).unwrap();
        let hash = blake3::hash(body.as_bytes()).to_hex().to_string();
        let mut idx = MemoryIndex::open_or_create(&root.search_db()).unwrap();
        idx.reindex_file(&path, "global").unwrap();
        assert!(!idx.search("forget this", 5).unwrap().is_empty());
        let result = forget(&root, &path, &hash, &mut idx).unwrap();
        assert!(!path.exists());
        assert!(result.archived_to.as_ref().unwrap().exists());
        assert!(idx.search("forget this", 5).unwrap().is_empty());
    }

    #[test]
    fn forget_rejects_oversize_file() {
        let tmp = tempfile::tempdir().unwrap();
        let root = MemoryRoot::open(tmp.path(), Path::new("/tmp/forget-huge-proj"));
        root.ensure_layout().unwrap();
        let path = root.global.topics.join("huge.md");
        let body = "y".repeat((MAX_FORGET_FILE_BYTES as usize) + 64);
        std::fs::write(&path, &body).unwrap();
        let hash = blake3::hash(body.as_bytes()).to_hex().to_string();
        let mut idx = MemoryIndex::open_or_create(&root.search_db()).unwrap();
        let err = forget(&root, &path, &hash, &mut idx).unwrap_err();
        match err {
            AccessError::TooLarge { size, limit, .. } => {
                assert!(size > limit);
                assert_eq!(limit, MAX_FORGET_FILE_BYTES);
            }
            other => panic!("expected TooLarge, got {other}"),
        }
        assert!(path.exists(), "oversize forget must refuse delete");
    }

    /// 智能授权的「记忆笔记」放行和写保护都按它分：当前范围的笔记、Dock 维护的文件、其他。
    #[test]
    fn write_target_sorts_notes_protected_files_and_the_rest() {
        let tmp = tempfile::tempdir().unwrap();
        let root = MemoryRoot::open(tmp.path(), Path::new("/tmp/write-target-a"));
        let other = MemoryRoot::open(tmp.path(), Path::new("/tmp/write-target-b"));
        root.ensure_layout().unwrap();
        other.ensure_layout().unwrap();
        let cwd = tmp.path().join("project");
        std::fs::create_dir_all(&cwd).unwrap();
        let at = |p: &Path| write_target(&root, &p.to_string_lossy(), &cwd);

        assert_eq!(
            at(&root.workspace.topics.join("new.md")),
            Some(WriteTarget::Note)
        );
        assert_eq!(
            at(&root.global.inbox.join("obs.md")),
            Some(WriteTarget::Note)
        );
        // 相对路径按 cwd 解，`..` 按文件系统的意思走。
        let rel = format!(
            "../memory/{}/topics/rel.md",
            root.global.root.file_name().unwrap().to_string_lossy()
        );
        assert_eq!(write_target(&root, &rel, &cwd), Some(WriteTarget::Note));

        for protected in [
            root.workspace.root.join("MEMORY.md"),
            root.workspace.archive.join("old.md"),
            root.global.root.join("memory_state.sqlite"),
            root.search_db(),
            root.home.join("legacy.md"),
            root.workspace.topics.join("../MEMORY.md"),
        ] {
            assert_eq!(
                at(&protected),
                Some(WriteTarget::Protected),
                "{protected:?}"
            );
        }

        assert_eq!(
            at(&other.workspace.topics.join("x.md")),
            Some(WriteTarget::Other)
        );
        assert_eq!(
            at(&root.workspace.topics.join("sub/x.md")),
            Some(WriteTarget::Other)
        );
        assert_eq!(
            at(&root.workspace.topics.join("x.txt")),
            Some(WriteTarget::Other)
        );
        assert_eq!(at(&cwd.join("src/lib.rs")), None);
        assert_eq!(write_target(&root, "", &cwd), None);
    }

    /// 写文件工具不展开 `~`（当成相对当前目录的路径），判定也不能展开：两边要看同一个文件。
    #[test]
    fn a_tilde_path_is_taken_relative_like_the_tools_do() {
        let tmp = tempfile::tempdir().unwrap();
        let root = MemoryRoot::open(tmp.path(), Path::new("/tmp/write-target-tilde"));
        root.ensure_layout().unwrap();
        assert_eq!(
            crate::layout::locate_under(&root.home, "~/global/topics/x.md", &root.home),
            Some(root.home.join("~/global/topics/x.md"))
        );
    }

    /// 记忆目录里指向外面的符号链接不算记忆路径（不能借它绕过权限门写到外面）。
    #[cfg(unix)]
    #[test]
    fn write_target_does_not_follow_a_link_out_of_the_memory_dir() {
        let tmp = tempfile::tempdir().unwrap();
        let root = MemoryRoot::open(tmp.path(), Path::new("/tmp/write-target-link"));
        root.ensure_layout().unwrap();
        let outside = tmp.path().join("outside");
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("secret.md"), "x").unwrap();
        let link = root.workspace.topics.join("link.md");
        std::os::unix::fs::symlink(outside.join("secret.md"), &link).unwrap();
        assert_eq!(
            write_target(&root, &link.to_string_lossy(), tmp.path()),
            None
        );
    }
}
