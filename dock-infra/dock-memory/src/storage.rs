//! Write observations / remember notes; reindex after writes.
//!
//! New observations always land in `observations/_inbox/`.

use std::io::Write;
use std::path::{Path, PathBuf};

use crate::index::MemoryIndex;
use crate::layout::{MemoryRoot, MemoryScope};

const MAX_OBSERVATION_BYTES: usize = 64 * 1024;

#[derive(Debug, thiserror::Error)]
pub enum MemoryWriteError {
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error("观察记录为 {actual} 字节，超过 {limit} 字节上限")]
    TooLarge { actual: usize, limit: usize },
    #[error(transparent)]
    Index(#[from] rusqlite::Error),
}

/// Persist an observation markdown file under the scope's `observations/_inbox/`.
pub fn persist_observation(
    scope: &crate::layout::ScopePaths,
    content: &str,
    prefix: &str,
) -> Result<PathBuf, MemoryWriteError> {
    let trimmed = content.trim();
    if trimmed.len() > MAX_OBSERVATION_BYTES {
        return Err(MemoryWriteError::TooLarge {
            actual: trimmed.len(),
            limit: MAX_OBSERVATION_BYTES,
        });
    }
    std::fs::create_dir_all(&scope.inbox)?;
    let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S");
    let name = format!("{prefix}-{stamp}.md");
    let path = scope.inbox.join(&name);
    let mut tmp = tempfile::Builder::new()
        .prefix(".obs-")
        .suffix(".tmp")
        .tempfile_in(&scope.inbox)?;
    tmp.write_all(trimmed.as_bytes())?;
    tmp.as_file().sync_all()?;
    tmp.persist(&path).map_err(|e| e.error)?;
    Ok(path)
}

/// Flush accepted content → workspace inbox + FTS reindex.
///
/// `session` 是被 flush 的那段会话（[`crate::record::NoteMeta::sessions`] 的写法），盖进
/// frontmatter，连同写盘时间。
pub fn write_flush_observation(
    root: &MemoryRoot,
    content: &str,
    session: Option<&str>,
    index: &mut MemoryIndex,
) -> Result<PathBuf, MemoryWriteError> {
    root.ensure_layout()?;
    let content = stamped(content, session);
    let path = persist_observation(&root.workspace, &content, "flush")?;
    index.reindex_file(&path, "workspace")?;
    let _ = crate::manifest::regenerate_scope(&root.workspace, MemoryScope::Workspace);
    Ok(path)
}

/// `/remember` — simple global observation (cross-project preferences).
/// `session` 同 [`write_flush_observation`]。
pub fn save_remember_note(
    root: &MemoryRoot,
    content: &str,
    session: Option<&str>,
    index: &mut MemoryIndex,
) -> Result<PathBuf, MemoryWriteError> {
    let normalized = normalize_memory_content(content);
    if normalized.is_empty() {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, "empty note").into());
    }
    root.ensure_layout()?;
    let body = stamped(&format!("## Remember\n\n{normalized}\n"), session);
    let path = persist_observation(&root.global, &body, "remember")?;
    index.reindex_file(&path, "global")?;
    let _ = crate::manifest::regenerate_scope(&root.global, MemoryScope::Global);
    Ok(path)
}

/// 盖上来源会话和写盘时间（[`crate::record::stamp`]）；内容自带的 frontmatter 写坏了就原样
/// （两种情况都去掉首尾空白，和落盘时一致）。
fn stamped(content: &str, session: Option<&str>) -> String {
    let content = content.trim();
    crate::record::stamp(content, &[], session, &crate::record::now_stamp())
        .unwrap_or_else(|| content.to_string())
}

pub fn normalize_memory_content(content: &str) -> String {
    content.trim().to_string()
}

/// Largest file `memory_get` / [`read_memory_file`] will return (Grok-scale).
pub const MAX_MEMORY_READ_BYTES: u64 = 256 * 1024;

/// Safe read of a memory markdown file; path must resolve under allowed roots.
///
/// Only `.md` files are readable. SQLite/binary/oversize paths are rejected with
/// a clear error (no full-body load of huge files).
pub fn read_memory_file(
    root: &MemoryRoot,
    path: &Path,
    from: Option<usize>,
    lines: Option<usize>,
) -> Result<String, String> {
    if path.extension().and_then(|e| e.to_str()) != Some("md") {
        return Err(format!(
            "memory_get only reads .md files under the memory root (refused: {})",
            path.display()
        ));
    }
    let canonical = path
        .canonicalize()
        .map_err(|e| format!("cannot resolve path: {e}"))?;
    if canonical.extension().and_then(|e| e.to_str()) != Some("md") {
        return Err(format!(
            "memory_get only reads .md files under the memory root (refused: {})",
            canonical.display()
        ));
    }
    let under = |dir: &Path| {
        dir.canonicalize()
            .ok()
            .is_some_and(|real| canonical.starts_with(real))
            || canonical.starts_with(dir)
    };
    // 旧版平铺布局：笔记直接放在记忆根目录下（不是子目录，子目录里有别的项目）。
    let legacy_flat = canonical.parent().is_some_and(|parent| {
        root.home
            .canonicalize()
            .ok()
            .is_some_and(|home| parent == home)
    });
    let allowed = legacy_flat || root.read_roots().iter().any(|r| under(r));
    if !allowed {
        return Err("path is outside memory directories".into());
    }
    let meta = std::fs::metadata(&canonical).map_err(|e| e.to_string())?;
    if !meta.is_file() {
        return Err(format!("not a regular file: {}", canonical.display()));
    }
    if meta.len() > MAX_MEMORY_READ_BYTES {
        return Err(format!(
            "memory file is too large to read ({} bytes; limit {} bytes): {}",
            meta.len(),
            MAX_MEMORY_READ_BYTES,
            canonical.display()
        ));
    }
    let text = std::fs::read_to_string(&canonical).map_err(|e| e.to_string())?;
    if text.len() as u64 > MAX_MEMORY_READ_BYTES {
        return Err(format!(
            "memory file is too large to read ({} bytes; limit {} bytes): {}",
            text.len(),
            MAX_MEMORY_READ_BYTES,
            canonical.display()
        ));
    }
    let all: Vec<&str> = text.split('\n').collect();
    let start = from.unwrap_or(1).max(1);
    let start_idx = start.saturating_sub(1).min(all.len());
    let take = lines.unwrap_or(all.len());
    let slice = all
        .get(start_idx..(start_idx + take).min(all.len()))
        .unwrap_or(&[]);
    Ok(slice.join("\n"))
}

