//! 一条记忆笔记的结构：开头可选的 frontmatter（`---` 包起来的 YAML）里 infra 认的几个字段。
//!
//! ```markdown
//! ---
//! kind: negative        # fact（默认）| negative | claim
//! status: refuted       # open（默认）| confirmed | refuted
//! anchor: /api/login    # 说的是什么：路径、路径:行、URL、命令前缀、错误签名
//! tags: [trail]         # 应用自定义，infra 只存着不解释（以后订阅过滤用）
//! supersedes: old-note  # 替代了同一范围里的哪篇（文件名或 [[链接]]，可以写成列表）
//! description: 一句话说这篇讲什么（索引里显示它）
//! sessions: [0193…]     # Dock 写：写过这篇的会话（第一个是最初的），模型不写
//! modified: 2026-12-17T08:30:00Z  # Dock 写：最后一次写盘（UTC）
//! ---
//! # 一句话结论
//! ```
//!
//! 没有 frontmatter 的笔记照旧可用（fact + open）。别的键不认也不报错，留给应用。
//! 认的键写错了（`kind: nagative`）算问题，[`ParsedNote::problems`] 里有中文说明，
//! 写笔记的那次工具调用会把它回给模型。
//!
//! `sessions` / `modified` 由 Dock 在写盘时盖上（[`stamp`]）：写文件工具写的笔记、flush、
//! `/remember`、dream 都盖；`bash` 写的不盖。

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
    /// 替代了同一范围里的哪几篇：按文件名（`[[链接]]`、路径都取文件名，不带 `.md`）。
    pub supersedes: Vec<String>,
    /// 一句话说明（模型写）；索引优先用它。
    pub description: Option<String>,
    /// 写过这篇的会话（Dock 写）：会话目录相对 `sessions/<cwd>/` 的路径，子代理是
    /// `<会话 id>/subagents/<agent id>`。第一个是最初的。
    pub sessions: Vec<String>,
    /// 最后一次写盘的时间（Dock 写，RFC 3339 UTC）。
    pub modified: Option<String>,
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
    /// 建议（不算写错）：负向笔记没写 anchor 之类。
    pub hints: Vec<String>,
}

#[derive(Debug, Default, Deserialize)]
struct Front {
    kind: Option<serde_yaml::Value>,
    status: Option<serde_yaml::Value>,
    anchor: Option<serde_yaml::Value>,
    tags: Option<serde_yaml::Value>,
    supersedes: Option<serde_yaml::Value>,
    description: Option<serde_yaml::Value>,
    sessions: Option<serde_yaml::Value>,
    modified: Option<serde_yaml::Value>,
}

/// 拆出 frontmatter 和正文。开头（可以先有 BOM、空行）是 `---` 行、后面还有一行 `---`
/// 才算；围栏行尾的空白不管。
pub fn split_frontmatter(text: &str) -> (Option<&str>, &str) {
    match fence(text) {
        Fence::Closed { front, body } => {
            (text.get(front.0..front.1), text.get(body..).unwrap_or(""))
        }
        Fence::None | Fence::Unclosed => (None, text),
    }
}

/// 正文从原文的第几行开始（0 起；没有 frontmatter 是 0）。检索块跳过 frontmatter，
/// 行号还按原文件算。
pub fn body_start_line(text: &str) -> usize {
    match fence(text) {
        Fence::Closed { body, .. } => text
            .get(..body)
            .map_or(0, |head| head.matches('\n').count()),
        Fence::None | Fence::Unclosed => 0,
    }
}

/// 开头是 `---` 却没收尾（frontmatter 写了一半，或者读到的这截还没到收尾）。
pub fn has_unclosed_frontmatter(text: &str) -> bool {
    matches!(fence(text), Fence::Unclosed)
}

enum Fence {
    None,
    Unclosed,
    /// `front` 是 frontmatter 正文的字节区间，`body` 是正文开头的字节位置。
    Closed {
        front: (usize, usize),
        body: usize,
    },
}

