//! Manual dream: consolidate observations into topic markdown (LLM-driven).

use std::path::Path;

use dock_base::config::MemoryDreamConfig;

use crate::text_utils::{has_markdown_headers, is_no_reply};

/// Whether auto-dream may run (manual `/dream` always allowed when memory+dream enabled).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DreamEligibility {
    Ready,
    TooSoon { hours_since: u64, min_hours: u64 },
    NotEnoughSessions { sessions: u64, min_sessions: u64 },
}

pub fn auto_dream_eligibility(
    hours_since_last: Option<u64>,
    sessions_since_last: u64,
    config: &MemoryDreamConfig,
) -> DreamEligibility {
    if !config.enabled {
        return DreamEligibility::TooSoon {
            hours_since: 0,
            min_hours: config.min_hours,
        };
    }
    if let Some(h) = hours_since_last {
        if h < config.min_hours {
            return DreamEligibility::TooSoon {
                hours_since: h,
                min_hours: config.min_hours,
            };
        }
    }
    if sessions_since_last < config.min_sessions {
        return DreamEligibility::NotEnoughSessions {
            sessions: sessions_since_last,
            min_sessions: config.min_sessions,
        };
    }
    DreamEligibility::Ready
}

pub const DREAM_SYSTEM_PROMPT: &str = "\
You are performing a dream — a reflective pass over memory files. \
Synthesize recent observations into durable, well-organized topic notes \
so future sessions orient quickly.

You will receive observation files (and optionally existing topics). Your job:

1. **Merge** related information into coherent topic summaries
2. **Resolve** contradictions — if a recent observation disproves an older fact, keep only the current truth
3. **Convert** relative dates to absolute dates when possible
4. **Discard** ephemeral details (greetings, tool noise, message counts, current state)
5. **Preserve** decisions, rationale, architecture, preferences, and problem/solution pairs
6. **Link** related topics — notes reference each other with `[[name]]` wikilinks. \
Keep every `[[...]]` link that appears in the input exactly as written, and where one \
of your topics depends on another, link to it as `[[the other topic's exact header text]]`
7. **Keep note types** — topics and observations may start with a frontmatter block \
(`---` … `---`). Carry it over: a dead end (`kind: negative`) stays a dead end with its \
`anchor`, its conditions and when to retry; never fold it into a positive topic. A claim \
(`kind: claim`, someone in the middle of a piece of work) stays a claim. One topic has one kind: \
rules, decisions and techniques go in ordinary topics, never inside a dead end or a claim — a \
claim is dropped once the work is done and would take them with it. If an observation \
disproves a topic, set the topic's `status: refuted` (or rewrite it as the current truth); if \
it confirms it, `status: confirmed`. Claims have no status.

Respond with a single markdown document. Use ## headers to separate topics. \
Each topic should be self-contained and useful to a future session. \
Give every topic a frontmatter block right after its ## header, exactly like this:

## Login SQL injection does not work
---
description: SQL injection on /api/login was tried and failed
kind: negative
anchor: /api/login
---
username goes through a parameterized query; worth retrying only if the query builder changes.

- `description` — one sentence saying what the topic is about; always write it.
- `kind` — leave it out for a new ordinary fact; `negative` for a dead end; `claim` for who is doing what. \
Keys you leave out of an existing topic keep their values, so to turn an existing dead end or \
claim into an ordinary fact (it turned out to work, the work is done) write `kind: fact`, and \
`status: open` to drop a status.
- `anchor` — the path, path:line, URL, command prefix or error signature the topic is about; \
always write it for `kind: negative`.
- `status` — `confirmed` or `refuted`, when the observations settle it; not for claims.
- `supersedes` — the file name of a note this topic replaces.
- Never write `sessions` or `modified`; Dock records them. Keys you leave out of an existing \
topic keep their current values.

If the observations contain nothing worth persisting, respond with NO_REPLY.";

const MAX_DREAM_INPUT_CHARS: usize = 32_000;

#[derive(Debug)]
pub struct DreamMessage {
    pub content: String,
    pub observation_paths: Vec<std::path::PathBuf>,
    /// 已有、但这次放不下没给模型看的主题：写回时不能被它按标题整篇覆盖
    /// （传给 [`write_topics_from_dream`] 的 `protected`）。
    pub unseen_topics: Vec<std::path::PathBuf>,
    /// 这次给了的观察是哪些会话记下的（frontmatter 的 `sessions`，去重保序）：dream 分不清
    /// 哪一节出自哪篇观察，写出的主题都记这一批的（传给 [`write_topics_from_dream`]）。
    pub observation_sessions: Vec<String>,
}

#[derive(Debug)]
pub struct DreamResult {
    pub status: DreamStatus,
}

#[derive(Debug, PartialEq, Eq)]
pub enum DreamStatus {
    Completed { chars_written: usize },
    NothingToConsolidate,
    Failed(String),
}

