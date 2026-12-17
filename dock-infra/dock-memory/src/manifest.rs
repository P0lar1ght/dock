//! Lean per-scope `MEMORY.md` index (title + relative path summaries).
//!
//! Generated after remember/flush/dream and on [`crate::layout::MemoryRoot::ensure_layout`].
//! Budget mirrors Grok `V2ManifestBudget` (8 KiB / 64 entries).
//! Indexes `topics/` + `observations/_inbox/` (plus flat `observations/*.md` read-compat).
//! Read-only for tools/model; shown by `memory_get` / `/memory`.

use std::io::Read;
use std::path::{Path, PathBuf};

use crate::layout::{MemoryRoot, MemoryScope, ScopePaths};

const MAX_MANIFEST_BYTES: usize = 8 * 1024;
const MAX_MANIFEST_ENTRIES: usize = 64;
const MAX_DESCRIPTION_BYTES: usize = 160;
const MAX_SOURCE_BYTES: u64 = 8 * 1024;
/// frontmatter 很长时摘要最多读到这里。
const MAX_FRONTMATTER_BYTES: u64 = 64 * 1024;

#[derive(Debug, Clone)]
pub struct Manifest {
    pub content: String,
    pub included_entries: usize,
}

/// Manifest size budget (Grok `V2ManifestBudget` without the v2 name).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ManifestBudget {
    pub max_bytes: usize,
    pub max_entries: usize,
    pub max_description_bytes: usize,
}