fn fence(text: &str) -> Fence {
    let mut offset = 0;
    let mut opened = None;
    for line in text.split_inclusive('\n') {
        let bare = line.trim_start_matches('\u{feff}').trim_end();
        match opened {
            None if bare.is_empty() => {}
            None if bare == "---" => opened = Some(offset + line.len()),
            None => return Fence::None,
            Some(start) if bare == "---" => {
                return Fence::Closed {
                    front: (start, offset),
                    body: offset + line.len(),
                }
            }
            Some(_) => {}
        }
        offset += line.len();
    }
    if opened.is_some() {
        Fence::Unclosed
    } else {
        Fence::None
    }
}

const DESCRIPTION_HINT: &str =
    "可以在 frontmatter 里加一句 `description:`，说这篇讲什么：索引里显示它，别的会话靠它判断要不要点开";

/// `sessions` 最多记几个：超了留最初的一个和最近的几个。
pub const MAX_SESSIONS: usize = 8;

/// 现在的时间，写进 `modified` 的格式（RFC 3339 UTC，到秒）。
pub fn now_stamp() -> String {
    chrono::Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string()
}

/// 给笔记盖上来源会话和修改时间：`sessions` = 文件里已有的 + `carried`（改之前那份
/// 文件里的，整篇重写时模型可能没抄过来）+ `session`（这次写的会话），去重保序；
/// `modified` 换成 `modified`。别的键、注释、正文原样不动。
///
/// 没有 frontmatter 就在开头加一段。frontmatter 写坏了（没收尾、不是合法 YAML）不碰，
/// 返回 `None`：改对了下次写盘再盖。
pub fn stamp(
    text: &str,
    carried: &[String],
    session: Option<&str>,
    modified: &str,
) -> Option<String> {
    match fence(text) {
        Fence::Unclosed => return None,
        Fence::Closed { front, .. } => {
            let yaml = text.get(front.0..front.1)?;
            if !yaml.trim().is_empty() && serde_yaml::from_str::<serde_yaml::Mapping>(yaml).is_err()
            {
                return None;
            }
        }
        Fence::None => {}
    }
    let parsed = parse_note(text);
    let mut sessions: Vec<String> = Vec::new();
    for id in parsed
        .meta
        .sessions
        .iter()
        .map(String::as_str)
        .chain(carried.iter().map(String::as_str))
        .chain(session)
    {
        let id = id.trim();
        if !id.is_empty() && !sessions.iter().any(|s| s == id) {
            sessions.push(id.to_string());
        }
    }
    if sessions.len() > MAX_SESSIONS {
        let tail = sessions.split_off(sessions.len() - (MAX_SESSIONS - 1));
        sessions.truncate(1);
        sessions.extend(tail);
    }
    let mut stamped = String::new();
    if !sessions.is_empty() {
        let items: Vec<String> = sessions.iter().map(|s| yaml_scalar(s)).collect();
        stamped.push_str(&format!("sessions: [{}]\n", items.join(", ")));
    }
    stamped.push_str(&format!("modified: {}\n", yaml_scalar(modified)));
    let out = match fence(text) {
        Fence::Closed { front, body } => {
            let kept = drop_keys(text.get(front.0..front.1)?, DOCK_KEYS);
            let open = text.get(..front.0)?;
            format!("{open}{kept}{stamped}---\n{}", text.get(body..)?)
        }
        Fence::None => format!("---\n{stamped}---\n{}", text.trim_start_matches('\u{feff}')),
        Fence::Unclosed => return None,
    };
    // 按行换键认不全 YAML 的写法（锚点被别处引用、`? key` 这种复杂键……）：换完读回来
    // 不是映射、或读出的不是要盖的值，就不盖，不把好好的 frontmatter 写坏。
    let (front, _) = split_frontmatter(&out);
    serde_yaml::from_str::<serde_yaml::Mapping>(front?).ok()?;
    let back = parse_note(&out).meta;
    (back.sessions == sessions && back.modified.as_deref() == Some(modified)).then_some(out)
}