pub fn format_with_line_numbers(content: &str, first_line_num: usize) -> String {
    if content.is_empty() {
        return String::new();
    }
    content
        .split('\n')
        .enumerate()
        .map(|(i, line)| format!("{}→{}", first_line_num + i, line))
        .collect::<Vec<_>>()
        .join("\n")
}

pub fn scope_label(scope: MemoryScope) -> &'static str {
    match scope {
        MemoryScope::Global => "global",
        MemoryScope::Workspace => "workspace",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remember_writes_inbox_and_indexes() {
        let tmp = tempfile::tempdir().unwrap();
        let root = MemoryRoot::open(tmp.path(), Path::new("/tmp/remember-proj"));
        let mut idx = MemoryIndex::open_or_create(&root.search_db()).unwrap();
        let path =
            save_remember_note(&root, "always open PR links", Some("sess-1"), &mut idx).unwrap();
        assert!(path.exists());
        assert!(
            path.starts_with(&root.global.inbox),
            "path={} inbox={}",
            path.display(),
            root.global.inbox.display()
        );
        let hits = idx.search("PR links", 5).unwrap();
        assert!(!hits.is_empty());
        // 来源会话和写盘时间盖进 frontmatter。
        let meta = crate::record::parse_note(&std::fs::read_to_string(&path).unwrap()).meta;
        assert_eq!(meta.sessions, vec!["sess-1"]);
        assert!(meta.modified.is_some());
    }

    #[test]
    fn read_memory_file_rejects_non_md_and_sqlite() {
        let tmp = tempfile::tempdir().unwrap();
        let root = MemoryRoot::open(tmp.path(), Path::new("/tmp/read-gate-proj"));
        root.ensure_layout().unwrap();
        let sqlite = root.search_db();
        // ensure search db exists
        let _ = crate::index::MemoryIndex::open_or_create(&sqlite).unwrap();
        let err = read_memory_file(&root, &sqlite, None, None).unwrap_err();
        assert!(
            err.contains(".md") || err.to_lowercase().contains("refused"),
            "unexpected: {err}"
        );
        let bin = root.global.root.join("notes.bin");
        std::fs::write(&bin, b"not markdown").unwrap();
        let err = read_memory_file(&root, &bin, None, None).unwrap_err();
        assert!(err.contains(".md"), "unexpected: {err}");
    }

    #[test]
    fn read_memory_file_rejects_oversize_md() {
        let tmp = tempfile::tempdir().unwrap();
        let root = MemoryRoot::open(tmp.path(), Path::new("/tmp/read-size-proj"));
        root.ensure_layout().unwrap();
        let path = root.global.topics.join("huge.md");
        let body = "x".repeat((MAX_MEMORY_READ_BYTES as usize) + 8);
        std::fs::write(&path, &body).unwrap();
        let err = read_memory_file(&root, &path, None, None).unwrap_err();
        assert!(err.contains("too large"), "unexpected: {err}");
    }

    #[test]
    fn read_memory_file_allows_md_under_root() {
        let tmp = tempfile::tempdir().unwrap();
        let root = MemoryRoot::open(tmp.path(), Path::new("/tmp/read-ok-proj"));
        root.ensure_layout().unwrap();
        let path = root.global.topics.join("ok.md");
        std::fs::write(&path, "## Hello\n\nworld\n").unwrap();
        let body = read_memory_file(&root, &path, None, None).unwrap();
        assert!(body.contains("world"));
    }
    /// `memory_get` 只读全局 + 当前工作区（和旧版平铺目录），别的项目的工作区笔记不给读。
    #[test]
    fn read_memory_file_refuses_another_workspace() {
        let tmp = tempfile::tempdir().unwrap();
        let a = MemoryRoot::open(tmp.path(), Path::new("/tmp/read-scope-a"));
        let b = MemoryRoot::open(tmp.path(), Path::new("/tmp/read-scope-b"));
        a.ensure_layout().unwrap();
        b.ensure_layout().unwrap();
        let theirs = a.workspace.topics.join("theirs.md");
        std::fs::write(&theirs, "## Theirs\n\nproject a only\n").unwrap();
        let err = read_memory_file(&b, &theirs, None, None).unwrap_err();
        assert!(err.contains("outside"), "unexpected: {err}");

        let shared = b.global.topics.join("shared.md");
        std::fs::write(&shared, "## Shared\n\nboth\n").unwrap();
        assert!(read_memory_file(&b, &shared, None, None)
            .unwrap()
            .contains("both"));
        // 旧版平铺在记忆根目录下的笔记照旧只读兼容。
        let legacy = b.home.join("legacy-note.md");
        std::fs::write(&legacy, "## Legacy\n\nflat\n").unwrap();
        assert!(read_memory_file(&b, &legacy, None, None)
            .unwrap()
            .contains("flat"));
    }
}