/// 已有主题最多占多少输入（字符）：只整篇给，放不下的整篇不给（列在 `unseen_topics`）。
const MAX_DREAM_TOPIC_CHARS: usize = MAX_DREAM_INPUT_CHARS / 2;

/// 一个范围的 dream 输入：收件箱（含旧版平铺）里的观察 + 已有主题。
///
/// - 没有观察就是 `None`：只有主题时没什么可整理的，不必花一次调用。
/// - 已有主题按最近改过的先给，**只整篇给**，放不下的整篇不给，标题列给模型
///   并记进 [`DreamMessage::unseen_topics`]：以前截成半截塞进去，模型据半截整篇重写，后半截就丢了。
/// - 观察整篇给，攒到 [`MAX_DREAM_INPUT_CHARS`] 为止，剩下的留到下一次。
pub fn build_dream_message(scope: &crate::layout::ScopePaths) -> Option<DreamMessage> {
    let mut observations = list_md_files(&scope.inbox);
    observations.sort();
    let mut flat: Vec<_> = std::fs::read_dir(&scope.observations)
        .map(|entries| {
            entries
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.is_file() && p.extension().and_then(|e| e.to_str()) == Some("md"))
                .collect()
        })
        .unwrap_or_default();
    flat.sort();
    observations.extend(flat);
    let observations: Vec<(std::path::PathBuf, String)> = observations
        .into_iter()
        .filter_map(|p| {
            let text = std::fs::read_to_string(&p).ok()?;
            (!text.trim().is_empty()).then_some((p, text))
        })
        .collect();
    if observations.is_empty() {
        return None;
    }

    let mut topics: Vec<(std::path::PathBuf, String, Option<std::time::SystemTime>)> =
        std::fs::read_dir(&scope.topics)
            .map(|entries| {
                entries
                    .flatten()
                    .map(|e| e.path())
                    .filter(|p| p.is_file() && p.extension().and_then(|e| e.to_str()) == Some("md"))
                    .filter_map(|p| {
                        let text = std::fs::read_to_string(&p).ok()?;
                        let modified = std::fs::metadata(&p).and_then(|m| m.modified()).ok();
                        Some((p, text, modified))
                    })
                    .collect()
            })
            .unwrap_or_default();
    topics.sort_by(|a, b| b.2.cmp(&a.2).then_with(|| a.0.cmp(&b.0)));

    let mut buf = String::new();
    let mut shown = 0usize;
    let mut unseen = Vec::new();
    for (path, text, _) in topics {
        let text = text.trim();
        if text.is_empty() {
            continue;
        }
        let size = text.chars().count();
        if shown + size > MAX_DREAM_TOPIC_CHARS {
            // 没有标题行的用文件名：模型得知道有这篇，不然可能写出重复的新节。
            let label = heading_title(text).unwrap_or_else(|| {
                path.file_stem()
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_default()
            });
            unseen.push((path, label));
            continue;
        }
        if buf.is_empty() {
            buf.push_str("--- Existing Topics (merge) ---\n\n");
        } else {
            buf.push_str("\n\n");
        }
        buf.push_str(text);
        shown += size;
    }
    let unseen_titles: Vec<&str> = unseen
        .iter()
        .map(|(_, t)| t.as_str())
        .filter(|t| !t.is_empty())
        .collect();
    if !unseen_titles.is_empty() {
        buf.push_str(
            "\n\n--- Existing topics not shown (too long to include; do NOT write sections with these titles) ---\n",
        );
        for title in unseen_titles {
            buf.push_str(&format!("- {title}\n"));
        }
    }

    let mut used = Vec::new();
    let mut sessions: Vec<String> = Vec::new();
    for (path, content) in observations {
        if buf.chars().count() >= MAX_DREAM_INPUT_CHARS {
            break;
        }
        if !buf.is_empty() {
            buf.push_str("\n\n");
        }
        buf.push_str("--- Observation: ");
        buf.push_str(&path.display().to_string());
        buf.push_str(" ---\n\n");
        buf.push_str(&content);
        for id in crate::record::parse_note(&content).meta.sessions {
            if !sessions.contains(&id) {
                sessions.push(id);
            }
        }
        used.push(path);
    }
    Some(DreamMessage {
        content: buf,
        observation_paths: used,
        unseen_topics: unseen.into_iter().map(|(p, _)| p).collect(),
        observation_sessions: sessions,
    })
}

pub fn process_dream_response(response: &str) -> DreamStatus {
    let trimmed = response.trim();
    if trimmed.is_empty() || is_no_reply(trimmed) {
        return DreamStatus::NothingToConsolidate;
    }
    if !has_markdown_headers(trimmed) {
        return DreamStatus::Failed("dream 响应缺少 markdown 结构（无 ## 标题）".into());
    }
    DreamStatus::Completed {
        chars_written: trimmed.len(),
    }
}