/// Dock 写盘时自己盖的键（[`stamp`]），模型写的不算。
const DOCK_KEYS: &[&str] = &["sessions", "modified"];

/// 模型（flush / dream）在一节开头写的 frontmatter，整理成能直接用的：去掉 Dock 维护的键
/// （`sessions` / `modified`，模型写了也不算），剩下的要是 YAML 映射、认的键都写对。
/// 不合格（或去掉之后什么都不剩）是 `None`。
pub fn model_frontmatter(front: &str) -> Option<String> {
    let kept = drop_keys(front, DOCK_KEYS);
    if kept.trim().is_empty() {
        return None;
    }
    serde_yaml::from_str::<serde_yaml::Mapping>(&kept).ok()?;
    parse_note(&format!("---\n{kept}---\n"))
        .problems
        .is_empty()
        .then_some(kept)
}

/// 一节正文（`## 标题` 下面那些）开头模型写的 frontmatter：`(整理好的 frontmatter, 正文)`。
/// 开头的那段不合格就不当 frontmatter，正文原样（含那段）返回，什么都不丢。
pub fn section_frontmatter(body: &str) -> (Option<String>, &str) {
    match split_frontmatter(body) {
        (Some(front), rest) => match model_frontmatter(front) {
            Some(front) => (Some(front), rest),
            None => (None, body),
        },
        (None, _) => (None, body),
    }
}

/// 旧 frontmatter 上叠模型新写的：新写了的键换掉旧的，没写的（`tags`、`sessions`……）留着。
/// 叠完读不回映射（比如旧的里有被引用的锚点）是 `None`。
pub fn merge_frontmatter(old: Option<&str>, new: &str) -> Option<String> {
    let keys: Vec<String> = serde_yaml::from_str::<serde_yaml::Mapping>(new)
        .ok()?
        .keys()
        .filter_map(|k| k.as_str().map(str::to_string))
        .collect();
    let keys: Vec<&str> = keys.iter().map(String::as_str).collect();
    let base = old.map(|old| drop_keys(old, &keys)).unwrap_or_default();
    let mut merged = format!("{base}{new}");
    if !merged.ends_with('\n') {
        merged.push('\n');
    }
    serde_yaml::from_str::<serde_yaml::Mapping>(&merged).ok()?;
    Some(merged)
}

/// 代码块围栏行：`(字符, 个数, 后面的字)`；不是围栏是 `None`（至少三个 ` 或 ~，最多缩进三格）。
fn fence_marker(line: &str) -> Option<(char, usize, &str)> {
    let trimmed = line.trim_start_matches(' ');
    if line.len() - trimmed.len() > 3 {
        return None;
    }
    let ch = trimmed.chars().next().filter(|c| *c == '`' || *c == '~')?;
    let len = trimmed.chars().take_while(|c| *c == ch).count();
    (len >= 3).then(|| (ch, len, trimmed.get(len..).unwrap_or("")))
}

/// 一段模型输出（flush）里带 frontmatter 的一节：标题、整理好的 frontmatter、正文。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotedSection {
    pub title: String,
    pub front: String,
    pub body: String,
}