impl Default for ManifestBudget {
    fn default() -> Self {
        Self {
            max_bytes: MAX_MANIFEST_BYTES,
            max_entries: MAX_MANIFEST_ENTRIES,
            max_description_bytes: MAX_DESCRIPTION_BYTES,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum EntryKind {
    Topic,
    Observation,
}

#[derive(Debug, Clone)]
struct Entry {
    kind: EntryKind,
    relative_path: String,
    title: String,
    description: String,
    /// 摘要是 frontmatter 的 `description`（模型写的），不是正文第一行：收件箱里的也显示。
    described: bool,
    modified: Option<std::time::SystemTime>,
    /// frontmatter 里的类型 / 状态标签（`负向 · 已推翻`），默认值不标。
    labels: Option<String>,
    /// 文件名（不带 `.md`），`supersedes` 按它或标题对。
    stem: String,
    /// 这篇替代了哪几篇（frontmatter 的 `supersedes`）。
    supersedes: Vec<String>,
    /// 被哪篇替代了（算出来的）。
    superseded_by: Option<String>,
    /// 类型 / 状态（排序用）。
    meta_kind: crate::record::Kind,
    meta_status: crate::record::Status,
}

impl Entry {
    /// 索引放不下时谁先留：负向、认领在前；普通事实居中；被推翻、被替代的最后。
    fn rank(&self) -> u8 {
        use crate::record::{Kind, Status};
        if self.meta_status == Status::Refuted || self.superseded_by.is_some() {
            2
        } else if matches!(self.meta_kind, Kind::Negative | Kind::Claim) {
            0
        } else {
            1
        }
    }
}

/// Regenerate `MEMORY.md` for both global and workspace scopes.
pub fn refresh_all(root: &MemoryRoot) -> std::io::Result<()> {
    regenerate_scope(&root.global, MemoryScope::Global)?;
    regenerate_scope(&root.workspace, MemoryScope::Workspace)?;
    Ok(())
}

/// Rebuild one scope's `MEMORY.md` with an atomic replace.
///
/// 内容和盘上一样就不写：记忆开着时每一步都会刷新，每次都换文件会让文件监听白忙。
pub fn regenerate_scope(scope: &ScopePaths, which: MemoryScope) -> std::io::Result<Manifest> {
    let manifest = render_scope(&scope.root, which)?;
    let path = scope.root.join("MEMORY.md");
    let unchanged = std::fs::read(&path).is_ok_and(|old| old == manifest.content.as_bytes());
    if !unchanged {
        persist_replacing(&path, manifest.content.as_bytes())?;
    }
    Ok(manifest)
}

/// Path to a scope's generated index.
pub fn memory_md_path(scope: &ScopePaths) -> PathBuf {
    scope.root.join("MEMORY.md")
}

/// Read a scope's `MEMORY.md`, truncated to `max_chars` (char count).
/// Returns `(body, truncated)`. Missing file → `None`.
pub fn read_manifest_body(scope: &ScopePaths, max_chars: usize) -> Option<(String, bool)> {
    let path = memory_md_path(scope);
    let text = std::fs::read_to_string(&path).ok()?;
    let truncated = text.chars().count() > max_chars;
    let body: String = text.chars().take(max_chars).collect();
    Some((body, truncated))
}

fn render_scope(scope_dir: &Path, which: MemoryScope) -> std::io::Result<Manifest> {
    let mut entries = Vec::new();
    collect_entries(
        scope_dir,
        Path::new("topics"),
        EntryKind::Topic,
        &mut entries,
    )?;
    // Canonical inbox; also flat observations/*.md for read-compat pre-migrate.
    collect_entries(
        scope_dir,
        Path::new("observations/_inbox"),
        EntryKind::Observation,
        &mut entries,
    )?;
    collect_flat_observation_entries(scope_dir, &mut entries)?;
    mark_superseded(&mut entries);

    entries.sort_by(|left, right| {
        left.kind.cmp(&right.kind).then_with(|| match left.kind {
            EntryKind::Topic => left
                .rank()
                .cmp(&right.rank())
                .then_with(|| left.relative_path.cmp(&right.relative_path)),
            EntryKind::Observation => right
                .modified
                .cmp(&left.modified)
                .then_with(|| right.relative_path.cmp(&left.relative_path)),
        })
    });

    let heading = match which {
        MemoryScope::Global => "Global memory",
        MemoryScope::Workspace => "Workspace memory",
    };
    let header = format!(
        "# {heading}\n\n> Generated by Dock. Do not edit this file directly.\n> Paths are relative to `{}`.\n",
        sanitize_inline(&scope_dir.display().to_string())
    );

    if entries.is_empty() {
        let content = format!("{header}\nNo memory files have been recorded yet.\n");
        return Ok(Manifest {
            content: truncate_bytes(&content, MAX_MANIFEST_BYTES),
            included_entries: 0,
        });
    }

    let mut content = header;
    let mut current_kind = None;
    let mut included = 0;
    for entry in entries.into_iter().take(MAX_MANIFEST_ENTRIES) {
        let mut addition = String::new();
        if current_kind != Some(entry.kind) {
            addition.push_str(match entry.kind {
                EntryKind::Topic => "\n## Topics\n",
                EntryKind::Observation => "\n## Pending observations\n",
            });
        }
        addition.push_str("\n- **");
        addition.push_str(&entry.title);
        addition.push_str("**");
        if let Some(labels) = &entry.labels {
            addition.push_str(" `");
            addition.push_str(labels);
            addition.push('`');
        }
        if let Some(by) = &entry.superseded_by {
            addition.push_str(" （已被 ");
            addition.push_str(&sanitize_inline(by));
            addition.push_str(" 替代）");
        }
        if (entry.kind == EntryKind::Topic || entry.described) && !entry.description.is_empty() {
            addition.push_str(" — ");
            addition.push_str(&entry.description);
        }
        addition.push_str(" (`");
        addition.push_str(&entry.relative_path);
        addition.push_str("`)\n");
        if content.len().saturating_add(addition.len()) > MAX_MANIFEST_BYTES {
            if entry.kind == EntryKind::Observation {
                break;
            }
            continue;
        }
        content.push_str(&addition);
        current_kind = Some(entry.kind);
        included += 1;
    }

    Ok(Manifest {
        content,
        included_entries: included,
    })
}

/// 按 frontmatter 的 `supersedes` 标出被替代的条目（同一个范围里按文件名对，不分大小写）。
fn mark_superseded(entries: &mut [Entry]) {
    let mut by: std::collections::HashMap<String, String> = std::collections::HashMap::new();
    for entry in entries.iter() {
        for name in &entry.supersedes {
            by.entry(name.to_lowercase())
                .or_insert_with(|| entry.stem.clone());
        }
    }
    if by.is_empty() {
        return;
    }
    for entry in entries.iter_mut() {
        // 只按文件名对（和检索一致；`supersedes` 写链接、路径都取文件名）。
        let hit = by
            .get(&entry.stem.to_lowercase())
            .filter(|winner| **winner != entry.stem);
        entry.superseded_by = hit.cloned();
    }
}

fn collect_entries(
    scope_dir: &Path,
    relative_dir: &Path,
    kind: EntryKind,
    entries: &mut Vec<Entry>,
) -> std::io::Result<()> {
    let directory = scope_dir.join(relative_dir);
    let read_dir = match std::fs::read_dir(&directory) {
        Ok(rd) => rd,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    let mut candidates = Vec::new();
    for entry in read_dir.flatten() {
        let path = entry.path();
        if path.is_dir() {
            // Nested folders under observations/ (e.g. archive) — skip non-md trees lightly.
            if kind == EntryKind::Observation {
                continue;
            }
            continue;
        }
        if path.extension().and_then(|e| e.to_str()) != Some("md") {
            continue;
        }
        let relative = match path.strip_prefix(scope_dir) {
            Ok(rel) => rel.to_string_lossy().replace('\\', "/"),
            Err(_) => continue,
        };
        let modified = entry.metadata().and_then(|m| m.modified()).ok();
        candidates.push((relative, path, modified));
    }
    candidates.sort_by(|a, b| a.0.cmp(&b.0));
    for (relative_path, path, modified) in candidates {
        let stem = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("memory")
            .to_owned();
        let (title, description, meta) = summarize_file(&path)
            .unwrap_or_else(|_| (stem.clone(), String::new(), Default::default()));
        entries.push(Entry {
            kind,
            relative_path: sanitize_inline(&relative_path),
            title: sanitize_inline(&truncate_chars(&title, MAX_DESCRIPTION_BYTES)),
            described: meta.description.is_some(),
            description: sanitize_inline(&description),
            modified,
            labels: meta.labels(),
            stem,
            supersedes: meta.supersedes,
            superseded_by: None,
            meta_kind: meta.kind,
            meta_status: meta.status,
        });
    }
    Ok(())
}

/// Immediate `.md` children of `observations/` (not `_inbox` / archive / nested).
fn collect_flat_observation_entries(
    scope_dir: &Path,
    entries: &mut Vec<Entry>,
) -> std::io::Result<()> {
    let directory = scope_dir.join("observations");
    let read_dir = match std::fs::read_dir(&directory) {
        Ok(rd) => rd,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    let mut candidates = Vec::new();
    for entry in read_dir.flatten() {
        let path = entry.path();
        if path.is_dir() {
            continue;
        }
        if path.extension().and_then(|e| e.to_str()) != Some("md") {
            continue;
        }
        let relative = match path.strip_prefix(scope_dir) {
            Ok(rel) => rel.to_string_lossy().replace('\\', "/"),
            Err(_) => continue,
        };
        // Skip if already listed via _inbox (same basename after migrate race).
        if entries
            .iter()
            .any(|e| e.relative_path == relative.replace('\\', "/"))
        {
            continue;
        }
        let modified = entry.metadata().and_then(|m| m.modified()).ok();
        candidates.push((relative, path, modified));
    }
    candidates.sort_by(|a, b| a.0.cmp(&b.0));
    for (relative_path, path, modified) in candidates {
        let stem = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("memory")
            .to_owned();
        let (title, description, meta) = summarize_file(&path)
            .unwrap_or_else(|_| (stem.clone(), String::new(), Default::default()));
        entries.push(Entry {
            kind: EntryKind::Observation,
            relative_path: sanitize_inline(&relative_path),
            title: sanitize_inline(&truncate_chars(&title, MAX_DESCRIPTION_BYTES)),
            described: meta.description.is_some(),
            description: sanitize_inline(&description),
            modified,
            labels: meta.labels(),
            stem,
            supersedes: meta.supersedes,
            superseded_by: None,
            meta_kind: meta.kind,
            meta_status: meta.status,
        });
    }
    Ok(())
}

/// 一篇笔记的标题、摘要和 frontmatter 字段。标题、摘要取 frontmatter 之后的正文。
fn summarize_file(path: &Path) -> std::io::Result<(String, String, crate::record::NoteMeta)> {
    let mut file = std::fs::File::open(path)?;
    let mut bytes = Vec::new();
    std::io::Read::by_ref(&mut file)
        .take(MAX_SOURCE_BYTES)
        .read_to_end(&mut bytes)?;
    let mut text = String::from_utf8_lossy(&bytes).into_owned();
    // frontmatter 比读取上限还长：读到的这截里没有收尾，多读一些再认（最多 64 KiB）。
    if crate::record::has_unclosed_frontmatter(&text) && bytes.len() as u64 == MAX_SOURCE_BYTES {
        let mut more = Vec::new();
        std::fs::File::open(path)?
            .take(MAX_FRONTMATTER_BYTES)
            .read_to_end(&mut more)?;
        text = String::from_utf8_lossy(&more).into_owned();
    }
    let parsed = crate::record::parse_note(&text);
    let mut title = None;
    let mut description = None;
    for line in parsed.body.lines().map(str::trim).filter(|l| !l.is_empty()) {
        if title.is_none() && line.starts_with('#') {
            let heading = line.trim_start_matches('#').trim();
            if !heading.is_empty() {
                title = Some(heading.to_owned());
            }
            continue;
        }
        if description.is_none()
            && !line.starts_with('#')
            && !line.starts_with("<!--")
            && !line.starts_with('>')
        {
            description = Some(truncate_chars(line, MAX_DESCRIPTION_BYTES));
        }
        if title.is_some() && description.is_some() {
            break;
        }
    }
    let fallback = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("memory")
        .to_owned();
    // 模型写了 `description` 就用它，没写退回正文第一行。
    let description = parsed
        .meta
        .description
        .as_deref()
        .map(|d| truncate_chars(d, MAX_DESCRIPTION_BYTES))
        .or(description);
    Ok((
        title.unwrap_or(fallback),
        description.unwrap_or_default(),
        parsed.meta,
    ))
}

fn sanitize_inline(value: &str) -> String {
    value
        .chars()
        .map(|c| match c {
            '\n' | '\r' => ' ',
            '`' => '\'',
            _ => c,
        })
        .collect()
}

fn truncate_chars(s: &str, max: usize) -> String {
    let mut out: String = s.chars().take(max).collect();
    if s.chars().count() > max {
        out.push('…');
    }
    out
}

fn truncate_bytes(s: &str, max: usize) -> String {
    if s.len() <= max {
        return s.to_owned();
    }
    let mut end = max;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    let mut out = s[..end].to_owned();
    out.push('…');
    out
}

fn persist_replacing(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let mut tmp = tempfile::Builder::new()
        .prefix(".memory-md-")
        .suffix(".tmp")
        .tempfile_in(path.parent().unwrap_or_else(|| Path::new(".")))?;
    use std::io::Write;
    tmp.write_all(bytes)?;
    tmp.as_file().sync_all()?;
    tmp.persist(path).map_err(|e| e.error)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::MemoryRoot;

    #[test]
    fn refresh_writes_index_with_topics() {
        let tmp = tempfile::tempdir().unwrap();
        let root = MemoryRoot::open(tmp.path(), Path::new("/tmp/manifest-proj"));
        root.ensure_layout().unwrap();
        std::fs::write(
            root.workspace.topics.join("ownership.md"),
            "# Ownership\n\nPrefer explicit ownership transfer.\n",
        )
        .unwrap();
        refresh_all(&root).unwrap();
        let md = std::fs::read_to_string(root.workspace.root.join("MEMORY.md")).unwrap();
        assert!(md.contains("Workspace memory"));
        assert!(md.contains("Ownership"));
        assert!(md.contains("topics/ownership.md"));
        let global = std::fs::read_to_string(root.global.root.join("MEMORY.md")).unwrap();
        assert!(global.contains("No memory files"));
    }
    /// 内容没变就不重写：记忆开着时每一步都会刷新索引，每次都换文件会让 watcher 白忙。
    #[cfg(unix)]
    #[test]
    fn regenerate_leaves_an_unchanged_index_alone() {
        use std::os::unix::fs::MetadataExt;
        let tmp = tempfile::tempdir().unwrap();
        let root = MemoryRoot::open(tmp.path(), Path::new("/tmp/manifest-same"));
        root.ensure_layout().unwrap();
        std::fs::write(root.global.topics.join("a.md"), "# A\n\nbody\n").unwrap();
        regenerate_scope(&root.global, MemoryScope::Global).unwrap();
        let path = memory_md_path(&root.global);
        let before = std::fs::metadata(&path).unwrap().ino();
        regenerate_scope(&root.global, MemoryScope::Global).unwrap();
        assert_eq!(
            std::fs::metadata(&path).unwrap().ino(),
            before,
            "没变也重写了"
        );
        std::fs::write(root.global.topics.join("b.md"), "# B\n\nbody\n").unwrap();
        regenerate_scope(&root.global, MemoryScope::Global).unwrap();
        assert!(std::fs::read_to_string(&path).unwrap().contains("b.md"));
    }

    /// 带 frontmatter 的笔记：标题和摘要取正文的，条目上标出类型 / 状态；
    /// 被别的笔记 `supersedes` 的标「已被替代」。
    #[test]
    fn entries_show_labels_and_superseded_notes() {
        let tmp = tempfile::tempdir().unwrap();
        let root = MemoryRoot::open(tmp.path(), Path::new("/tmp/manifest-labels"));
        root.ensure_layout().unwrap();
        let topics = &root.workspace.topics;
        std::fs::write(
            topics.join("login-sqli.md"),
            "---\nkind: negative\nstatus: refuted\nanchor: /api/login\n---\n# 登录注入不成立\n\nusername 走了参数化。\n",
        )
        .unwrap();
        std::fs::write(topics.join("old-deploy.md"), "# 旧部署流程\n\n手动 scp。\n").unwrap();
        std::fs::write(
            topics.join("deploy.md"),
            "---\nsupersedes: \"[[old-deploy]]\"\n---\n# 部署流程\n\n走流水线。\n",
        )
        .unwrap();
        let manifest = regenerate_scope(&root.workspace, MemoryScope::Workspace).unwrap();
        let text = manifest.content;
        let line = |needle: &str| {
            text.lines()
                .find(|l| l.contains(needle))
                .unwrap_or_else(|| panic!("没有 {needle}：{text}"))
                .to_string()
        };
        let sqli = line("登录注入不成立");
        assert!(sqli.contains("负向 · 已推翻"), "{sqli}");
        assert!(sqli.contains("username 走了参数化"), "摘要取正文：{sqli}");
        assert!(
            !text.contains("kind: negative"),
            "frontmatter 进了摘要：{text}"
        );
        assert!(line("旧部署流程").contains("已被 deploy 替代"), "{text}");
        assert!(!line("**部署流程**").contains("替代"), "{text}");
    }

    /// 写了 `description` 的笔记：摘要用它，不用正文第一行；收件箱里的观察写了也显示
    /// （没写的观察照旧只列标题）。
    #[test]
    fn entries_prefer_the_written_description() {
        let tmp = tempfile::tempdir().unwrap();
        let root = MemoryRoot::open(tmp.path(), Path::new("/tmp/manifest-description"));
        root.ensure_layout().unwrap();
        std::fs::write(
            root.workspace.topics.join("deploy.md"),
            "---\ndescription: 部署只走流水线\nsessions: [s1]\n---\n# 部署流程\n\n第一行正文\n",
        )
        .unwrap();
        std::fs::write(
            root.workspace.inbox.join("obs-a.md"),
            "---\ndescription: 收件箱里的说明\n---\n# 观察 A\n\n正文 A\n",
        )
        .unwrap();
        std::fs::write(
            root.workspace.inbox.join("obs-b.md"),
            "# 观察 B\n\n正文 B\n",
        )
        .unwrap();
        let text = regenerate_scope(&root.workspace, MemoryScope::Workspace)
            .unwrap()
            .content;
        assert!(text.contains("**部署流程** — 部署只走流水线"), "{text}");
        assert!(!text.contains("第一行正文"), "{text}");
        assert!(text.contains("**观察 A** — 收件箱里的说明"), "{text}");
        assert!(!text.contains("正文 B"), "{text}");
        assert!(!text.contains("sessions"), "{text}");
    }

    /// 索引放不下时先保住负向 / 认领：它们排在前面，被推翻、被替代的排在最后。
    /// 以前按文件名排，名字靠后的负向笔记会被挤掉，别的代理就看不到这条死路。
    #[test]
    fn negative_and_claim_entries_survive_an_overflowing_index() {
        let tmp = tempfile::tempdir().unwrap();
        let root = MemoryRoot::open(tmp.path(), Path::new("/tmp/manifest-priority"));
        root.ensure_layout().unwrap();
        let topics = &root.workspace.topics;
        for i in 0..66 {
            std::fs::write(
                topics.join(format!("a-fact-{i:02}.md")),
                format!("# 事实 {i}\n\n内容\n"),
            )
            .unwrap();
        }
        for i in 0..3 {
            std::fs::write(
                topics.join(format!("z-dead-end-{i}.md")),
                format!("---\nkind: negative\nanchor: /api/{i}\n---\n# 死路 {i}\n\n不行\n"),
            )
            .unwrap();
        }
        std::fs::write(
            topics.join("z-claim.md"),
            "---\nkind: claim\n---\n# 甲在打 /upload\n\n别重复\n",
        )
        .unwrap();
        std::fs::write(
            topics.join("b-refuted.md"),
            "---\nstatus: refuted\n---\n# 被推翻的猜测\n\n不成立\n",
        )
        .unwrap();
        let text = regenerate_scope(&root.workspace, MemoryScope::Workspace)
            .unwrap()
            .content;
        for i in 0..3 {
            assert!(text.contains(&format!("死路 {i}")), "负向笔记被挤掉了");
        }
        assert!(text.contains("甲在打 /upload"), "认领被挤掉了");
        assert!(
            !text.contains("被推翻的猜测"),
            "被推翻的该排在最后、先被挤掉"
        );
    }
    /// frontmatter 比读取上限（8 KiB）还长时也认得出来，不把 `---` 当标题。
    #[test]
    fn a_long_frontmatter_is_still_recognized() {
        let tmp = tempfile::tempdir().unwrap();
        let root = MemoryRoot::open(tmp.path(), Path::new("/tmp/manifest-long-front"));
        root.ensure_layout().unwrap();
        let padding = format!("note: \"{}\"\n", "x".repeat(9_000));
        std::fs::write(
            root.workspace.topics.join("long.md"),
            format!("---\nkind: negative\n{padding}---\n# 真标题\n\n正文\n"),
        )
        .unwrap();
        let text = regenerate_scope(&root.workspace, MemoryScope::Workspace)
            .unwrap()
            .content;
        assert!(text.contains("**真标题** `负向`"), "{text}");
    }
}
