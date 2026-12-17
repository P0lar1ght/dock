//! Pre-compaction memory flush policy and response processing (no embedding dedup).

use dock_base::config::MemoryFlushConfig;

use crate::text_utils::{has_markdown_headers, is_no_reply};

/// Whether a memory flush should run before the next compaction.
pub fn should_flush(
    total_tokens: u64,
    context_window: u64,
    compact_threshold_percent: u8,
    flush_config: &MemoryFlushConfig,
    last_flush_compaction: u64,
    current_compaction_count: u64,
) -> bool {
    if !flush_config.enabled {
        return false;
    }
    if last_flush_compaction == current_compaction_count {
        return false;
    }
    if context_window == 0 {
        return false;
    }
    let compact_at = context_window.saturating_mul(compact_threshold_percent as u64) / 100;
    let flush_at = compact_at.saturating_sub(flush_config.soft_threshold_tokens);
    total_tokens >= flush_at
}

/// flush 的两段提示词共用的「哪些要单独成篇、frontmatter 怎么写」（对齐笔记 frontmatter 的
/// 标准，见 [`crate::record`]）。宏是为了在两段 `concat!` 里共用同一段字面量。
macro_rules! note_kinds {
    () => {
        "\n\nSome findings get their own note instead of a bullet in the sections above. \
Write each as a separate `## <one-line conclusion>` section whose body starts with a \
frontmatter block, exactly like this:

## Login SQL injection does not work
---
description: SQL injection on /api/login was tried and failed
kind: negative
anchor: /api/login
---
username goes through a parameterized query. Tried ' OR 1=1 and a stacked query; both were \
rejected. Worth retrying only if the query builder changes.

- `kind: negative` — a dead end: an approach, command, fix or hypothesis that was actually \
tried in this conversation and did not work. Not guesses, not things nobody tried. The body says \
under which conditions, what was tried, why it failed, and when it would be worth retrying.
- `anchor` — what the note is about, so others hit it before repeating the attempt: a path, \
path:line, URL, command prefix or error signature. Always write it for `kind: negative`.
- `kind: claim` — someone is in the middle of a specific piece of work (who is doing what), so \
agents running in parallel do not start the same thing. A plan, a next step, a decision or a rule \
is not a claim; those stay in the usual sections.
- `supersedes: <file-name>` — the note replaces an existing note from the memory index that \
turned out wrong or outdated (its file name, without `.md`). Use it in its own section even for \
a positive fact.
- `description` — one sentence saying what the note is about; the memory index shows it.
- Never write `sessions` or `modified`; Dock records them.
- Dock files each of these sections as its own note and picks the file name, so you do not know \
it. To refer to one from elsewhere in your output, link its exact title: \
`[[Login SQL injection does not work]]`.

Everything else stays in the usual sections, without frontmatter."
    };
}

pub const FLUSH_SYSTEM_PROMPT: &str = concat!(
    "\
You are a memory assistant. Extract ALL useful information from this conversation \
that would help you be more effective in future sessions with this user. \
Write a concise markdown summary with ## headers covering:

- **Decisions & rationale** — what was chosen and why
- **Technical context** — architecture, APIs, patterns, tools, file paths discussed
- **Debugging techniques & tools** — external APIs, CLI commands, query patterns, \
investigation workflows, or services discovered or used during debugging
- **Problems & solutions** — bugs found, how they were fixed, workarounds

Prioritize reusable mechanisms, rules, and root causes over a narration of the task. \
When project structure matters, name the concrete directories and stable repo-relative paths; \
include an absolute workspace root only when it is operationally necessary and appears in the conversation. \
Copy exact identifiers and numerical values only when they appear verbatim in the supplied conversation. \
Never infer a missing value; omit the detail instead. \
Memory notes link to each other with `[[file-name]]` (the file name without `.md`). \
The existing memory index is appended at the end of these instructions. \
When something you write continues or depends on a note listed there (or whose file name \
appears verbatim in the conversation), link it that way; never invent a file name. \
Do not repeat what an existing note already says; write only what is new or what corrects it.",
    note_kinds!(),
    "

Omit any section where there is nothing substantive to report. \
Do NOT include user preferences like OS, shell, or editor — these belong in global memory. \
Do NOT include an ephemeral progress section — transient status is not useful for future sessions.

Respond with NO_REPLY if nothing genuinely useful was learned — a routine task \
that followed standard patterns, brief Q&A, or sessions with no novel decisions \
or discoveries are not worth persisting. Only write content that a future session \
would concretely benefit from."
);