/// 把 dream 输出的 markdown 按节写成 `scope.topics/` 下的主题文件，返回真正写了盘的有几节。
///
/// - 先按标题认已有主题（[`heading_title`]，不分大小写）：认得出就更新那个文件，
///   文件名不必是标题的 slug。
/// - 认不出就用 slug 起新文件名；和已有文件（别的标题）或这一批里别的节重名时加序号，
///   不覆盖别人（「ChatGPT 订阅通道」「ChatGPT 额度」都会 slug 成 `chatgpt`）。
/// - 覆盖已有主题之前，旧版存进 `scope.archive/`；内容没变不动。写入是原子替换。
/// - `protected` 里的主题（模型这次没整篇看过的）不覆盖，同标题的节另起文件名。
/// - 节开头模型写的 frontmatter（类型、状态、锚点、说明、替代，见
///   [`crate::record::section_frontmatter`]）写进主题；更新已有主题时只换模型写了的键，
///   没写的（`tags`、来源会话……）留着。不合格的 frontmatter 不用，原样留在正文里。
pub fn write_topics_from_dream(
    scope: &crate::layout::ScopePaths,
    content: &str,
    protected: &[std::path::PathBuf],
    sessions: &[String],
) -> std::io::Result<usize> {
    let topics_dir = &scope.topics;
    let now = crate::record::now_stamp();
    // 盖上这一批观察的来源会话和写盘时间；frontmatter 写坏了的就不盖（原样写）。
    let stamp = |text: &str| {
        crate::record::stamp(text, sessions, None, &now).unwrap_or_else(|| text.to_string())
    };
    std::fs::create_dir_all(topics_dir)?;
    let mut by_title = existing_topic_titles(topics_dir);
    // 模型没整篇看过的主题（[`DreamMessage::unseen_topics`]）当成已占用：同标题的节另起文件名。
    let mut claimed: std::collections::HashSet<std::path::PathBuf> =
        protected.iter().cloned().collect();
    let mut written = 0usize;
    for (title, body) in split_topics(content) {
        let key = title_key(&title);
        let path = match by_title.get(&key).filter(|p| !claimed.contains(*p)) {
            Some(existing) => existing.clone(),
            None => {
                let slug = crate::slug::slugify(&title, 48);
                // 标题里没有 ASCII 字母数字（纯中文）时上面是空串：换成保留原文字的文件名，
                // 不然这一节就被丢了，而它的来源观察随后会被归档。
                let slug = if slug.is_empty() {
                    crate::slug::note_stem(&title, 48)
                } else {
                    slug
                };
                if slug.is_empty() {
                    continue;
                }
                free_topic_path(topics_dir, &slug, &claimed)
            }
        };
        let (front, body) = crate::record::section_frontmatter(&body);
        let fresh = format!("# {title}\n\n{}\n", body.trim());
        match std::fs::read_to_string(&path) {
            Ok(old) if with_frontmatter(&old, front.as_deref(), &fresh) == old => {}
            Ok(old) => {
                let file = stamp(&with_frontmatter(&old, front.as_deref(), &fresh));
                std::fs::create_dir_all(&scope.archive)?;
                let name = path.file_name().unwrap_or_default();
                let backup = crate::access::unique_archive_path(&scope.archive, name);
                std::fs::write(backup, old)?;
                write_atomic(&path, &file)?;
                written += 1;
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let file = match &front {
                    Some(front) => format!("---\n{front}---\n{fresh}"),
                    None => fresh,
                };
                write_atomic(&path, &stamp(&file))?;
                written += 1;
            }
            // 读不出来（不是 UTF-8、没权限）就不碰它：存不了档，覆盖了就找不回来。
            Err(e) => return Err(e),
        }
        by_title.insert(key, path.clone());
        claimed.insert(path);
    }
    Ok(written)
}

/// 更新已有主题：新正文前面接上 frontmatter——旧文件的，叠上模型这次写的键
/// （[`crate::record::merge_frontmatter`]）。模型没写、或叠不上，就原样用旧的。
fn with_frontmatter(old: &str, front: Option<&str>, fresh: &str) -> String {
    let old_front = crate::record::split_frontmatter(old).0;
    match front.and_then(|front| crate::record::merge_frontmatter(old_front, front)) {
        Some(merged) => format!("---\n{merged}---\n{fresh}"),
        None => keep_frontmatter(old, fresh),
    }
}

/// 新正文前面接上旧文件的 frontmatter（旧文件没有就原样）。
fn keep_frontmatter(old: &str, fresh: &str) -> String {
    match crate::record::split_frontmatter(old) {
        (Some(front), _) => format!("---\n{front}---\n{fresh}"),
        (None, _) => fresh.to_string(),
    }
}

fn title_key(title: &str) -> String {
    title.trim().to_lowercase()
}

