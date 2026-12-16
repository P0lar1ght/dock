//! 一条记忆笔记的结构：开头可选的 frontmatter（`---` 包起来的 YAML）里 infra 认的几个字段。
//!
//! ```markdown
//! ---
//! kind: negative        # fact（默认）| negative | claim
//! status: refuted       # open（默认）| confirmed | refuted
//! anchor: /api/login    # 说的是什么：路径、路径:行、URL、命令前缀、错误签名
//! tags: [trail]         # 应用自定义，infra 只拿来过滤
//! supersedes: old-note  # 替代了哪篇（文件名或 [[链接]]，可以写成列表）
//! ---
//! # 一句话结论
//! ```
//!
//! 没有 frontmatter 的笔记照旧可用（fact + open）。别的键不认也不报错，留给应用。
//! 认的键写错了（`kind: nagative`）算问题，[`ParsedNote::problems`] 里有中文说明，
//! 写笔记的那次工具调用会把它回给模型。

use serde::Deserialize;

/// 笔记说的是哪一类事。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Kind {
    /// 正向的事实、约定、做法。
    #[default]
    Fact,
    /// 试过不行的路、坑、失败边界（写明条件和何时可重试）。
    Negative,
    /// 认领：谁在做什么（避免并行时重复劳动）。
    Claim,
}

/// 这条结论现在的状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Status {
    #[default]
    Open,
    Confirmed,
    Refuted,
}

impl Kind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Fact => "fact",
            Self::Negative => "negative",
            Self::Claim => "claim",
        }
    }

    /// 给人和模型看的标签；事实是默认，不标。
    pub fn label(self) -> Option<&'static str> {
        match self {
            Self::Fact => None,
            Self::Negative => Some("负向"),
            Self::Claim => Some("认领"),
        }
    }

    fn parse(text: &str) -> Option<Self> {
        match text.trim().to_ascii_lowercase().as_str() {
            "fact" => Some(Self::Fact),
            "negative" => Some(Self::Negative),
            "claim" => Some(Self::Claim),
            _ => None,
        }
    }
}

impl Status {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::Confirmed => "confirmed",
            Self::Refuted => "refuted",
        }
    }

    /// 给人和模型看的标签；进行中是默认，不标。
    pub fn label(self) -> Option<&'static str> {
        match self {
            Self::Open => None,
            Self::Confirmed => Some("已确认"),
            Self::Refuted => Some("已推翻"),
        }
    }

    fn parse(text: &str) -> Option<Self> {
        match text.trim().to_ascii_lowercase().as_str() {
            "open" => Some(Self::Open),
            "confirmed" => Some(Self::Confirmed),
            "refuted" => Some(Self::Refuted),
            _ => None,
        }
    }
}

/// infra 认的字段。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NoteMeta {
    pub kind: Kind,
    pub status: Status,
    pub anchor: Option<String>,
    pub tags: Vec<String>,
    /// 替代了哪几篇：写的是什么就是什么（文件名、`[[链接]]` 去掉括号后的名字）。
    pub supersedes: Vec<String>,
}

impl NoteMeta {
    /// `负向 · 已推翻` 这样的一串标签；全是默认值时是 `None`。
    pub fn labels(&self) -> Option<String> {
        let parts: Vec<&str> = [self.kind.label(), self.status.label()]
            .into_iter()
            .flatten()
            .collect();
        (!parts.is_empty()).then(|| parts.join(" · "))
    }
}

/// 解析结果：字段、去掉 frontmatter 后的正文、字段写错的说明。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedNote<'a> {
    pub meta: NoteMeta,
    pub body: &'a str,
    pub problems: Vec<String>,
}

#[derive(Debug, Default, Deserialize)]
struct Front {
    kind: Option<serde_yaml::Value>,
    status: Option<serde_yaml::Value>,
    anchor: Option<serde_yaml::Value>,
    tags: Option<serde_yaml::Value>,
    supersedes: Option<serde_yaml::Value>,
}

/// 拆出 frontmatter 和正文。开头（可以先有空行）是 `---` 行、后面还有一行 `---` 才算。
pub fn split_frontmatter(text: &str) -> (Option<&str>, &str) {
    let trimmed = text.trim_start_matches(['\n', '\r', ' ', '\t']);
    let Some(rest) = trimmed
        .strip_prefix("---\n")
        .or_else(|| trimmed.strip_prefix("---\r\n"))
    else {
        return (None, text);
    };
    let mut offset = 0;
    for line in rest.split_inclusive('\n') {
        if line.trim_end() == "---" {
            let front = rest.get(..offset).unwrap_or("");
            let body = rest.get(offset + line.len()..).unwrap_or("");
            return (Some(front), body);
        }
        offset += line.len();
    }
    (None, text)
}