pub const FLUSH_DELTA_SYSTEM_PROMPT: &str = concat!(
    "\
You are a memory assistant performing an incremental update. The previous \
flush output for this session is shown below. Extract ONLY information that \
is NEW since the previous flush — do not repeat anything already captured.

Write a concise markdown summary with ## headers covering only NEW items in:
- **Decisions & rationale** — new decisions since last flush
- **Technical context** — new architecture, APIs, patterns discovered
- **Debugging techniques** — new techniques used since last flush
- **Problems & solutions** — new bugs found and fixes

Prioritize reusable mechanisms, rules, and root causes over a narration of the task. \
Link to an existing memory note as `[[file-name]]` only when it is listed in the existing \
memory index (appended after the previous flush content) or its file name appears verbatim \
in the conversation. Do not repeat what an existing note already says.",
    note_kinds!(),
    "

Respond with NO_REPLY if nothing genuinely new and useful has happened since \
the previous flush.

--- Previous flush content ---
"
);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FlushResult {
    NothingToStore,
    Accepted(String),
    Rejected(String),
}

pub fn process_flush_response(response: &str, config: &MemoryFlushConfig) -> FlushResult {
    let trimmed = response.trim();
    if trimmed.is_empty() {
        return FlushResult::NothingToStore;
    }
    if is_no_reply(trimmed) {
        return FlushResult::NothingToStore;
    }

    let content = if trimmed.chars().count() > config.max_flush_write_chars {
        trimmed
            .chars()
            .take(config.max_flush_write_chars)
            .collect::<String>()
    } else {
        trimmed.to_string()
    };

    if !has_markdown_headers(&content) {
        return FlushResult::Rejected("flush 响应缺少 markdown 结构（无 ## 标题）".into());
    }
    FlushResult::Accepted(content)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_flush_respects_enabled_and_cycle() {
        let mut cfg = MemoryFlushConfig::default();
        assert!(should_flush(90_000, 100_000, 80, &cfg, 0, 1));
        assert!(!should_flush(90_000, 100_000, 80, &cfg, 1, 1));
        cfg.enabled = false;
        assert!(!should_flush(90_000, 100_000, 80, &cfg, 0, 1));
    }

    #[test]
    fn process_accepts_headers() {
        let cfg = MemoryFlushConfig::default();
        match process_flush_response("## Decisions\n- use rust", &cfg) {
            FlushResult::Accepted(s) => assert!(s.contains("Decisions")),
            other => panic!("unexpected {other:?}"),
        }
        assert_eq!(
            process_flush_response("NO_REPLY", &cfg),
            FlushResult::NothingToStore
        );
        assert!(matches!(
            process_flush_response("no structure here", &cfg),
            FlushResult::Rejected(_)
        ));
    }

    #[test]
    fn prompts_point_at_the_appended_index() {
        assert!(FLUSH_SYSTEM_PROMPT.contains("existing memory index is appended"));
        assert!(FLUSH_DELTA_SYSTEM_PROMPT.contains("existing memory index"));
    }

    /// 两段提示词都教怎么单独记负向 / 认领 / 替代：格式就是 split_noted_sections 认的那种，
    /// 样例本身拆得出来、frontmatter 合格；Dock 维护的键不让写。增量那段的「上一次」要在最后。
    #[test]
    fn prompts_teach_noted_sections_in_the_format_dock_parses() {
        for prompt in [FLUSH_SYSTEM_PROMPT, FLUSH_DELTA_SYSTEM_PROMPT] {
            for needle in [
                "kind: negative",
                "anchor",
                "kind: claim",
                "supersedes:",
                "description",
                "Never write `sessions` or `modified`",
                "link its exact title",
                "A plan, a next step, a decision or a rule",
            ] {
                assert!(prompt.contains(needle), "缺 {needle}");
            }
            let example = prompt
                .split_once("exactly like this:\n\n")
                .unwrap()
                .1
                .split_once("\n\n- `kind: negative`")
                .unwrap()
                .0;
            let (_, noted) = crate::record::split_noted_sections(example);
            assert_eq!(noted.len(), 1, "样例拆不出来：{example}");
            let front = &noted.first().unwrap().front;
            let meta = crate::record::parse_note(&format!("---\n{front}---\n")).meta;
            assert_eq!(meta.kind, crate::record::Kind::Negative);
            assert!(meta.anchor.is_some() && meta.description.is_some());
        }
        assert!(FLUSH_DELTA_SYSTEM_PROMPT.ends_with("--- Previous flush content ---\n"));
    }
}