/// 把 flush 的输出拆开：开头带 frontmatter 的 `## 标题` 节各自拿出来（各写成一篇观察），
/// 剩下的原样拼回去（照旧一篇）。代码块里的 `## ` 不算标题；整段开头的 frontmatter 也整理掉
/// Dock 维护的键。
pub fn split_noted_sections(text: &str) -> (String, Vec<NotedSection>) {
    let mut chunks: Vec<String> = vec![String::new()];
    // 正在哪种代码块里：开头的围栏字符和长度。只有同一种字符、不短于开头、后面没别的字的
    // 围栏才收尾（```` 里的 ``` 、~~~ 里的 ``` 都不算），和 CommonMark 一样。
    let mut fence: Option<(char, usize)> = None;
    for line in text.split_inclusive('\n') {
        if let Some((ch, len, rest)) = fence_marker(line) {
            match fence {
                None => fence = Some((ch, len)),
                Some((open, need)) if ch == open && len >= need && rest.trim().is_empty() => {
                    fence = None
                }
                Some(_) => {}
            }
        } else if fence.is_none() && line.starts_with("## ") {
            chunks.push(String::new());
        }
        if let Some(last) = chunks.last_mut() {
            last.push_str(line);
        }
    }
    let mut rest = String::new();
    let mut noted = Vec::new();
    for (i, chunk) in chunks.into_iter().enumerate() {
        if i == 0 {
            // 第一节之前：整段的开头，可能带一段整篇的 frontmatter。
            match split_frontmatter(&chunk) {
                // 只写了 Dock 维护的键（或空的）：整段去掉。
                (Some(front), body) if drop_keys(front, DOCK_KEYS).trim().is_empty() => {
                    rest.push_str(body)
                }
                (Some(front), body) => match model_frontmatter(front) {
                    Some(front) => rest.push_str(&format!("---\n{front}---\n{body}")),
                    None => rest.push_str(&chunk),
                },
                (None, _) => rest.push_str(&chunk),
            }
            continue;
        }
        let (heading, body) = chunk.split_once('\n').unwrap_or((chunk.as_str(), ""));
        let title = heading.trim_start_matches('#').trim().to_string();
        match section_frontmatter(body) {
            (Some(front), body) if !title.is_empty() => noted.push(NotedSection {
                title,
                front,
                body: body.trim().to_string(),
            }),
            _ => rest.push_str(&chunk),
        }
    }
    (rest, noted)
}

/// 给盘上的笔记盖章（[`stamp`]），原子替换（临时文件 + 改名）：盖章夹在别人刚写完之后，
/// 中途退出不能把笔记截断。返回改没改；不用盖、frontmatter 写坏了是 `Ok(false)`。
pub fn stamp_file(
    path: &std::path::Path,
    carried: &[String],
    session: Option<&str>,
    modified: &str,
) -> std::io::Result<bool> {
    let text = std::fs::read_to_string(path)?;
    match stamp(&text, carried, session, modified) {
        Some(stamped) if stamped != text => {
            crate::notes::write_atomic(path, &stamped)?;
            Ok(true)
        }
        _ => Ok(false),
    }
}

/// 去掉 frontmatter 里顶层的这几个键（连同它们下面缩进的、`- ` 开头的续行）。
fn drop_keys(front: &str, keys: &[&str]) -> String {
    let mut out = String::new();
    let mut skipping = false;
    for line in front.split_inclusive('\n') {
        let continuation = line.starts_with([' ', '\t', '-']);
        if skipping && continuation {
            continue;
        }
        skipping = keys.iter().any(|key| is_key_line(line, key));
        if skipping {
            continue;
        }
        out.push_str(line);
        if !line.ends_with('\n') {
            out.push('\n');
        }
    }
    out
}

/// 这一行是不是顶层的 `key:`（键名可以用 `"` / `'` 包起来）。
fn is_key_line(line: &str, key: &str) -> bool {
    let name = ['"', '\''].iter().find_map(|q| {
        line.strip_prefix(*q)
            .and_then(|rest| rest.strip_prefix(key))
            .and_then(|rest| rest.strip_prefix(*q))
    });
    name.or_else(|| line.strip_prefix(key))
        .is_some_and(|rest| rest.trim_start_matches([' ', '\t']).starts_with(':'))
}

/// 能原样写就原样写（读回来还是这个字符串、放进 `[...]` 也不出岔子），不然写成带引号的。
fn yaml_scalar(text: &str) -> String {
    let bare = !text.contains([',', '[', ']', '{', '}', '#', '"', '\''])
        && serde_yaml::from_str::<serde_yaml::Value>(text)
            .is_ok_and(|v| v == serde_yaml::Value::String(text.to_string()));
    if bare {
        text.to_string()
    } else {
        serde_json::to_string(text).unwrap_or_default()
    }
}