/// 笔记的标题：跳过开头的 frontmatter（`---` 包起来的一段），第一个非空行是
/// `# 标题` 或 `## 标题` 才算。手写的主题两种都有。
pub(crate) fn heading_title(text: &str) -> Option<String> {
    let mut lines = text
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .peekable();
    if lines.peek() == Some(&"---") {
        lines.next();
        for line in lines.by_ref() {
            if line == "---" {
                break;
            }
        }
    }
    let first = lines.next()?;
    first
        .strip_prefix("# ")
        .or_else(|| first.strip_prefix("## "))
        .map(|t| t.trim().to_string())
        .filter(|t| !t.is_empty())
}

/// `topics/` 下各主题文件的标题（[`heading_title`]）→ 文件。
fn existing_topic_titles(
    topics_dir: &Path,
) -> std::collections::HashMap<String, std::path::PathBuf> {
    let mut out = std::collections::HashMap::new();
    let Ok(entries) = std::fs::read_dir(topics_dir) else {
        return out;
    };
    let mut paths: Vec<_> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_file() && p.extension().and_then(|e| e.to_str()) == Some("md"))
        .collect();
    paths.sort();
    for path in paths {
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        if let Some(title) = heading_title(&text) {
            out.entry(title_key(&title)).or_insert(path);
        }
    }
    out
}

/// `<slug>.md`，被占了（盘上已有、或这一批已经用了）就 `<slug>-2.md`、`-3`……
fn free_topic_path(
    topics_dir: &Path,
    slug: &str,
    claimed: &std::collections::HashSet<std::path::PathBuf>,
) -> std::path::PathBuf {
    let taken = |p: &std::path::PathBuf| p.exists() || claimed.contains(p);
    let first = topics_dir.join(format!("{slug}.md"));
    if !taken(&first) {
        return first;
    }
    (2..)
        .map(|n| topics_dir.join(format!("{slug}-{n}.md")))
        .find(|p| !taken(p))
        .unwrap_or(first)
}

fn write_atomic(path: &Path, text: &str) -> std::io::Result<()> {
    use std::io::Write;
    let dir = path.parent().unwrap_or_else(|| Path::new("."));
    let mut tmp = tempfile::Builder::new()
        .prefix(".topic-")
        .suffix(".tmp")
        .tempfile_in(dir)?;
    tmp.write_all(text.as_bytes())?;
    tmp.as_file().sync_all()?;
    tmp.persist(path).map_err(|e| e.error)?;
    Ok(())
}

fn split_topics(content: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut title = String::from("notes");
    let mut body = String::new();
    for line in content.lines() {
        if let Some(rest) = line.strip_prefix("## ") {
            if !body.trim().is_empty() || title != "notes" {
                out.push((title, body.trim().to_string()));
            }
            title = rest.trim().to_string();
            body.clear();
        } else if let Some(rest) = line.strip_prefix("# ") {
            if !body.trim().is_empty() {
                out.push((title, body.trim().to_string()));
            }
            title = rest.trim().to_string();
            body.clear();
        } else {
            body.push_str(line);
            body.push('\n');
        }
    }
    if !body.trim().is_empty() {
        out.push((title, body.trim().to_string()));
    }
    out
}