pub fn parse_note(text: &str) -> ParsedNote<'_> {
    let (front, body) = split_frontmatter(text);
    let mut problems = Vec::new();
    let Some(front) = front else {
        return ParsedNote {
            meta: NoteMeta::default(),
            body,
            problems,
        };
    };
    let raw: Front = if front.trim().is_empty() {
        Front::default()
    } else {
        match serde_yaml::from_str(front) {
            Ok(raw) => raw,
            Err(e) => {
                problems.push(format!("frontmatter 不是合法的 YAML：{e}"));
                Front::default()
            }
        }
    };
    let mut meta = NoteMeta::default();
    if let Some(v) = raw.kind {
        match scalar(&v).and_then(|t| Kind::parse(&t)) {
            Some(kind) => meta.kind = kind,
            None => problems.push(format!(
                "kind 只能是 fact / negative / claim，写的是 {}",
                show(&v)
            )),
        }
    }
    if let Some(v) = raw.status {
        match scalar(&v).and_then(|t| Status::parse(&t)) {
            Some(status) => meta.status = status,
            None => problems.push(format!(
                "status 只能是 open / confirmed / refuted，写的是 {}",
                show(&v)
            )),
        }
    }
    if let Some(v) = raw.anchor {
        match scalar(&v) {
            Some(anchor) if !anchor.trim().is_empty() => meta.anchor = Some(anchor.trim().into()),
            Some(_) => {}
            None => problems.push("anchor 要写成一个字符串（路径、URL、命令前缀……）".into()),
        }
    }
    if let Some(v) = raw.tags {
        match strings(&v) {
            Some(tags) => meta.tags = tags,
            None => problems.push("tags 要写成字符串或字符串列表".into()),
        }
    }
    if let Some(v) = raw.supersedes {
        match strings(&v) {
            Some(names) => meta.supersedes = names.iter().map(|n| link_name(n)).collect(),
            None => problems.push("supersedes 要写成笔记名或笔记名列表".into()),
        }
    }
    if meta.kind == Kind::Negative && meta.anchor.is_none() {
        problems.push(
            "负向笔记最好写 anchor（说的是哪个路径 / URL / 命令），别人动手前才对得上".into(),
        );
    }
    ParsedNote {
        meta,
        body,
        problems,
    }
}

fn scalar(v: &serde_yaml::Value) -> Option<String> {
    match v {
        serde_yaml::Value::String(s) => Some(s.clone()),
        serde_yaml::Value::Number(n) => Some(n.to_string()),
        serde_yaml::Value::Bool(b) => Some(b.to_string()),
        _ => None,
    }
}

fn strings(v: &serde_yaml::Value) -> Option<Vec<String>> {
    match v {
        serde_yaml::Value::Sequence(items) => items.iter().map(scalar).collect(),
        other => scalar(other).map(|s| vec![s]),
    }
}

fn show(v: &serde_yaml::Value) -> String {
    scalar(v).unwrap_or_else(|| "（不是字符串）".into())
}

/// `[[name|别名]]` / `[[name#小标题]]` / `name.md` → `name`。
fn link_name(raw: &str) -> String {
    let t = raw.trim();
    let t = t
        .strip_prefix("[[")
        .and_then(|r| r.strip_suffix("]]"))
        .unwrap_or(t);
    let t = t.split(['|', '#']).next().unwrap_or(t).trim();
    t.strip_suffix(".md").unwrap_or(t).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_note_without_frontmatter_is_an_open_fact() {
        let parsed = parse_note("# 标题\n\n正文\n");
        assert_eq!(parsed.meta, NoteMeta::default());
        assert_eq!(parsed.body, "# 标题\n\n正文\n");
        assert!(parsed.problems.is_empty());
        assert_eq!(parsed.meta.labels(), None);
    }

    #[test]
    fn known_fields_are_read_and_unknown_ones_ignored() {
        let text = "---\nkind: negative\nstatus: Refuted\nanchor: /api/login\ntags: [trail, web]\nsupersedes: \"[[old-login|旧的]]\"\nowner: 观\n---\n# 登录注入不成立\n";
        let parsed = parse_note(text);
        assert_eq!(parsed.meta.kind, Kind::Negative);
        assert_eq!(parsed.meta.status, Status::Refuted);
        assert_eq!(parsed.meta.anchor.as_deref(), Some("/api/login"));
        assert_eq!(parsed.meta.tags, vec!["trail", "web"]);
        assert_eq!(parsed.meta.supersedes, vec!["old-login"]);
        assert_eq!(parsed.body, "# 登录注入不成立\n");
        assert!(parsed.problems.is_empty(), "{:?}", parsed.problems);
        assert_eq!(parsed.meta.labels().as_deref(), Some("负向 · 已推翻"));
    }

    #[test]
    fn wrong_values_are_reported_in_chinese() {
        let parsed = parse_note("---\nkind: nagative\nstatus: done\n---\n# x\n");
        assert_eq!(parsed.meta.kind, Kind::Fact);
        assert_eq!(parsed.problems.len(), 2, "{:?}", parsed.problems);
        assert!(parsed.problems.first().unwrap().contains("nagative"));
        let broken = parse_note("---\nkind: [unclosed\n---\n# x\n");
        assert!(broken.problems.first().unwrap().contains("YAML"));
        let no_anchor = parse_note("---\nkind: negative\n---\n# x\n");
        assert!(no_anchor.problems.first().unwrap().contains("anchor"));
    }

    #[test]
    fn an_unclosed_fence_is_not_frontmatter() {
        let parsed = parse_note("---\nkind: negative\n# 没有收尾\n");
        assert_eq!(parsed.meta, NoteMeta::default());
        assert_eq!(parsed.body, "---\nkind: negative\n# 没有收尾\n");
    }
}