pub fn parse_note(text: &str) -> ParsedNote<'_> {
    let (front, body) = split_frontmatter(text);
    let mut problems = Vec::new();
    let mut hints = Vec::new();
    let Some(front) = front else {
        if has_unclosed_frontmatter(text) {
            problems.push("开头的 --- 没有收尾：frontmatter 要用两行 --- 包起来".into());
        } else {
            hints.push(DESCRIPTION_HINT.into());
        }
        return ParsedNote {
            meta: NoteMeta::default(),
            body,
            problems,
            hints,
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
    if let Some(v) = raw.description {
        match v {
            serde_yaml::Value::String(text) => {
                let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
                meta.description = (!line.is_empty()).then_some(line);
            }
            serde_yaml::Value::Null => {}
            _ => problems.push("description 要写成一句话（字符串）".into()),
        }
    }
    if let Some(v) = raw.sessions {
        match strings(&v) {
            Some(ids) => meta.sessions = ids.into_iter().filter(|s| !s.trim().is_empty()).collect(),
            None => problems.push("sessions 由 Dock 维护，不用写；写了要是会话 id 列表".into()),
        }
    }
    if let Some(v) = raw.modified {
        match scalar(&v) {
            Some(at) if !at.trim().is_empty() => meta.modified = Some(at.trim().into()),
            Some(_) => {}
            None => problems.push("modified 由 Dock 维护，不用写；写了要是时间字符串".into()),
        }
    }
    if meta.kind == Kind::Negative && meta.anchor.is_none() {
        hints.push(
            "负向笔记最好写 anchor（说的是哪个路径 / URL / 命令），别人动手前才对得上".into(),
        );
    }
    if meta.description.is_none() && problems.is_empty() {
        hints.push(DESCRIPTION_HINT.into());
    }
    ParsedNote {
        meta,
        body,
        problems,
        hints,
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

/// `[[name|别名]]` / `[[name#小标题]]` / `topics/name.md` → `name`（按文件名对）。
fn link_name(raw: &str) -> String {
    let t = raw.trim();
    let t = t
        .strip_prefix("[[")
        .and_then(|r| r.strip_suffix("]]"))
        .unwrap_or(t);
    let t = t.split(['|', '#']).next().unwrap_or(t).trim();
    let t = t.rsplit(['/', '\\']).next().unwrap_or(t);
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
        assert!(no_anchor.hints.first().unwrap().contains("anchor"));
    }

    #[test]
    fn an_unclosed_fence_is_not_frontmatter() {
        let parsed = parse_note("---\nkind: negative\n# 没有收尾\n");
        assert_eq!(parsed.meta, NoteMeta::default());
        assert_eq!(parsed.body, "---\nkind: negative\n# 没有收尾\n");
    }
    /// 开头是 `---` 却没收尾：告诉它（以前当成没有 frontmatter，什么都不说）。
    #[test]
    fn an_unclosed_fence_is_reported() {
        let parsed = parse_note("---\nkind: negative\n# 没有收尾\n");
        assert!(
            parsed.problems.iter().any(|p| p.contains("收尾")),
            "{:?}",
            parsed.problems
        );
    }

    /// 缺 anchor 只是建议，不算「写错了」。
    #[test]
    fn a_missing_anchor_is_a_hint_not_a_problem() {
        let parsed = parse_note("---\nkind: negative\n---\n# x\n");
        assert!(parsed.problems.is_empty(), "{:?}", parsed.problems);
        assert!(parsed.hints.iter().any(|h| h.contains("anchor")));
    }

    /// BOM、围栏行尾的空格都认；`supersedes` 写成路径取文件名。
    #[test]
    fn bom_trailing_spaces_and_path_supersedes_are_tolerated() {
        let parsed =
            parse_note("\u{feff}--- \nkind: claim\nsupersedes: topics/old-note.md\n---  \n# x\n");
        assert_eq!(parsed.meta.kind, Kind::Claim, "{:?}", parsed.problems);
        assert_eq!(parsed.meta.supersedes, vec!["old-note"]);
    }
    /// description 进 meta（多行压成一行）；没写时给建议（不算写错）。
    #[test]
    fn description_is_read_and_its_absence_is_a_hint() {
        let parsed = parse_note("---\ndescription: |\n  登录接口\n  不能注入\n---\n# x\n");
        assert_eq!(
            parsed.meta.description.as_deref(),
            Some("登录接口 不能注入")
        );
        assert!(!parsed.hints.iter().any(|h| h.contains("description")));
        let bare = parse_note("# 没有 frontmatter\n");
        assert!(
            bare.hints.iter().any(|h| h.contains("description")),
            "{:?}",
            bare.hints
        );
        let wrong = parse_note("---\ndescription: [a, b]\n---\n# x\n");
        assert!(wrong.problems.iter().any(|p| p.contains("description")));
    }

    /// 没有 frontmatter：开头加一段，正文不动；读回来字段都在。
    #[test]
    fn stamp_adds_a_frontmatter_when_there_is_none() {
        let out = stamp("# 标题\n\n正文\n", &[], Some("abc"), "2026-12-17T08:30:00Z").unwrap();
        assert_eq!(
            out,
            "---\nsessions: [abc]\nmodified: 2026-12-17T08:30:00Z\n---\n# 标题\n\n正文\n"
        );
        let meta = parse_note(&out).meta;
        assert_eq!(meta.sessions, vec!["abc"]);
        assert_eq!(meta.modified.as_deref(), Some("2026-12-17T08:30:00Z"));
    }

    /// 已有 frontmatter：别的键和注释原样，旧的 sessions（块写法也认）/ modified 换掉，
    /// 会话追加在后面、去重；整篇重写丢掉的会话从 `carried` 接回来，排在前面。
    #[test]
    fn stamp_keeps_other_keys_and_merges_sessions() {
        let text = "---\nkind: negative # 试过\nsessions:\n  - first\nmodified: old\nanchor: /api\n---\n# x\n";
        let out = stamp(text, &[], Some("second"), "T2").unwrap();
        assert_eq!(
            out,
            "---\nkind: negative # 试过\nanchor: /api\nsessions: [first, second]\nmodified: T2\n---\n# x\n"
        );
        let again = stamp(&out, &[], Some("first"), "T3").unwrap();
        assert!(
            again.contains("sessions: [first, second]\nmodified: T3\n"),
            "{again}"
        );
        let rewritten = stamp(
            "---\nkind: claim\n---\n# y\n",
            &["first".into()],
            Some("third"),
            "T4",
        )
        .unwrap();
        assert_eq!(parse_note(&rewritten).meta.sessions, vec!["first", "third"]);
    }

    /// 读回来会变成别的东西的 id（纯数字、带逗号）写成带引号的。
    #[test]
    fn stamp_quotes_ids_yaml_would_misread() {
        let out = stamp("# x\n", &[], Some("12345"), "T").unwrap();
        assert!(out.contains("sessions: [\"12345\"]"), "{out}");
        assert_eq!(parse_note(&out).meta.sessions, vec!["12345"]);
        let sub = stamp("# x\n", &[], Some("0193ab/subagents/agent-1"), "T").unwrap();
        assert_eq!(
            parse_note(&sub).meta.sessions,
            vec!["0193ab/subagents/agent-1"]
        );
    }

    /// 超过上限留最初的一个和最近的几个。
    #[test]
    fn stamp_caps_sessions_keeping_the_first() {
        let carried: Vec<String> = (0..10).map(|i| format!("s{i}")).collect();
        let out = stamp("# x\n", &carried, Some("new"), "T").unwrap();
        let sessions = parse_note(&out).meta.sessions;
        assert_eq!(sessions.len(), MAX_SESSIONS);
        assert_eq!(sessions.first().map(String::as_str), Some("s0"));
        assert_eq!(sessions.last().map(String::as_str), Some("new"));
    }

    /// frontmatter 写坏了不碰：模型按工具结果里的说明改了再写，下次再盖。
    #[test]
    fn stamp_leaves_a_broken_frontmatter_alone() {
        assert_eq!(
            stamp("---\nkind: negative\n# 没收尾\n", &[], Some("a"), "T"),
            None
        );
        assert_eq!(
            stamp("---\nkind: [x\n---\n# x\n", &[], Some("a"), "T"),
            None
        );
        assert_eq!(
            stamp("---\n- a\n- b\n---\n# x\n", &[], Some("a"), "T"),
            None
        );
    }
    /// 键名带引号（`"sessions":`、`'modified':`）也认得出、换掉，不留下重复的键
    /// （以前按行首 `sessions` 认，留下一份带引号的、再追加一份，YAML 重复键，整段读不出来）。
    #[test]
    fn stamp_replaces_quoted_keys() {
        let text = "---\n\"sessions\": [a]\n'modified': old\nkind: claim\n---\n# x\n";
        let out = stamp(text, &[], Some("new"), "T").unwrap();
        let parsed = parse_note(&out);
        assert!(parsed.problems.is_empty(), "{:?}\n{out}", parsed.problems);
        assert_eq!(parsed.meta.sessions, vec!["a", "new"]);
        assert_eq!(parsed.meta.modified.as_deref(), Some("T"));
        assert_eq!(parsed.meta.kind, Kind::Claim);
    }

    /// 换掉之后读不回预期的样子（比如锚点被别的键引用，删了定义只剩别名）：不盖，原样留着，
    /// 不把好好的 frontmatter 写坏。
    #[test]
    fn stamp_never_turns_a_valid_frontmatter_into_a_broken_one() {
        let text = "---\nsessions: &s [a]\ncopy: *s\n---\n# x\n";
        assert_eq!(stamp(text, &[], Some("new"), "T"), None);
        let nested = "---\nmeta:\n  sessions: [a]\n? sessions\n: [b]\n---\n# x\n";
        if let Some(out) = stamp(nested, &[], Some("new"), "T") {
            assert!(parse_note(&out).problems.is_empty(), "{out}");
        }
    }

    /// 盖章写回是原子的：目录里不留临时文件，内容是盖好的；不用盖时不动文件。
    #[test]
    fn stamp_file_replaces_the_note_atomically() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("n.md");
        std::fs::write(&path, "# n\n").unwrap();
        assert!(stamp_file(&path, &[], Some("s1"), "T").unwrap());
        let meta = parse_note(&std::fs::read_to_string(&path).unwrap()).meta;
        assert_eq!(meta.sessions, vec!["s1"]);
        let names: Vec<_> = std::fs::read_dir(tmp.path())
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, vec!["n.md"], "留下了临时文件");
        assert!(
            !stamp_file(&path, &[], Some("s1"), "T").unwrap(),
            "已经盖好的不再写"
        );
    }

    /// 模型写的 frontmatter：Dock 维护的键去掉；写错的值、不是映射的不收。
    #[test]
    fn model_frontmatter_drops_dock_keys_and_rejects_bad_values() {
        assert_eq!(
            model_frontmatter("kind: negative\nsessions: [made-up]\nmodified: x\nanchor: /a\n")
                .as_deref(),
            Some("kind: negative\nanchor: /a\n")
        );
        assert_eq!(model_frontmatter("kind: nagative\n"), None);
        assert_eq!(model_frontmatter("- a\n- b\n"), None);
        assert_eq!(model_frontmatter("sessions: [a]\n"), None, "只剩 Dock 的键");
    }

    /// 一节开头的 frontmatter 不合格：不当 frontmatter，正文原样返回（那几行也在），不丢东西。
    #[test]
    fn a_bad_section_frontmatter_keeps_the_whole_body() {
        let body = "---\nsome text\n---\nmore\n";
        assert_eq!(section_frontmatter(body), (None, body));
        let (front, rest) = section_frontmatter("---\nkind: claim\n---\n谁在做\n");
        assert_eq!(front.as_deref(), Some("kind: claim\n"));
        assert_eq!(rest, "谁在做\n");
    }

    /// 叠 frontmatter：新写的键换掉旧的，没写的留着。
    #[test]
    fn merge_frontmatter_overrides_only_the_keys_written() {
        let merged = merge_frontmatter(
            Some("kind: negative\nanchor: /a\ntags: [x]\nsessions: [s1]\n"),
            "status: refuted\nanchor: /b\n",
        )
        .unwrap();
        let meta = parse_note(&format!("---\n{merged}---\n")).meta;
        assert_eq!(meta.kind, Kind::Negative);
        assert_eq!(meta.status, Status::Refuted);
        assert_eq!(meta.anchor.as_deref(), Some("/b"));
        assert_eq!(meta.tags, vec!["x"]);
        assert_eq!(meta.sessions, vec!["s1"]);
        assert!(!merged.contains("/a"), "{merged}");
    }

    /// flush 的输出：带 frontmatter 的节各自拿出来，别的原样拼回去；代码块里的 `## ` 不算；
    /// 不合格的 frontmatter 那节留在原处、一字不少。
    #[test]
    fn split_noted_sections_pulls_out_fronted_sections() {
        let text = "## Decisions\n- use blake3\n\n\
                    ## Login injection does not work\n---\ndescription: tried, failed\nkind: negative\nanchor: /api/login\nsessions: [fake]\n---\nusername is parameterized.\n\n\
                    ## Snippet\n```md\n## not a heading\n---\nkind: negative\n---\n```\n\n\
                    ## Bad\n---\nkind: nagative\n---\nbody\n";
        let (rest, noted) = split_noted_sections(text);
        assert_eq!(noted.len(), 1, "{noted:?}");
        let n = noted.first().unwrap();
        assert_eq!(n.title, "Login injection does not work");
        assert_eq!(
            n.front,
            "description: tried, failed\nkind: negative\nanchor: /api/login\n"
        );
        assert_eq!(n.body, "username is parameterized.");
        assert!(rest.contains("## Decisions\n- use blake3"), "{rest}");
        assert!(rest.contains("## not a heading"), "{rest}");
        assert!(
            rest.contains("## Bad\n---\nkind: nagative\n---\nbody"),
            "{rest}"
        );
        assert!(!rest.contains("Login injection"), "{rest}");
        // 整段开头只写了 Dock 的键：去掉。
        let (rest, noted) = split_noted_sections("---\nsessions: [x]\n---\n## A\nb\n");
        assert!(noted.is_empty());
        assert_eq!(rest, "## A\nb\n");
    }

    /// 代码块收尾要同一种字符、不短于开头：```` 里的 ```、~~~ 里的 ``` 不收尾，里面的 `## `
    /// 不当标题（以前遇到 ``` 或 ~~~ 就翻转，会把代码块里的 `## ` 当成新的一节）。
    #[test]
    fn split_noted_sections_respects_fence_kind_and_length() {
        let text = "## Notes\n````md\n```\n## inside four\n```\n````\n\
                    ~~~\n```\n## inside tilde\n~~~\n\
                    ## Real\n---\nkind: claim\n---\nbody\n";
        let (rest, noted) = split_noted_sections(text);
        assert_eq!(noted.len(), 1, "{noted:?}");
        assert_eq!(noted.first().unwrap().title, "Real");
        assert!(
            rest.contains("## inside four") && rest.contains("## inside tilde"),
            "{rest}"
        );
    }
}