fn list_md_files(dir: &Path) -> Vec<std::path::PathBuf> {
    let mut out = Vec::new();
    let Ok(entries) = std::fs::read_dir(dir) else {
        return out;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            out.extend(list_md_files(&path));
        } else if path.extension().and_then(|e| e.to_str()) == Some("md") {
            out.push(path);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn build_message_reads_observations() {
        let tmp = tempfile::tempdir().unwrap();
        let scope = crate::layout::ScopePaths::from_root(tmp.path().to_path_buf());
        std::fs::create_dir_all(&scope.inbox).unwrap();
        std::fs::write(scope.inbox.join("a.md"), "## Note\nhello dream").unwrap();
        std::fs::write(scope.observations.join("flat.md"), "## Flat\nold layout").unwrap();
        let msg = build_dream_message(&scope).unwrap();
        assert!(msg.content.contains("hello dream"));
        assert!(msg.content.contains("old layout"));
        assert_eq!(msg.observation_paths.len(), 2);
    }

    /// 只有主题、没有观察时不整理（以前照样把主题整篇送去重写一遍）。
    #[test]
    fn no_observations_means_nothing_to_dream() {
        let tmp = tempfile::tempdir().unwrap();
        let scope = crate::layout::ScopePaths::from_root(tmp.path().to_path_buf());
        std::fs::create_dir_all(&scope.topics).unwrap();
        std::fs::write(scope.topics.join("t.md"), "# T\n\nbody\n").unwrap();
        assert!(build_dream_message(&scope).is_none());
    }

    /// 已有主题只整篇给：放不下的不截半截，列成「没给你看的」并记进 `unseen_topics`；
    /// 写回时它们受保护，同标题的节另起文件名。
    #[test]
    fn topics_that_do_not_fit_are_listed_and_protected() {
        let tmp = tempfile::tempdir().unwrap();
        let scope = crate::layout::ScopePaths::from_root(tmp.path().to_path_buf());
        std::fs::create_dir_all(&scope.topics).unwrap();
        std::fs::create_dir_all(&scope.inbox).unwrap();
        let body = "x".repeat(MAX_DREAM_TOPIC_CHARS - 100);
        std::fs::write(
            scope.topics.join("big.md"),
            format!("# Big\n\n{body}\nEND-BIG\n"),
        )
        .unwrap();
        std::fs::write(
            scope.topics.join("other.md"),
            format!("# Other\n\n{body}\nEND-OTHER\n"),
        )
        .unwrap();
        std::fs::write(scope.inbox.join("o.md"), "## Obs\nnew fact").unwrap();
        let msg = build_dream_message(&scope).unwrap();
        assert_eq!(msg.unseen_topics.len(), 1, "{:?}", msg.unseen_topics);
        let unseen = msg.unseen_topics.first().unwrap().clone();
        let unseen_end = if unseen.ends_with("big.md") {
            "END-BIG"
        } else {
            "END-OTHER"
        };
        let seen_end = if unseen_end == "END-BIG" {
            "END-OTHER"
        } else {
            "END-BIG"
        };
        assert!(msg.content.contains(seen_end), "看得到的那篇要整篇给");
        assert!(!msg.content.contains(unseen_end));
        assert!(msg
            .content
            .contains("do NOT write sections with these titles"));

        let title = if unseen.ends_with("big.md") {
            "Big"
        } else {
            "Other"
        };
        let before = std::fs::read_to_string(&unseen).unwrap();
        write_topics_from_dream(
            &scope,
            &format!("## {title}\nshort\n"),
            &msg.unseen_topics,
            &[],
        )
        .unwrap();
        assert_eq!(
            std::fs::read_to_string(&unseen).unwrap(),
            before,
            "受保护的主题被覆盖了"
        );
    }

    #[test]
    fn process_dream_accepts() {
        assert!(matches!(
            process_dream_response("## Topic\nbody"),
            DreamStatus::Completed { .. }
        ));
        assert_eq!(
            process_dream_response("NO_REPLY"),
            DreamStatus::NothingToConsolidate
        );
    }

    #[test]
    fn write_topics_splits() {
        let tmp = tempfile::tempdir().unwrap();
        let scope = crate::layout::ScopePaths::from_root(tmp.path().to_path_buf());
        let n = dream(&scope, "## Auth\nuse JWT\n\n## Database\npostgres\n");
        assert_eq!(n, 2);
        assert!(scope.topics.join("auth.md").exists());
        assert!(scope.topics.join("database.md").exists());
    }

    /// 标题全是中文时 ASCII slug 是空的：这一节不能被悄悄丢掉（之后观察会被归档，内容就没了）。
    #[test]
    fn write_topics_keeps_sections_with_non_ascii_titles() {
        let tmp = tempfile::tempdir().unwrap();
        let scope = crate::layout::ScopePaths::from_root(tmp.path().to_path_buf());
        let n = dream(
            &scope,
            "## 审计日志\n降噪与结构化\n\n## Auth\nuse JWT\n\n## ChatGPT 订阅通道\n事实\n",
        );
        assert_eq!(n, 3);
        // 带 ASCII 的标题文件名和以前一样。
        assert_eq!(
            md_files(&scope.topics),
            vec!["auth.md", "chatgpt.md", "审计日志.md"]
        );
        assert_eq!(
            body_of(&scope.topics.join("审计日志.md")),
            "# 审计日志\n\n降噪与结构化\n"
        );
    }
    /// 去掉 frontmatter 的正文；顺带断言写盘时盖了 `modified`。
    fn body_of(path: &Path) -> String {
        let text = std::fs::read_to_string(path).unwrap();
        let parsed = crate::record::parse_note(&text);
        assert!(parsed.meta.modified.is_some(), "没盖 modified：{text}");
        parsed.body.to_string()
    }

    /// 观察里记着的来源会话进 `observation_sessions`，dream 写出的主题（新的、更新的）都记上；
    /// 主题原来的会话排在前面不丢。
    #[test]
    fn dream_topics_carry_the_sessions_of_their_observations() {
        let tmp = tempfile::tempdir().unwrap();
        let scope = crate::layout::ScopePaths::from_root(tmp.path().to_path_buf());
        std::fs::create_dir_all(&scope.inbox).unwrap();
        std::fs::create_dir_all(&scope.topics).unwrap();
        std::fs::write(
            scope.inbox.join("flush-1.md"),
            "---\nsessions: [s1]\n---\n## Auth\nuse JWT\n",
        )
        .unwrap();
        std::fs::write(
            scope.inbox.join("flush-2.md"),
            "---\nsessions: [s2, s1]\n---\n## Db\npostgres\n",
        )
        .unwrap();
        std::fs::write(
            scope.topics.join("db.md"),
            "---\nsessions: [s0]\n---\n# Db\n\nmysql\n",
        )
        .unwrap();
        let msg = build_dream_message(&scope).unwrap();
        assert_eq!(msg.observation_sessions, vec!["s1", "s2"]);
        write_topics_from_dream(
            &scope,
            "## Auth\nuse JWT\n\n## Db\npostgres\n",
            &msg.unseen_topics,
            &msg.observation_sessions,
        )
        .unwrap();
        let sessions = |name: &str| {
            let text = std::fs::read_to_string(scope.topics.join(name)).unwrap();
            crate::record::parse_note(&text).meta.sessions
        };
        assert_eq!(sessions("auth.md"), vec!["s1", "s2"]);
        assert_eq!(sessions("db.md"), vec!["s0", "s1", "s2"]);
    }

    /// dream 的提示词教它带上 frontmatter：样例就是 write_topics_from_dream 认的那种，写出来
    /// 拆得出、合格；Dock 维护的键不让写；负向不要并进正向主题。
    #[test]
    fn the_dream_prompt_teaches_frontmatter_in_the_format_dock_parses() {
        for needle in [
            "kind: negative",
            "kind: claim",
            "status: refuted",
            "anchor",
            "supersedes",
            "description",
            "never fold it into a positive topic",
            "One topic has one kind",
            "Claims have no status",
            "write `kind: fact`",
            "`status: open`",
            "Never write `sessions` or `modified`",
        ] {
            assert!(DREAM_SYSTEM_PROMPT.contains(needle), "缺 {needle}");
        }
        let example = DREAM_SYSTEM_PROMPT
            .split_once("exactly like this:\n\n")
            .unwrap()
            .1
            .split_once("\n\n- `description`")
            .unwrap()
            .0;
        let tmp = tempfile::tempdir().unwrap();
        let scope = crate::layout::ScopePaths::from_root(tmp.path().to_path_buf());
        assert_eq!(dream(&scope, example), 1);
        let file = md_files(&scope.topics).pop().unwrap();
        let text = std::fs::read_to_string(scope.topics.join(file)).unwrap();
        let meta = crate::record::parse_note(&text).meta;
        assert_eq!(meta.kind, crate::record::Kind::Negative, "{text}");
        assert!(
            meta.anchor.is_some() && meta.description.is_some(),
            "{text}"
        );
    }

    /// dream 给一节写了 frontmatter：新主题带上它（模型编的会话不算，记的是这一批观察的）；
    /// 更新已有主题时只换写了的键，没写的（锚点、tags、原来的会话）留着。
    #[test]
    fn dream_writes_the_frontmatter_it_gives_a_topic() {
        let tmp = tempfile::tempdir().unwrap();
        let scope = crate::layout::ScopePaths::from_root(tmp.path().to_path_buf());
        std::fs::create_dir_all(&scope.topics).unwrap();
        std::fs::write(
            scope.topics.join("deploy.md"),
            "---\nkind: negative\nanchor: scp\ntags: [ops]\nsessions: [s0]\n---\n# 手动部署\n\n旧的\n",
        )
        .unwrap();
        let out = "## 登录注入不成立\n---\ndescription: 试过，不成立\nkind: negative\nanchor: /api/login\nsessions: [made-up]\n---\nusername 走了参数化。\n\n\
                   ## 手动部署\n---\nstatus: refuted\ndescription: 已改走流水线\n---\n现在走流水线。\n";
        write_topics_from_dream(&scope, out, &[], &["s1".to_string()]).unwrap();
        let meta = |name: &str| {
            let text = std::fs::read_to_string(scope.topics.join(name)).unwrap();
            let parsed = crate::record::parse_note(&text);
            assert!(parsed.problems.is_empty(), "{:?}\n{text}", parsed.problems);
            (parsed.meta, parsed.body.to_string())
        };
        let (login, body) = meta(
            &md_files(&scope.topics)
                .into_iter()
                .find(|f| f != "deploy.md")
                .unwrap(),
        );
        assert_eq!(login.kind, crate::record::Kind::Negative);
        assert_eq!(login.anchor.as_deref(), Some("/api/login"));
        assert_eq!(login.description.as_deref(), Some("试过，不成立"));
        assert_eq!(login.sessions, vec!["s1"]);
        assert_eq!(body, "# 登录注入不成立\n\nusername 走了参数化。\n");

        let (deploy, body) = meta("deploy.md");
        assert_eq!(deploy.kind, crate::record::Kind::Negative, "没写的键要留着");
        assert_eq!(deploy.anchor.as_deref(), Some("scp"));
        assert_eq!(deploy.tags, vec!["ops"]);
        assert_eq!(deploy.status, crate::record::Status::Refuted);
        assert_eq!(deploy.description.as_deref(), Some("已改走流水线"));
        assert_eq!(deploy.sessions, vec!["s0", "s1"]);
        assert_eq!(body, "# 手动部署\n\n现在走流水线。\n");
    }

    /// 死路后来走通了：dream 照提示词写 `kind: fact` / `status: open`，已有主题就变回普通事实、
    /// 去掉状态（只换写了的键：不写的话旧的 negative 会留着）；锚点等没写的键留着。
    #[test]
    fn dream_can_turn_a_dead_end_back_into_a_fact() {
        let tmp = tempfile::tempdir().unwrap();
        let scope = crate::layout::ScopePaths::from_root(tmp.path().to_path_buf());
        std::fs::create_dir_all(&scope.topics).unwrap();
        std::fs::write(
            scope.topics.join("cache.md"),
            "---\nkind: negative\nstatus: confirmed\nanchor: redis\n---\n# 缓存\n\n不行\n",
        )
        .unwrap();
        dream(
            &scope,
            "## 缓存\n---\ndescription: 换了驱动之后行了\nkind: fact\nstatus: open\n---\n现在行了。\n",
        );
        let text = std::fs::read_to_string(scope.topics.join("cache.md")).unwrap();
        let meta = crate::record::parse_note(&text).meta;
        assert_eq!(meta.kind, crate::record::Kind::Fact, "{text}");
        assert_eq!(meta.status, crate::record::Status::Open, "{text}");
        assert_eq!(meta.anchor.as_deref(), Some("redis"));
        assert_eq!(meta.labels(), None, "索引不该再标负向：{text}");
    }

    /// 节开头那段不合格（值写错了）：不当 frontmatter，原样留在正文里，不丢字。
    #[test]
    fn dream_keeps_a_bad_section_frontmatter_as_text() {
        let tmp = tempfile::tempdir().unwrap();
        let scope = crate::layout::ScopePaths::from_root(tmp.path().to_path_buf());
        dream(&scope, "## Auth\n---\nkind: nagative\n---\nuse JWT\n");
        let text = std::fs::read_to_string(scope.topics.join("auth.md")).unwrap();
        let parsed = crate::record::parse_note(&text);
        assert_eq!(parsed.meta.kind, crate::record::Kind::Fact);
        assert!(
            parsed.body.contains("kind: nagative") && parsed.body.contains("use JWT"),
            "{text}"
        );
    }

    fn dream(scope: &crate::layout::ScopePaths, text: &str) -> usize {
        write_topics_from_dream(scope, text, &[], &[]).unwrap()
    }

    fn md_files(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(dir)
            .unwrap()
            .flatten()
            .filter(|e| e.path().is_file())
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    /// 两节标题不同但起出同一个文件名（「ChatGPT 订阅通道」「ChatGPT 额度」都是 chatgpt）：
    /// 两节都要落盘，不能后一节盖掉前一节。
    #[test]
    fn sections_with_the_same_slug_land_in_separate_files() {
        let tmp = tempfile::tempdir().unwrap();
        let scope = crate::layout::ScopePaths::from_root(tmp.path().to_path_buf());
        let n = dream(
            &scope,
            "## ChatGPT 订阅通道\n第一节内容\n\n## ChatGPT 额度\n第二节内容\n",
        );
        assert_eq!(n, 2);
        let bodies: Vec<String> = md_files(&scope.topics)
            .iter()
            .map(|f| std::fs::read_to_string(scope.topics.join(f)).unwrap())
            .collect();
        assert_eq!(bodies.len(), 2, "{bodies:?}");
        assert!(
            bodies.iter().any(|b| b.contains("第一节内容")),
            "{bodies:?}"
        );
        assert!(
            bodies.iter().any(|b| b.contains("第二节内容")),
            "{bodies:?}"
        );
    }

    /// 已有主题按标题认：标题对得上就更新那个文件（文件名不必是 slug），旧版先存进归档。
    #[test]
    fn dream_updates_a_topic_by_title_and_archives_the_old_version() {
        let tmp = tempfile::tempdir().unwrap();
        let scope = crate::layout::ScopePaths::from_root(tmp.path().to_path_buf());
        std::fs::create_dir_all(&scope.topics).unwrap();
        std::fs::write(scope.topics.join("prefs.md"), "# 用户偏好\n\n旧的偏好\n").unwrap();
        dream(&scope, "## 用户偏好\n新的偏好\n");
        assert_eq!(md_files(&scope.topics), vec!["prefs.md"]);
        assert_eq!(
            body_of(&scope.topics.join("prefs.md")),
            "# 用户偏好\n\n新的偏好\n"
        );
        let archived: Vec<String> = md_files(&scope.archive)
            .iter()
            .map(|f| std::fs::read_to_string(scope.archive.join(f)).unwrap())
            .collect();
        assert_eq!(archived, vec!["# 用户偏好\n\n旧的偏好\n".to_string()]);
    }

    /// slug 撞上的是另一个标题的已有主题：另起文件名，不覆盖它。
    #[test]
    fn dream_does_not_clobber_a_topic_with_a_different_title() {
        let tmp = tempfile::tempdir().unwrap();
        let scope = crate::layout::ScopePaths::from_root(tmp.path().to_path_buf());
        std::fs::create_dir_all(&scope.topics).unwrap();
        std::fs::write(
            scope.topics.join("auth.md"),
            "# Authentication\n\nkeep me\n",
        )
        .unwrap();
        dream(&scope, "## Auth\nuse JWT\n");
        assert_eq!(
            std::fs::read_to_string(scope.topics.join("auth.md")).unwrap(),
            "# Authentication\n\nkeep me\n"
        );
        assert_eq!(md_files(&scope.topics), vec!["auth-2.md", "auth.md"]);
    }
    /// 手写的主题标题行可能是 `## 标题`，开头也可能有 frontmatter：都要认得出来，
    /// 同标题的节更新那个文件，不另起一份重复的。
    #[test]
    fn dream_recognizes_level_two_titles_and_frontmatter() {
        let tmp = tempfile::tempdir().unwrap();
        let scope = crate::layout::ScopePaths::from_root(tmp.path().to_path_buf());
        std::fs::create_dir_all(&scope.topics).unwrap();
        std::fs::write(
            scope.topics.join("prefs.md"),
            "---\nkind: fact\n---\n\n## 用户偏好\n\n旧的\n",
        )
        .unwrap();
        std::fs::write(scope.topics.join("style.md"), "## Code Style\n\n旧的\n").unwrap();
        dream(&scope, "## 用户偏好\n新的\n\n## Code Style\n新的\n");
        assert_eq!(md_files(&scope.topics), vec!["prefs.md", "style.md"]);
        assert!(std::fs::read_to_string(scope.topics.join("prefs.md"))
            .unwrap()
            .contains("新的"));
    }

    /// 内容没变、没写盘的节不算「写入」。
    #[test]
    fn unchanged_sections_are_not_counted() {
        let tmp = tempfile::tempdir().unwrap();
        let scope = crate::layout::ScopePaths::from_root(tmp.path().to_path_buf());
        assert_eq!(dream(&scope, "## Auth\nuse JWT\n"), 1);
        assert_eq!(dream(&scope, "## Auth\nuse JWT\n"), 0);
    }

    /// 放不下、又没有标题行的主题也要列给模型（用文件名），不然它不知道有这篇，
    /// 可能写出重复的新节。
    #[test]
    fn unseen_topics_without_a_title_are_listed_by_file_name() {
        let tmp = tempfile::tempdir().unwrap();
        let scope = crate::layout::ScopePaths::from_root(tmp.path().to_path_buf());
        std::fs::create_dir_all(&scope.topics).unwrap();
        std::fs::create_dir_all(&scope.inbox).unwrap();
        // 没标题的那篇本身就超过主题预算，必然放不下。
        let body = "x".repeat(MAX_DREAM_TOPIC_CHARS + 100);
        std::fs::write(scope.topics.join("titled.md"), "# Titled\n\nshort\n").unwrap();
        std::fs::write(scope.topics.join("untitled-notes.md"), format!("{body}\n")).unwrap();
        std::fs::write(scope.inbox.join("o.md"), "## Obs\nnew fact").unwrap();
        let msg = build_dream_message(&scope).unwrap();
        assert_eq!(msg.unseen_topics.len(), 1);
        assert!(msg
            .unseen_topics
            .first()
            .unwrap()
            .ends_with("untitled-notes.md"));
        assert!(
            msg.content.contains("- untitled-notes"),
            "没标题的那篇没列出来"
        );
    }

    /// dream 更新已有主题时保留它原来的 frontmatter（类型、状态、锚点……），只换正文。
    #[test]
    fn dream_keeps_the_frontmatter_of_a_topic_it_updates() {
        let tmp = tempfile::tempdir().unwrap();
        let scope = crate::layout::ScopePaths::from_root(tmp.path().to_path_buf());
        std::fs::create_dir_all(&scope.topics).unwrap();
        std::fs::write(
            scope.topics.join("login.md"),
            "---\nkind: negative\nanchor: /api/login\n---\n# 登录注入\n\n旧的\n",
        )
        .unwrap();
        dream(&scope, "## 登录注入\n新的结论\n");
        let text = std::fs::read_to_string(scope.topics.join("login.md")).unwrap();
        assert!(
            text.starts_with("---\nkind: negative\nanchor: /api/login\nmodified: "),
            "{text}"
        );
        assert!(
            text.contains("新的结论") && !text.contains("旧的"),
            "{text}"
        );
    }
}
