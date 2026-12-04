//! Grok progressive disclosure: `search_tool` + `use_tool`.
//!
//! Hidden extras (MCP + infrequent local tools) stay registered for dispatch
//! but are omitted from the sampler tools array (`Tools::specs_for_model`).
//! MCP tool names ride a `<system-reminder>` in the history — names only, no
//! descriptions — because `search_tool`'s on-demand line never lists them.
//! When the set changes the next sample gets a delta (added / removed names).

use std::collections::HashSet;

use serde_json::{json, Value};

use crate::tools::registry::{tool_result, Tools};
use crate::tools::workspace;
use cordis_base::types::{LogEvent, ToolCall, ToolResult, ToolSpec};

use super::protocol::{is_mcp_public_name, public_tool_name, split_mcp_public_name};
use super::tool_index::{self, IndexedTool, Ranking};
use super::{Mcp, McpStatus};

pub const SEARCH_TOOL_NAME: &str = "search_tool";
pub const USE_TOOL_NAME: &str = "use_tool";

const SEARCH_TOOL_DESC: &str = "Search on-demand tools by keyword and retrieve their input schemas. \
Matches MCP integrations (the built-in browser is the MCP server `browser`, tools mcp_browser__browser_*), \
dynamic packages, and the built-in on-demand tools listed below. \
Tools already in your tool list (bash, read_file, …) are not in this catalog: call them directly. \
Returns only hits, each with a full input_schema, capped by limit (default 5, max 255). \
Unmatched tools stay hidden; total_hidden_tools is the catalog size. \
A hit whose schema is already earlier in this conversation comes back as just its name with \
schema_in_context — call it with use_tool as-is. \
Searching an exact tool name always returns that tool's full schema. \
If status is \"partial\", some MCP servers may still be connecting. \
Call matched tools with use_tool. Do not guess parameter names.\n";

/// `search_tool` 描述末尾的按需工具名单。名字来自这一页的实际按需集合（预设的
/// `on_demand_tools`），由 `Tools::specs_for_model_on`
/// 拼上；模型只需要知道名字，用时按精确名搜一次拿 schema。
pub(crate) fn on_demand_line(names: &[String]) -> String {
    if names.is_empty() {
        return String::new();
    }
    format!("Built-in on-demand tools: {}.", names.join(", "))
}

const SEARCH_TOOL_PARAMS: &str = r#"{"type":"object","properties":{"query":{"type":"string","description":"Keywords to match against tool names, server/group names, and descriptions (e.g. \"linear create issue\", \"canvas\", \"browser\")."},"limit":{"type":"integer","minimum":1,"maximum":255,"description":"Maximum number of results (default 5, max 255)."}},"required":["query"]}"#;

const USE_TOOL_DESC: &str = "Call an on-demand tool discovered via search_tool. \
tool_name is the name search_tool returned (mcp_server__tool, a local name like scheduler_create, or a dynamic package tool). \
tool_input must match that tool's input_schema. \
If the schema is already in this conversation you may call use_tool again without searching; \
after a new session, subagent, or compaction, search again. Never guess parameter names. \
Do not route first-class tools (bash, read_file, …) through use_tool — call them directly. \
Output over 20KB is saved to a file; the result then holds a short preview, the file path, and the line to continue reading from.";

const USE_TOOL_PARAMS: &str = r#"{"type":"object","properties":{"tool_name":{"type":"string","description":"Name from search_tool (mcp_server__tool, a deferred local tool, or a tool from a running dynamic package)."},"tool_input":{"type":"object","description":"Arguments conforming to the tool's input_schema.","additionalProperties":true}},"required":["tool_name"]}"#;

/// Grok `MCP_MAX_OUTPUT_BYTES`.
pub const USE_TOOL_MAX_OUTPUT_BYTES: usize = 20_000;
/// `search_tool` 输出预算（紧凑 JSON 的字节数）。`limit` 上限保持 255（Grok
/// parity），预算兜底：整个目录灌不进历史。以前按缩进 JSON 计 20KB，换成紧凑
/// 输出后 15KB 装得下同样多的命中。
pub const SEARCH_MAX_OUTPUT_BYTES: usize = 15_000;
/// 预算里能花在 schema 上的部分。剩下的留给工具名——超出后的命中先降级成无
/// schema 行（还认得出叫什么、能直接 use_tool），预算真的耗尽才整条不发。
const SEARCH_MAX_SCHEMA_BYTES: usize = SEARCH_MAX_OUTPUT_BYTES * 3 / 5;
const DEFAULT_SEARCH_LIMIT: usize = 5;
const MAX_SEARCH_LIMIT: usize = 255;
/// Grok `MAX_MCP_DESCRIPTION_LENGTH`。
const MAX_DESC_CHARS: usize = 2048;
/// 没发 schema 的降级行只留短描述：够认出工具，不够再吃一份预算。
const DEGRADED_DESC_CHARS: usize = 200;

pub fn search_spec() -> ToolSpec {
    ToolSpec {
        name: SEARCH_TOOL_NAME.into(),
        description: SEARCH_TOOL_DESC.into(),
        parameters_json: SEARCH_TOOL_PARAMS.into(),
    }
}

pub fn use_spec() -> ToolSpec {
    ToolSpec {
        name: USE_TOOL_NAME.into(),
        description: USE_TOOL_DESC.into(),
        parameters_json: USE_TOOL_PARAMS.into(),
    }
}

/// `seen` 是 schema 已经在模型上下文里的工具名（见 [`schemas_in_context`]）：
/// 命中它们时只回名字，不重复 dump schema，也不重复描述。
pub fn run_search(
    tools: &Tools,
    exec: &cordis::Context,
    mcp: Option<&Mcp>,
    seen: &HashSet<String>,
    arguments: &str,
    history: &[cordis_base::types::LogEvent],
) -> String {
    let query = parse_query(arguments);
    let limit = parse_limit(arguments);
    let ready = mcp.is_none_or(Mcp::catalog_ready);
    let docs = hidden_index(tools, exec);
    let total_hidden = docs.len();
    if query.is_empty() {
        return compact(json!({
            "results": [],
            "total_hidden_tools": total_hidden,
            "status": if ready { "ready" } else { "partial" },
            "note": "query is required.",
        }));
    }
    // 精确同名命中是重复搜索的逃生舱：永远回完整 schema，不看 `seen`、不看预算。
    // 也压过下面的常驻提示：`mcp_fs__read_file` 点的是那颗 MCP 工具，不是常驻的
    // `read_file`。
    let ranking = tool_index::rank(&docs, &query, limit);
    let resident = match ranking {
        Ranking::Exact(_) => Vec::new(),
        Ranking::Ranked(_) => resident_in_query(&query, &model_tool_names(tools, exec)),
    };
    // 查询**只**点了常驻工具（`job`、`jobs__job`）：模型要的就是它，只回提示，
    // 不附带只沾上这个词的按需命中。还有别的词（`job terminate`）照常搜，配套
    // 的按需工具（`kill_task`）可能正是它要的。
    if query_only_names_resident(&query, &resident) {
        let note = search_note(ready, total_hidden, false, false, &resident, 0, 0, 0);
        let mut out = json!({
            "results": [],
            "total_hidden_tools": total_hidden,
            "status": if ready { "ready" } else { "partial" },
        });
        if let Some(note) = note {
            out["note"] = json!(note);
        }
        return compact(out);
    }
    let (hits, exact) = match ranking {
        Ranking::Exact(i) => (vec![(i, 1.0f32)], true),
        Ranking::Ranked(hits) => (hits, false),
    };
    let mut in_context = 0usize;
    let mut over_budget = 0usize;
    let mut dropped = 0usize;
    let mut used = 0usize;
    let mut groups: Vec<(String, f32, Vec<Value>)> = Vec::new();
    for (i, score) in hits {
        let Some(doc) = docs.get(i) else { continue };
        // 分数只用来排序，不发：模型拿它做不了任何事。
        let row = if !exact && seen.contains(&doc.name) {
            // schema 和描述都在更早那次搜索的结果里：名字就够 use_tool。
            in_context += 1;
            json!({ "tool_name": doc.name, "schema_in_context": true })
        } else {
            let with_schema = json!({
                "tool_name": doc.name,
                "description": truncate_description(&doc.description),
                "input_schema": doc.schema,
            });
            if !exact && used.saturating_add(row_bytes(&with_schema)) > SEARCH_MAX_SCHEMA_BYTES {
                over_budget += 1;
                // 没发 schema 的行不值得再占一大段描述：名字才是 use_tool 要的。
                json!({
                    "tool_name": doc.name,
                    "description": truncate_chars(&doc.description, DEGRADED_DESC_CHARS),
                    "schema_omitted": "budget",
                })
            } else {
                with_schema
            }
        };
        // 降级行同样计进预算：`limit: 255` 灌不出一份超大输出。预算耗尽后连名字
        // 也不再加，note 会说清丢了几条。第一条永远发得出去。
        let bytes = row_bytes(&row);
        if !exact && !groups.is_empty() && used.saturating_add(bytes) > SEARCH_MAX_OUTPUT_BYTES {
            dropped += 1;
            continue;
        }
        used = used.saturating_add(bytes);
        match groups
            .iter_mut()
            .find(|(server, _, _)| server == &doc.group)
        {
            Some(group) => group.2.push(row),
            None => groups.push((doc.group.clone(), score, vec![row])),
        }
    }
    groups.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
    let result_groups: Vec<Value> = groups
        .into_iter()
        .map(|(server, _, tools)| json!({ "server": server, "tools": tools }))
        .collect();
    let note = search_note(
        ready,
        total_hidden,
        result_groups.is_empty(),
        desktop_driver_missing(&query, mcp),
        &resident,
        in_context,
        over_budget,
        dropped,
    );
    let mut out = json!({
        "results": result_groups.clone(),
        "total_hidden_tools": total_hidden,
        "status": if ready { "ready" } else { "partial" },
    });
    if let Some(note) = note {
        out["note"] = json!(note);
    }
    let body = compact(out);
    attach_server_instructions(body, &result_groups, mcp, history)
}

/// When search_tool hits MCP tools, attach that server's full instructions
/// unless they are already in the conversation (a previous search_tool
/// result). The first-round name index does not count as a full injection.
/// Several hits from the same server share one copy. Instructions are not
/// first injected at `use_tool` / `list_resources` / `read_resource` time.
fn attach_server_instructions(
    body: String,
    result_groups: &[Value],
    mcp: Option<&Mcp>,
    history: &[cordis_base::types::LogEvent],
) -> String {
    let Some(mcp) = mcp else {
        return body;
    };
    let wanted: Vec<String> = result_groups
        .iter()
        .filter_map(|g| g.get("server").and_then(Value::as_str))
        .map(str::to_string)
        .collect();
    // result groups include non-MCP buckets ("dynamic", "cordis", …). Only
    // names that actually published instructions will be attached.
    let already = super::resources::instructions_in_context(history);
    let published: std::collections::HashMap<String, String> =
        mcp.published_instructions().into_iter().collect();
    let pending = super::resources::pending_instructions(&wanted, &published, &already);
    super::resources::append_instructions(body, &pending)
}

/// 模型工具表里**已经有**的工具名（`search_tool` / `use_tool` 自己除外）：
/// 和采样器发出去的是同一份（[`Tools::specs_for_model_on`]）。
fn model_tool_names(tools: &Tools, exec: &cordis::Context) -> Vec<String> {
    tools
        .specs_for_model_on(exec)
        .into_iter()
        .map(|s| s.name)
        .filter(|n| !is_meta(n))
        .collect()
}

/// 查询里点名的、其实已经在工具表里的工具。
///
/// 按需目录只收藏起来的工具，常驻的搜不到——模型却常常拿常驻工具的名字来搜：
/// 实测 gpt-6-luna 为了找常驻的 `job` 连搜五次（`job`、`jobs__job`……），每次
/// 都只拿回不相干的命中。点名到的词直接告诉它「已经有了」。
fn resident_in_query(query: &str, resident: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for token in query_tokens(query) {
        if let Some(name) = resident_named(token, resident) {
            if !out.contains(name) {
                out.push(name.clone());
            }
        }
    }
    out
}

/// 查询的每个词都是常驻工具名（[`resident_in_query`] 已经挑出来的那些）。
fn query_only_names_resident(query: &str, resident: &[String]) -> bool {
    let mut tokens = query_tokens(query).peekable();
    tokens.peek().is_some() && tokens.all(|token| resident_named(token, resident).is_some())
}

fn query_tokens(query: &str) -> impl Iterator<Item = &str> {
    query
        .split(|c: char| c.is_whitespace() || ",;\"'`()[]{}".contains(c))
        .map(str::trim)
        .filter(|t| !t.is_empty())
}

/// `token` 点的常驻工具。`jobs__job` 这种照 MCP 公名猜的写法取 `__` 之后那段
/// 再比一次。
fn resident_named<'a>(token: &str, resident: &'a [String]) -> Option<&'a String> {
    let tail = token.rsplit("__").next().unwrap_or(token);
    resident
        .iter()
        .find(|name| name.eq_ignore_ascii_case(token) || name.eq_ignore_ascii_case(tail))
}

/// 桌面类查询的关键词。搜不到东西**又**是这类词时，模型该被告知本机还没装
/// driver —— 这是它唯一会撞上「桌面控制不可用」的地方。
const DESKTOP_QUERY_HINTS: &[&str] = &[
    "desktop",
    "screen",
    "screenshot",
    "click",
    "keyboard",
    "mouse",
    "window",
    "gui",
    "computer",
    "cua",
    "桌面",
    "截图",
    "点击",
    "鼠标",
    "键盘",
    "窗口",
];

/// 查询像在找桌面控制，而 cua-driver 没连上。
fn desktop_driver_missing(query: &str, mcp: Option<&Mcp>) -> bool {
    let query = query.to_lowercase();
    if !DESKTOP_QUERY_HINTS.iter().any(|k| query.contains(k)) {
        return false;
    }
    !mcp.map(Mcp::list).unwrap_or_default().iter().any(|s| {
        s.name == cordis_base::cua::CUA_DRIVER_SERVER && s.enabled && s.ok && !s.tools.is_empty()
    })
}

#[allow(clippy::too_many_arguments)]
fn search_note(
    ready: bool,
    total_hidden: usize,
    empty: bool,
    desktop_driver_missing: bool,
    resident: &[String],
    in_context: usize,
    over_budget: usize,
    dropped: usize,
) -> Option<String> {
    let mut parts: Vec<String> = Vec::new();
    if !resident.is_empty() {
        parts.push(format!(
            "Already in your tool list, so not in this catalog: {}. Call it directly as its own \
             tool call (not through use_tool) instead of searching for it.",
            resident.join(", ")
        ));
    }
    if !ready {
        parts.push("Some MCP servers are still connecting. Results may be incomplete.".into());
    }
    if empty {
        if total_hidden == 0 {
            parts.push(
                "No on-demand tools are available in this session. Enable MCP servers in /mcps."
                    .into(),
            );
        } else if ready {
            parts.push(format!(
                "No tool matched. Tool names and descriptions are English — retry with the server \
                 or capability name (e.g. \"linear issue\", \"canvas\"); {total_hidden} \
                 on-demand tools are registered."
            ));
        }
    }
    if empty && desktop_driver_missing {
        parts.push(
            "Controlling this machine's desktop (click / type / screenshot) needs the cua-driver \
             MCP server, which is not connected. Tell the user to open /computer and press i to \
             install it — Dock does not ship the driver."
                .into(),
        );
    }
    if in_context > 0 {
        parts.push(format!(
            "{in_context} result(s) already have their description and input_schema earlier in \
             this conversation (schema_in_context) — call them with use_tool directly instead of \
             searching again. Search the exact tool name if you must see the schema again."
        ));
    }
    if over_budget > 0 {
        parts.push(format!(
            "{over_budget} result(s) dropped their input_schema to stay inside the output budget \
             (schema_omitted) — narrow the query or lower limit, then search again."
        ));
    }
    if dropped > 0 {
        parts.push(format!(
            "{dropped} further match(es) were left out entirely: the output budget is spent. \
             Narrow the query or lower limit."
        ));
    }
    (!parts.is_empty()).then(|| parts.join(" "))
}

/// 隐藏目录（MCP extras + 这一页的按需本地工具），检索与计数都以它为准。
/// 名单外的不收：`use_tool` 执行时会挡掉，搜出来只会让模型白跑一轮。
fn hidden_index(tools: &Tools, exec: &cordis::Context) -> Vec<IndexedTool> {
    tools
        .specs()
        .iter()
        .filter(|s| tools.hidden_on(exec, &s.name) && !tools.outside_allowlist(exec, &s.name))
        .map(|s| tool_index::index_tool(s, catalog_group(tools, &s.name)))
        .collect()
}

/// 模型上下文里已经有 schema 的工具名。真相源是发给采样器的那份历史
/// （`Sessions::model_history`）：压缩把旧的工具结果换成摘要 / 桩之后解析不出
/// 工具名，schema 自动重新变成"没见过"，不需要任何失效逻辑。
pub fn schemas_in_context(history: &[LogEvent]) -> HashSet<String> {
    let mut out = HashSet::new();
    for event in history {
        let LogEvent::ToolExecute { name, content, .. } = event else {
            continue;
        };
        if name != SEARCH_TOOL_NAME {
            continue;
        }
        let Ok(value) = serde_json::from_str::<Value>(content) else {
            continue;
        };
        let Some(groups) = value.get("results").and_then(|r| r.as_array()) else {
            continue;
        };
        for group in groups {
            let Some(rows) = group.get("tools").and_then(|t| t.as_array()) else {
                continue;
            };
            for row in rows {
                // 只有真的带了 schema 的那次命中才算数：降级行（schema_in_context /
                // schema_omitted）说明 schema 来自更早的某一行，那一行会自己计入。
                if row.get("input_schema").is_none() {
                    continue;
                }
                if let Some(name) = row.get("tool_name").and_then(|n| n.as_str()) {
                    out.insert(name.to_string());
                }
            }
        }
    }
    out
}

pub async fn run_use_tool(tools: &Tools, exec: &cordis::Context, call: ToolCall) -> ToolResult {
    let (tool_name, tool_input) = parse_use_args(&call.arguments);
    if tool_name.is_empty() {
        return tool_result(
            call,
            "tool_name is required. Use search_tool to discover on-demand tools.",
        );
    }
    let resolved = resolve_hidden_name(tools, exec, &tool_name);
    if tools.hidden_on(exec, &resolved) {
        let tool_input = match tool_input {
            Ok(input) => input,
            Err(why) => {
                let mut result = tool_result(call, format!("Error: {why}"));
                result.is_error = true;
                return result;
            }
        };
        let inner = ToolCall {
            id: call.id.clone(),
            name: resolved,
            arguments: tool_input,
        };
        let mut result = tools.execute_on(exec, inner).await;
        result.name = USE_TOOL_NAME.into();
        result.content = cap_use_tool_output(&result.call_id, result.content).await;
        return result;
    }
    if is_first_class_tool(tools, exec, &tool_name) {
        return tool_result(
            call,
            format!(
                "`{tool_name}` is a first-class tool, not an on-demand tool. \
                 Call `{tool_name}` directly as its own tool call instead of \
                 routing it through `use_tool`."
            ),
        );
    }
    tool_result(
        call,
        format!(
            "'{tool_name}' is not an enabled on-demand tool. \
             Use `{SEARCH_TOOL_NAME}` to discover available tools and copy \
             tool_name from the result. Never guess parameter names."
        ),
    )
}

/// 一台已启用、已连上的服务器，以及它启用的工具公名（排序、去重）。
pub(super) struct ServerTools {
    pub name: String,
    pub tools: Vec<String>,
}

/// 模型对一台服务器知道多少：工具总数，加上提醒里铺开的那些名字（小服务器是全部，
/// 折叠的大服务器只有前 [`MAX_NAMES_PER_SERVER`] 个）。比的就是模型实际看到的东西。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Seen {
    pub total: usize,
    pub names: Vec<String>,
}

impl Seen {
    fn of(tools: &[String]) -> Self {
        Seen {
            total: tools.len(),
            names: tools[..tools.len().min(MAX_NAMES_PER_SERVER)].to_vec(),
        }
    }

    fn folded(&self) -> bool {
        self.total > MAX_NAMES_PER_SERVER
    }
}

/// 一个会话已经知道的工具，按服务器分组。增量按组比较。
pub(super) type Announced = std::collections::BTreeMap<String, Seen>;

/// 完整清单那条提醒的开头。
const FULL_HEADING: &str = "MCP 工具：\n";
const ADDED: &str = "MCP 工具新增";
const REMOVED: &str = "MCP 工具移除";
const CHANGED: &str = "MCP 工具变动";
const MORE: &str = "…（其余用 search_tool 搜）";
const WHOLE_SERVER: &str = "（整台服务器）";

fn reminder_body(text: &str) -> &str {
    let text = text.trim();
    text.strip_prefix("<system-reminder>")
        .and_then(|t| t.strip_suffix("</system-reminder>"))
        .map(str::trim)
        .unwrap_or(text)
}

/// 这条系统提醒是不是 MCP 工具清单（完整的或增量的）。按开头认，引用了这段文字的
/// 别的提醒（工具输出、摘要）不算。
pub(super) fn is_mcp_reminder(text: &str) -> bool {
    let body = reminder_body(text);
    body.starts_with(FULL_HEADING)
        || [ADDED, REMOVED, CHANGED]
            .iter()
            .any(|h| body.starts_with(&format!("{h}：")))
}

/// 按顺序重放模型看得到的那几条 MCP 提醒，得出它现在知道哪些工具。
///
/// 不另外记：撤回到清单之前、压缩掉了，历史里没有了，模型也就不知道了；
/// Dock 重启、换页重开，历史还在，就照样知道。认不出的行跳过。
pub(super) fn announced_from_history<S: AsRef<str>>(texts: &[S]) -> Announced {
    let mut known = Announced::new();
    for text in texts {
        let body = reminder_body(text.as_ref());
        if let Some(rest) = body.strip_prefix(FULL_HEADING) {
            known.clear();
            for entry in rest.lines().filter_map(|l| l.strip_prefix("- ")) {
                if let Some((name, seen)) = parse_server_body(entry) {
                    known.insert(name, seen);
                }
            }
            continue;
        }
        let mut heading = "";
        for line in body.lines() {
            if let Some(h) = line
                .strip_suffix("：")
                .filter(|h| [ADDED, REMOVED, CHANGED].contains(h))
            {
                heading = h;
                continue;
            }
            let Some(entry) = line.strip_prefix("- ") else {
                continue;
            };
            match heading {
                ADDED | CHANGED => match parse_server_body(entry) {
                    Some((name, seen)) => {
                        known.insert(name, seen);
                    }
                    None => add_name(&mut known, entry),
                },
                REMOVED => match entry.strip_suffix(WHOLE_SERVER) {
                    Some(server) => {
                        known.remove(server);
                    }
                    None => remove_name(&mut known, entry),
                },
                _ => {}
            }
        }
    }
    known
}

/// [`server_body`] 的逆：`server（N 个）：a、b[…（其余用 search_tool 搜）]`。
fn parse_server_body(entry: &str) -> Option<(String, Seen)> {
    let (name, rest) = entry.split_once('（')?;
    let (total, names) = rest.split_once(" 个）：")?;
    let total = total.parse().ok()?;
    let names = names.strip_suffix(MORE).unwrap_or(names);
    let names = names
        .split('、')
        .filter(|n| !n.is_empty())
        .map(str::to_string)
        .collect();
    Some((name.to_string(), Seen { total, names }))
}

/// 小服务器上单独新增的一个工具名（`mcp_server__tool`）。
fn add_name(known: &mut Announced, name: &str) {
    let Some((server, _)) = split_mcp_public_name(name) else {
        return;
    };
    let seen = known.entry(server.to_string()).or_default();
    if !seen.names.iter().any(|n| n == name) {
        seen.names.push(name.to_string());
        seen.names.sort();
    }
    seen.total = seen.names.len();
}

fn remove_name(known: &mut Announced, name: &str) {
    let Some((server, _)) = split_mcp_public_name(name) else {
        return;
    };
    if let Some(seen) = known.get_mut(server) {
        seen.names.retain(|n| n != name);
        seen.total = seen.names.len();
        if seen.names.is_empty() {
            known.remove(server);
        }
    }
}

/// 单台服务器最多铺开几个名字。第三方服务器一次挂几百个工具时，第一轮只列
/// 前 `MAX_NAMES_PER_SERVER` 个，其余按关键词走 `search_tool`，不刷屏。
const MAX_NAMES_PER_SERVER: usize = 12;

pub(super) fn visible_servers(list: &[McpStatus]) -> Vec<ServerTools> {
    list.iter()
        .filter(|s| s.enabled && s.ok)
        .map(|s| {
            let mut tools: Vec<String> = s
                .tools
                .iter()
                .filter(|t| t.enabled)
                .map(|t| t.public_name.clone())
                .collect();
            tools.sort();
            tools.dedup();
            ServerTools {
                name: s.name.clone(),
                tools,
            }
        })
        .filter(|s| !s.tools.is_empty())
        .collect()
}

#[cfg(test)]
pub(super) fn snapshot_servers(servers: &[ServerTools]) -> Announced {
    servers
        .iter()
        .map(|s| (s.name.clone(), Seen::of(&s.tools)))
        .collect()
}

/// 内置服务器的用途一句话。名字之外只留这一行，第三方服务器不编说明。
fn builtin_hint(server: &str) -> Option<&'static str> {
    match server {
        cordis_base::config::BROWSER_MCP_SERVER => Some(
            "Dock 自带的 Chromium 浏览器：打开网页、点选、填表、读动态页面、截图；要登录 / 验证码的请用户在浏览器面板接手。",
        ),
        cordis_base::config::WHITEBOARD_MCP_SERVER => Some(
            "项目白板（Excalidraw）：画流程图、架构图、原型草图；改之前先 whiteboard_read。",
        ),
        cordis_base::cua::CUA_DRIVER_SERVER => {
            Some("本机桌面操作：会动用户的电脑，用户要求时才用。")
        }
        _ => None,
    }
}

/// `server（N 个）：name、name…`，超过上限就截断。不含行首 `- `。
fn server_body(server: &ServerTools) -> String {
    let shown = server.tools.len().min(MAX_NAMES_PER_SERVER);
    let mut body = format!(
        "{}（{} 个）：{}",
        server.name,
        server.tools.len(),
        server.tools[..shown].join("、")
    );
    if server.tools.len() > shown {
        body.push_str(MORE);
    }
    if let Some(hint) = builtin_hint(&server.name) {
        body.push_str("\n  ");
        body.push_str(hint);
    }
    body
}

fn section(text: &mut String, heading: &str, entries: &[String]) {
    if entries.is_empty() {
        return;
    }
    if !text.is_empty() {
        text.push('\n');
    }
    text.push_str(heading);
    text.push_str("：\n");
    for entry in entries {
        text.push_str("- ");
        text.push_str(entry);
        text.push('\n');
    }
}

/// 名字集合变了才发一条：第一次（旧集合为空）列全量，之后只列新增 / 移除；
/// 单台服务器超过 [`MAX_NAMES_PER_SERVER`] 个工具时按服务器折叠。
///
/// schema 由 `search_tool` 按名字取，描述留在各工具自己的 spec 里；
/// `search_tool` 的按需名单从不收录 MCP 名字，所以这里不存在重复。
pub(super) fn build_delta_reminder(old: &Announced, new: &[ServerTools]) -> Option<String> {
    if old.is_empty() {
        if new.is_empty() {
            return None;
        }
        let mut text = String::from(FULL_HEADING);
        for server in new {
            text.push_str("- ");
            text.push_str(&server_body(server));
            text.push('\n');
        }
        return Some(text.trim_end().to_string());
    }

    let mut added: Vec<String> = Vec::new();
    let mut removed: Vec<String> = Vec::new();
    let mut changed: Vec<String> = Vec::new();
    let new_names: std::collections::HashMap<&str, &Vec<String>> =
        new.iter().map(|s| (s.name.as_str(), &s.tools)).collect();
    for server in new {
        match old.get(&server.name) {
            // 整台服务器是新的：连名字带服务器名和用途说明一起发。首轮之后才连上的
            // 小服务器（浏览器、cua 常见）也要带 `builtin_hint`，不能拆成光秃秃的
            // 单个工具名。
            None => added.push(server_body(server)),
            Some(prev) if prev != &Seen::of(&server.tools) => {
                if prev.folded() || server.tools.len() > MAX_NAMES_PER_SERVER {
                    changed.push(server_body(server));
                } else {
                    let before: std::collections::HashSet<&str> =
                        prev.names.iter().map(String::as_str).collect();
                    let now: std::collections::HashSet<&str> =
                        server.tools.iter().map(String::as_str).collect();
                    added.extend(
                        server
                            .tools
                            .iter()
                            .filter(|name| !before.contains(name.as_str()))
                            .cloned(),
                    );
                    removed.extend(
                        prev.names
                            .iter()
                            .filter(|name| !now.contains(name.as_str()))
                            .cloned(),
                    );
                }
            }
            Some(_) => {}
        }
    }
    for (name, seen) in old
        .iter()
        .filter(|(name, _)| !new_names.contains_key(name.as_str()))
    {
        // 小服务器照名字报，大服务器折叠成一行，免得断开时再刷一遍几百条。
        if seen.folded() {
            removed.push(format!("{name}{WHOLE_SERVER}"));
        } else {
            removed.extend(seen.names.iter().cloned());
        }
    }
    if added.is_empty() && removed.is_empty() && changed.is_empty() {
        return None;
    }
    let mut text = String::new();
    section(&mut text, ADDED, &added);
    section(&mut text, REMOVED, &removed);
    section(&mut text, CHANGED, &changed);
    Some(text.trim_end().to_string())
}

fn catalog_group(tools: &Tools, name: &str) -> String {
    if let Some((server, _)) = split_mcp_public_name(name) {
        return server.to_string();
    }
    if tools.is_dynamic(name) {
        return "dynamic".into();
    }
    match name {
        n if n.starts_with("cordis_") => "cordis".into(),
        n if n.starts_with("canvas_") => "canvas".into(),
        "list_agents" | "interrupt_agent" => "subagents".into(),
        "kill_task" => "jobs".into(),
        n if n.starts_with("scheduler_") => "scheduler".into(),
        n if n.starts_with("memory_") => "memory".into(),
        "monitor" => "monitor".into(),
        "update_goal" => "goal".into(),
        "lsp" => "lsp".into(),
        "skill" => "skills".into(),
        "workflow" => "workflow".into(),
        _ => "dock".into(),
    }
}

fn parse_query(arguments: &str) -> String {
    let v: Value = serde_json::from_str(arguments).unwrap_or(Value::Null);
    v.get("query")
        .and_then(|q| q.as_str())
        .unwrap_or(arguments.trim())
        .trim()
        .to_string()
}

fn parse_limit(arguments: &str) -> usize {
    let v: Value = serde_json::from_str(arguments).unwrap_or(Value::Null);
    v.get("limit")
        .and_then(|n| n.as_u64())
        .map(|n| n as usize)
        .filter(|n| *n > 0)
        .unwrap_or(DEFAULT_SEARCH_LIMIT)
        .min(MAX_SEARCH_LIMIT)
}

/// `use_tool` 的 `(tool_name, tool_input 的 JSON 文本)`。`tool_input` 不是 JSON 对象时回
/// `Err(说明)`、不执行：以前坏 JSON 被悄悄换成 `{}` 发出去，目标工具拿着空参数照跑。
fn parse_use_args(arguments: &str) -> (String, Result<String, String>) {
    let v: Value = serde_json::from_str(arguments).unwrap_or(Value::Null);
    let name = v
        .get("tool_name")
        .and_then(|n| n.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    let input = match v.get("tool_input") {
        Some(Value::Object(map)) => Ok(Value::Object(map.clone()).to_string()),
        None | Some(Value::Null) => Ok("{}".into()),
        // 字符串形式的参数对象（以前就认）。
        Some(Value::String(s)) => match serde_json::from_str::<Value>(s) {
            Ok(Value::Object(_)) => Ok(s.clone()),
            Ok(_) => Err(
                "tool_input must be a JSON object with the tool's arguments, \
                 not a string holding some other JSON value."
                    .to_string(),
            ),
            Err(e) => Err(format!(
                "tool_input is a string that is not valid JSON ({e}). Nothing was run. \
                 Pass tool_input as a JSON object, not as a string."
            )),
        },
        Some(_) => Err("tool_input must be a JSON object with the tool's arguments.".to_string()),
    };
    (name, input)
}

fn resolve_hidden_name(tools: &Tools, exec: &cordis::Context, name: &str) -> String {
    if tools.hidden_on(exec, name) || is_mcp_public_name(name) {
        return name.to_string();
    }
    if let Some((server, tool)) = name.split_once("__") {
        let public = public_tool_name(server, tool);
        if tools.hidden_on(exec, &public) {
            return public;
        }
    }
    name.to_string()
}

fn is_first_class_tool(tools: &Tools, exec: &cordis::Context, name: &str) -> bool {
    if is_meta(name) {
        return false;
    }
    workspace::handles(name)
        || tools
            .specs()
            .iter()
            .any(|s| s.name == name && !tools.hidden_on(exec, name))
}

fn is_meta(name: &str) -> bool {
    name == SEARCH_TOOL_NAME || name == USE_TOOL_NAME
}

/// 超帽的输出先落盘再截断，模型能按路径把剩下的捞回来（Grok `mcp_truncate`
/// 同款）。写盘失败退回纯截断，不要因为磁盘问题让工具调用失败。
/// 字节兜底帽 + 溢出落盘。实现搬去了 `cordis_base::tool_output`，内置工具与
/// `use_tool` 共用同一套语义和同一个落盘目录（`$DOCK_HOME/tool-output/`）。
async fn cap_use_tool_output(call_id: &str, content: String) -> String {
    let budget = cordis_base::tool_output::Budget::opaque(USE_TOOL_MAX_OUTPUT_BYTES);
    cordis_base::tool_output::cap_bytes(call_id, content, &budget).await
}

/// 预算按**实际发出去的**紧凑 JSON 计。算的是命中行本身，分组外壳不计——
/// 所以整份输出会比预算略大一点，但拦得住"一次 `limit: 255` 把目录灌进历史"。
fn row_bytes(row: &Value) -> usize {
    row.to_string().len()
}

/// 紧凑 JSON：结果留在历史里、之后每轮重发，缩进换行全是白花的 token（实测
/// 一次搜索的缩进占了四分之一）。模型读紧凑 JSON 没有障碍。
fn compact(v: Value) -> String {
    v.to_string()
}

fn truncate_description(s: &str) -> String {
    truncate_chars(s, MAX_DESC_CHARS)
}

fn truncate_chars(s: &str, max: usize) -> String {
    const SUFFIX: &str = "\u{2026} [truncated]";
    if s.chars().count() <= max {
        return s.to_string();
    }
    let budget = max.saturating_sub(SUFFIX.chars().count());
    format!("{}{SUFFIX}", s.chars().take(budget).collect::<String>())
}

#[cfg(test)]
mod tests {
    fn run_search_for_test(
        tools: &Tools,
        exec: &cordis::Context,
        mcp: Option<&Mcp>,
        seen: &HashSet<String>,
        arguments: &str,
    ) -> String {
        run_search(tools, exec, mcp, seen, arguments, &[])
    }

    use super::*;
    use crate::tools::registry::tool_result;
    use std::sync::Arc;

    fn stub_body() -> crate::tools::registry::ToolBody {
        Arc::new(|call| Box::pin(async move { tool_result(call, "pong") }))
    }

    fn spec(name: &str, desc: &str) -> ToolSpec {
        ToolSpec {
            name: name.into(),
            description: desc.into(),
            parameters_json: r#"{"type":"object"}"#.into(),
        }
    }

    /// 干净上下文：没有任何 schema 发过。
    fn seen() -> HashSet<String> {
        HashSet::new()
    }

    /// 把一次 search 的输出当成历史里的工具结果。
    fn search_row(content: &str) -> LogEvent {
        LogEvent::ToolExecute {
            id: "call-1".into(),
            name: SEARCH_TOOL_NAME.into(),
            arguments: r#"{"query":"linear issue"}"#.into(),
            content: content.into(),
            images: Vec::new(),
            is_error: false,
        }
    }

    /// 没装 driver 时，模型搜桌面工具只会得到空结果；note 得把下一步说出来，
    /// 否则它只能回一句「我没有这个能力」。
    #[test]
    fn empty_desktop_search_points_at_the_computer_cockpit() {
        let ctx = cordis::Context::new();
        let tools = Tools::echo(ctx);
        let _a = tools
            .register_mcp(spec("mcp_linear__save_issue", "save an issue"), stub_body())
            .unwrap();

        let out = run_search_for_test(
            &tools,
            &cordis::Context::new(),
            None,
            &seen(),
            r#"{"query":"click desktop window"}"#,
        );
        assert!(out.contains("/computer"), "{out}");
        assert!(out.contains("cua-driver"), "{out}");

        // 非桌面类查询不该被这句噪音污染。
        let other = run_search_for_test(
            &tools,
            &cordis::Context::new(),
            None,
            &seen(),
            r#"{"query":"zzzz nothing"}"#,
        );
        assert!(!other.contains("/computer"), "{other}");
    }

    #[test]
    fn search_groups_by_server_and_exact_match() {
        let ctx = cordis::Context::new();
        let tools = Tools::echo(ctx);
        let _a = tools
            .register_mcp(spec("mcp_linear__save_issue", "save an issue"), stub_body())
            .unwrap();
        let _b = tools
            .register_mcp(spec("mcp_linear__list_issues", "list issues"), stub_body())
            .unwrap();
        let _c = tools
            .register_mcp(
                spec("mcp_github__create_issue", "create a github issue"),
                stub_body(),
            )
            .unwrap();
        let exact = run_search_for_test(
            &tools,
            &cordis::Context::new(),
            None,
            &seen(),
            r#"{"query":"mcp_linear__save_issue"}"#,
        );
        assert!(exact.contains("mcp_linear__save_issue"), "{exact}");
        assert!(!exact.contains("mcp_github__create_issue"), "{exact}");
        let ranked = run_search_for_test(
            &tools,
            &cordis::Context::new(),
            None,
            &seen(),
            r#"{"query":"linear issue"}"#,
        );
        assert!(ranked.contains("\"server\":\"linear\""), "{ranked}");
        assert!(ranked.contains("total_hidden_tools"), "{ranked}");
    }

    /// 两颗带胖 schema 的 MCP 工具，够看出去掉 schema 后的体积差。
    fn fat_tools(tools: &Tools) -> Vec<cordis::Disposable> {
        let schema = |field: &str| {
            format!(
                r#"{{"type":"object","properties":{{"{field}":{{"type":"string","description":"{}"}}}},"required":["{field}"]}}"#,
                "d".repeat(400)
            )
        };
        vec![
            tools
                .register_mcp(
                    ToolSpec {
                        name: "mcp_linear__save_issue".into(),
                        description: "Save an issue".into(),
                        parameters_json: schema("issue_id"),
                    },
                    stub_body(),
                )
                .unwrap(),
            tools
                .register_mcp(
                    ToolSpec {
                        name: "mcp_linear__list_issues".into(),
                        description: "List issues".into(),
                        parameters_json: schema("team_id"),
                    },
                    stub_body(),
                )
                .unwrap(),
        ]
    }

    #[test]
    fn search_omits_schema_when_already_in_context() {
        let ctx = cordis::Context::new();
        let tools = Tools::echo(ctx);
        let _fat = fat_tools(&tools);
        let args = r#"{"query":"issue"}"#;

        let first = run_search_for_test(&tools, &cordis::Context::new(), None, &seen(), args);
        assert!(first.contains("input_schema"), "{first}");

        let seen_after = schemas_in_context(&[search_row(&first)]);
        assert!(seen_after.contains("mcp_linear__save_issue"), "{first}");

        let second = run_search_for_test(&tools, &cordis::Context::new(), None, &seen_after, args);
        let rows = |out: &str| serde_json::from_str::<Value>(out).unwrap()["results"].to_string();
        assert!(!rows(&second).contains("input_schema"), "{second}");
        assert!(second.contains("\"schema_in_context\":true"), "{second}");
        // 名字还在，模型照样能 use_tool。
        assert!(second.contains("mcp_linear__save_issue"), "{second}");
        assert!(
            second.contains("already have their description and input_schema"),
            "{second}"
        );
        // 省下来的是 schema 那一坨，跟 note 的长短无关。
        let rows_len = |out: &str| rows(out).len();
        assert!(
            rows_len(&second) * 3 < rows_len(&first),
            "重复搜索应显著变小：{} → {}",
            rows_len(&first),
            rows_len(&second)
        );
    }

    #[test]
    fn exact_name_search_always_returns_schema() {
        let ctx = cordis::Context::new();
        let tools = Tools::echo(ctx);
        let _fat = fat_tools(&tools);
        let mut already = HashSet::new();
        already.insert("mcp_linear__save_issue".to_string());
        let exact = run_search_for_test(
            &tools,
            &cordis::Context::new(),
            None,
            &already,
            r#"{"query":"mcp_linear__save_issue"}"#,
        );
        assert!(exact.contains("input_schema"), "{exact}");
        assert!(!exact.contains("schema_in_context"), "{exact}");
        // 去掉 server 前缀的本名同样是逃生舱。
        let raw = run_search_for_test(
            &tools,
            &cordis::Context::new(),
            None,
            &already,
            r#"{"query":"save_issue"}"#,
        );
        assert!(raw.contains("input_schema"), "{raw}");
    }

    #[test]
    fn compacted_history_restores_full_schema() {
        let ctx = cordis::Context::new();
        let tools = Tools::echo(ctx);
        let _fat = fat_tools(&tools);
        let args = r#"{"query":"issue"}"#;
        let first = run_search_for_test(&tools, &cordis::Context::new(), None, &seen(), args);

        // 压缩把工具结果换成桩文本：解析不出工具名，schema 重新算"没见过"。
        let stub = search_row("Tool call omitted for brevity");
        assert!(schemas_in_context(&[stub]).is_empty());

        // 降级行本身不算"发过 schema"。
        let second = run_search_for_test(
            &tools,
            &cordis::Context::new(),
            None,
            &schemas_in_context(&[search_row(&first)]),
            args,
        );
        assert!(
            schemas_in_context(&[search_row(&second)]).is_empty(),
            "{second}"
        );
    }

    #[test]
    fn search_output_respects_byte_budget() {
        let ctx = cordis::Context::new();
        let tools = Tools::echo(ctx);
        let big = format!(
            r#"{{"type":"object","properties":{{"payload":{{"type":"string","description":"{}"}}}}}}"#,
            "p".repeat(1500)
        );
        let _keeps: Vec<_> = (0..60)
            .map(|i| {
                tools
                    .register_mcp(
                        ToolSpec {
                            name: format!("mcp_probe__job_{i}"),
                            description: "probe catalog job".into(),
                            parameters_json: big.clone(),
                        },
                        stub_body(),
                    )
                    .unwrap()
            })
            .collect();
        let out = run_search_for_test(
            &tools,
            &cordis::Context::new(),
            None,
            &seen(),
            r#"{"query":"probe job","limit":255}"#,
        );
        let parsed: Value = serde_json::from_str(&out).expect("JSON 仍然合法");
        // 不封顶的话 60 × 1.5KB schema 就是 90KB+；降级行也计进预算，总量咬住 20KB。
        assert!(
            out.len() < SEARCH_MAX_OUTPUT_BYTES + 2_000,
            "预算应挡住整份目录：{}",
            out.len()
        );
        assert!(out.contains("\"schema_omitted\":\"budget\""), "{out}");
        assert!(out.contains("narrow the query"), "{out}");
        // 降级的只是 schema，工具名一条不少。
        let rows: usize = parsed["results"]
            .as_array()
            .unwrap()
            .iter()
            .map(|g| g["tools"].as_array().unwrap().len())
            .sum();
        assert_eq!(rows, 60, "{out}");
    }

    #[test]
    fn budget_drops_tail_matches_and_says_so() {
        let ctx = cordis::Context::new();
        let tools = Tools::echo(ctx);
        let _keeps: Vec<_> = (0..255)
            .map(|i| {
                tools
                    .register_mcp(
                        spec(&format!("mcp_probe__job_{i}"), "probe catalog job"),
                        stub_body(),
                    )
                    .unwrap()
            })
            .collect();
        let out = run_search_for_test(
            &tools,
            &cordis::Context::new(),
            None,
            &seen(),
            r#"{"query":"probe job","limit":255}"#,
        );
        let parsed: Value = serde_json::from_str(&out).expect("JSON 仍然合法");
        assert!(out.len() < SEARCH_MAX_OUTPUT_BYTES * 3 / 2, "{}", out.len());
        let rows: usize = parsed["results"]
            .as_array()
            .unwrap()
            .iter()
            .map(|g| g["tools"].as_array().unwrap().len())
            .sum();
        assert!(rows > 0 && rows < 255, "整批发不下，应只发一部分：{rows}");
        assert!(out.contains("were left out entirely"), "{out}");
    }

    #[test]
    fn zero_hits_note_points_at_the_next_move() {
        let ctx = cordis::Context::new();
        let tools = Tools::echo(ctx);
        let _fat = fat_tools(&tools);
        // 中文查询：英文描述的目录打不中，note 要给出下一步。
        let miss = run_search_for_test(
            &tools,
            &cordis::Context::new(),
            None,
            &seen(),
            r#"{"query":"定时任务"}"#,
        );
        assert!(miss.contains("\"results\":[]"), "{miss}");
        assert!(miss.contains("No tool matched"), "{miss}");
        assert!(miss.contains("2 on-demand tools are registered"), "{miss}");
    }

    fn server(name: &str, tools: &[&str]) -> ServerTools {
        ServerTools {
            name: name.into(),
            tools: tools.iter().map(|s| s.to_string()).collect(),
        }
    }

    /// 第一次列全量名字；之后只发新增 / 移除；内置服务器留一句用途。
    #[test]
    fn delta_reminder_lists_names_and_keeps_builtin_hints() {
        let empty = Announced::new();
        let servers = vec![
            server("browser", &["mcp_browser__browser_click"]),
            server("probe", &["mcp_probe__ping", "mcp_probe__pong"]),
        ];
        let text = build_delta_reminder(&empty, &servers).unwrap();
        assert!(text.contains("MCP 工具："), "{text}");
        assert!(text.contains("mcp_probe__ping"), "{text}");
        assert!(text.contains("mcp_browser__browser_click"), "{text}");
        assert!(
            text.contains("Dock 自带的 Chromium 浏览器"),
            "内置服务器要留一句什么时候用：{text}"
        );

        // 首轮之后才连上的小服务器：整台是新的，服务器名和用途说明都要在。
        let before = snapshot_servers(&[server("probe", &["mcp_probe__ping"])]);
        let late = vec![
            server("browser", &["mcp_browser__browser_click"]),
            server("probe", &["mcp_probe__ping"]),
        ];
        let late_delta = build_delta_reminder(&before, &late).unwrap();
        assert!(
            late_delta.contains("browser（1 个）：mcp_browser__browser_click"),
            "晚连上的服务器不能被拆成单个工具名：{late_delta}"
        );
        assert!(
            late_delta.contains("Dock 自带的 Chromium 浏览器"),
            "晚连上的内置服务器也要带用途说明：{late_delta}"
        );

        let old = snapshot_servers(&servers);
        let changed = vec![
            server("browser", &["mcp_browser__browser_click"]),
            server("probe", &["mcp_probe__pong", "mcp_foo__bar"]),
        ];
        let delta = build_delta_reminder(&old, &changed).unwrap();
        assert!(delta.contains("MCP 工具新增："), "{delta}");
        assert!(delta.contains("mcp_foo__bar"), "{delta}");
        assert!(delta.contains("MCP 工具移除："), "{delta}");
        assert!(delta.contains("mcp_probe__ping"), "{delta}");
        assert!(
            !delta.contains("mcp_probe__pong"),
            "没变的名字不进增量：{delta}"
        );
        assert!(
            !delta.contains("browser"),
            "没变的服务器整个不进增量：{delta}"
        );

        let gone = build_delta_reminder(&old, &[]).unwrap();
        assert!(gone.contains("MCP 工具移除："), "{gone}");
        assert!(gone.contains("mcp_probe__ping"), "{gone}");
        assert!(build_delta_reminder(&old, &servers).is_none());
    }

    /// 一台服务器挂几百个工具时，第一轮只铺前几个名字，其余按关键词搜。
    #[test]
    fn delta_reminder_folds_a_wide_server() {
        let names: Vec<String> = (0..MAX_NAMES_PER_SERVER + 3)
            .map(|i| format!("mcp_big__tool_{i:02}"))
            .collect();
        let refs: Vec<&str> = names.iter().map(String::as_str).collect();
        let servers = vec![server("big", &refs)];
        let text = build_delta_reminder(&Announced::new(), &servers).unwrap();
        assert!(
            text.contains(&format!("big（{} 个）", names.len())),
            "{text}"
        );
        assert!(text.contains("mcp_big__tool_00"), "{text}");
        assert!(text.contains("其余用 search_tool 搜"), "{text}");
        assert!(!text.contains("mcp_big__tool_12"), "{text}");

        let old = snapshot_servers(&servers);
        let mut more = names.clone();
        more.push("mcp_big__zzz".into());
        let more_refs: Vec<&str> = more.iter().map(String::as_str).collect();
        let delta = build_delta_reminder(&old, &[server("big", &more_refs)]).unwrap();
        assert!(delta.contains("MCP 工具变动："), "{delta}");
        assert!(delta.contains("其余用 search_tool 搜"), "{delta}");
        assert!(
            !delta.contains("mcp_big__zzz"),
            "折叠的服务器不逐条铺：{delta}"
        );
    }

    /// 从历史反推的状态要和发提醒时用的一致：一串变化里每一步都是。不一致的话，
    /// 下一轮会多发（误报变动）或漏发。
    #[test]
    fn history_replays_to_what_was_announced() {
        let big =
            |n: usize| -> Vec<String> { (0..n).map(|i| format!("mcp_big__tool_{i:02}")).collect() };
        fn refs(v: &[String]) -> Vec<&str> {
            v.iter().map(String::as_str).collect()
        }
        let (b15, b16) = (big(15), big(16));
        let steps: Vec<Vec<ServerTools>> = vec![
            vec![server("browser", &["mcp_browser__browser_click"])],
            vec![
                server("browser", &["mcp_browser__browser_click"]),
                server("probe", &["mcp_probe__ping", "mcp_probe__pong"]),
            ],
            vec![
                server("browser", &["mcp_browser__browser_click"]),
                server("probe", &["mcp_probe__pong", "mcp_probe__zap"]),
                server("big", &refs(&b15)),
            ],
            vec![
                server("probe", &["mcp_probe__pong", "mcp_probe__zap"]),
                server("big", &refs(&b16)),
            ],
            vec![server("probe", &["mcp_probe__zap"])],
            vec![],
            vec![
                server("browser", &["mcp_browser__browser_click"]),
                server("big", &refs(&b15)),
            ],
        ];
        let mut history: Vec<String> =
            vec!["<system-reminder>\n不相干的提醒\n</system-reminder>".into()];
        for (i, servers) in steps.iter().enumerate() {
            let known = announced_from_history(&history);
            if let Some(text) = build_delta_reminder(&known, servers) {
                history.push(format!("<system-reminder>\n{text}\n</system-reminder>"));
            }
            let replayed = announced_from_history(&history);
            assert_eq!(
                replayed,
                snapshot_servers(servers),
                "第 {i} 步：{history:#?}"
            );
            assert!(
                build_delta_reminder(&replayed, servers).is_none(),
                "第 {i} 步没变化还要发：{history:#?}"
            );
        }
        assert!(history.iter().skip(1).all(|t| is_mcp_reminder(t)));
        assert!(!is_mcp_reminder(
            "<system-reminder>\n[bash]\nMCP 工具：引用\n</system-reminder>"
        ));
    }

    #[tokio::test]
    async fn use_tool_dispatches_and_steers_native() {
        let ctx = cordis::Context::new();
        let tools = Tools::echo(ctx.clone());
        let _mcp = tools
            .register_mcp(spec("mcp_probe__ping", "ping"), stub_body())
            .unwrap();
        let ok = run_use_tool(
            &tools,
            &ctx,
            ToolCall {
                id: "1".into(),
                name: USE_TOOL_NAME.into(),
                arguments: r#"{"tool_name":"mcp_probe__ping","tool_input":{}}"#.into(),
            },
        )
        .await;
        assert_eq!(ok.name, USE_TOOL_NAME);
        assert_eq!(ok.content, "pong");

        let grok_style = run_use_tool(
            &tools,
            &ctx,
            ToolCall {
                id: "2".into(),
                name: USE_TOOL_NAME.into(),
                arguments: r#"{"tool_name":"probe__ping","tool_input":{}}"#.into(),
            },
        )
        .await;
        assert_eq!(grok_style.content, "pong");

        let native = run_use_tool(
            &tools,
            &ctx,
            ToolCall {
                id: "3".into(),
                name: USE_TOOL_NAME.into(),
                arguments: r#"{"tool_name":"bash","tool_input":{}}"#.into(),
            },
        )
        .await;
        assert!(native.content.contains("first-class tool"), "{native:?}");
        assert!(native.content.contains("bash"), "{native:?}");
    }

    /// `tool_input` 必须是 JSON 对象（或装着 JSON 对象的字符串）；别的形状报错、不执行。
    #[test]
    fn use_tool_input_shapes_models_actually_send() {
        let input = |args: &str| parse_use_args(args).1;
        assert_eq!(
            input(r#"{"tool_name":"t","tool_input":{"code":"1"}}"#).unwrap(),
            r#"{"code":"1"}"#
        );
        assert_eq!(
            input(r#"{"tool_name":"t","tool_input":"{\"code\":\"1\"}"}"#).unwrap(),
            r#"{"code":"1"}"#
        );
        assert_eq!(input(r#"{"tool_name":"t"}"#).unwrap(), "{}");
        assert_eq!(
            input(r#"{"tool_name":"t","tool_input":null}"#).unwrap(),
            "{}"
        );
        // 字符串里是坏 JSON：说清楚，不发出去。
        let bad = input(r#"{"tool_name":"t","tool_input":"{\"code\": \"a \\' b\"}"}"#).unwrap_err();
        assert!(bad.contains("not valid JSON"), "{bad}");
        assert!(input(r#"{"tool_name":"t","tool_input":"[1]"}"#).is_err());
        assert!(input(r#"{"tool_name":"t","tool_input":[1]}"#).is_err());
    }

    #[tokio::test]
    async fn use_tool_reports_a_broken_tool_input_instead_of_running_with_nothing() {
        let ctx = cordis::Context::new();
        let tools = Tools::echo(ctx.clone());
        let _mcp = tools
            .register_mcp(spec("mcp_probe__ping", "ping"), stub_body())
            .unwrap();
        let out = run_use_tool(
            &tools,
            &ctx,
            ToolCall {
                id: "1".into(),
                name: USE_TOOL_NAME.into(),
                arguments:
                    r#"{"tool_name":"mcp_probe__ping","tool_input":"{\"code\": 1 \"x\": 2}"}"#
                        .into(),
            },
        )
        .await;
        assert!(out.is_error, "{out:?}");
        assert!(out.content.contains("not valid JSON"), "{out:?}");
        assert_ne!(out.content, "pong", "must not run the tool with {{}}");
    }

    /// 实测会话的目录：常驻 `job` / `bash`，按需 `kill_task`，外加几颗描述里碰巧
    /// 带 "job" 的桌面 / 设计工具。
    fn job_catalog(tools: &Tools) -> Vec<cordis::Disposable> {
        let noise = "Replay a recorded trajectory of desktop actions turn by turn, \
                     re-invoking each recorded step through the same dispatch path a live \
                     call uses. Element tokens are per snapshot and do not survive across \
                     sessions, so pixel clicks and keyboard steps replay cleanly while token \
                     clicks fail; failures are reported but do not stop the job.";
        let mut keep = vec![
            tools
                .register(
                    spec("job", "List background jobs or read their output."),
                    stub_body(),
                )
                .unwrap(),
            tools
                .register(spec("bash", "Run a shell command."), stub_body())
                .unwrap(),
            tools
                .register_deferred(
                    spec(
                        "kill_task",
                        "Terminate a running background job. Use job to list jobs.",
                    ),
                    stub_body(),
                )
                .unwrap(),
        ];
        for i in 0..6 {
            keep.push(
                tools
                    .register_mcp(spec(&format!("mcp_desk__replay_{i}"), noise), stub_body())
                    .unwrap(),
            );
        }
        keep
    }

    fn hit_names(out: &str) -> Vec<String> {
        let parsed: Value = serde_json::from_str(out).expect("JSON");
        parsed["results"]
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|g| g["tools"].as_array().unwrap().iter())
            .map(|r| r["tool_name"].as_str().unwrap().to_string())
            .collect()
    }

    /// 回归（gpt-6-luna 实测会话）：模型拿常驻的 `job` 来搜，`job`、`jobs__job`、
    /// 一长串关键词各搜一次，每次只拿回 `kill_task` 加一串不相干的桌面工具，连搜
    /// 五次。现在点名到常驻工具时直接说「已经在你的工具表里」，远房命中也不再发。
    #[test]
    fn searching_for_a_resident_tool_says_it_is_already_there() {
        let ctx = cordis::Context::new();
        let tools = Tools::echo(ctx);
        let _keep = job_catalog(&tools);
        let exec = cordis::Context::new();

        for query in ["job", "jobs__job"] {
            let out = run_search_for_test(
                &tools,
                &exec,
                None,
                &seen(),
                &json!({ "query": query, "limit": 20 }).to_string(),
            );
            let parsed: Value = serde_json::from_str(&out).unwrap();
            let note = parsed["note"].as_str().unwrap_or_default();
            assert!(note.contains("Already in your tool list"), "{query}: {out}");
            assert!(note.contains("job"), "{query}: {out}");
            assert!(hit_names(&out).is_empty(), "不要回远房命中：{out}");
            assert!(!out.contains("input_schema"), "{out}");
        }

        // 含额外能力词的查询仍搜索隐藏目录，避免短路掉真正想找的配套工具。
        let mixed =
            run_search_for_test(&tools, &exec, None, &seen(), r#"{"query":"job terminate"}"#);
        assert!(
            hit_names(&mixed).contains(&"kill_task".to_string()),
            "{mixed}"
        );

        let long = run_search_for_test(
            &tools,
            &exec,
            None,
            &seen(),
            r#"{"query":"Dock session bash background job job_ids","limit":20}"#,
        );
        let long_value = serde_json::from_str::<Value>(&long).unwrap();
        let note = long_value["note"].as_str().unwrap_or_default();
        assert!(note.contains("Already in your tool list"), "{long}");
        assert!(note.contains("job"), "{long}");
        assert!(
            !hit_names(&long).iter().any(|n| n.starts_with("mcp_desk__")),
            "只沾上一个 job 的桌面工具不该跟着发（{long}）"
        );

        let both = run_search_for_test(
            &tools,
            &exec,
            None,
            &seen(),
            r#"{"query":"Dock session bash background job"}"#,
        );
        assert!(
            both.contains("bash, job") || both.contains("job, bash"),
            "{both}"
        );

        // 没点名常驻工具：不多这一句。
        let plain = run_search_for_test(&tools, &exec, None, &seen(), r#"{"query":"terminate"}"#);
        assert!(!plain.contains("Already in your tool list"), "{plain}");
        // 照抄常驻工具描述里的词（"shell"）不算点名。
        let word = run_search_for_test(&tools, &exec, None, &seen(), r#"{"query":"shell"}"#);
        assert!(!word.contains("Already in your tool list"), "{word}");
    }

    /// 精确点名一颗隐藏工具时，逃生舱照旧：filesystem 那类 MCP 服务器常有同名的
    /// `read_file`，搜 `mcp_fs__read_file` 要的是**那颗**的 schema，不能因为 `__`
    /// 后面那段撞上常驻的 `read_file` 就短路成一句「已经有了」。
    #[test]
    fn an_exact_hidden_name_beats_a_resident_namesake() {
        let ctx = cordis::Context::new();
        let tools = Tools::echo(ctx);
        let _resident = tools
            .register(spec("read_file", "Read a workspace file."), stub_body())
            .unwrap();
        let _mcp = tools
            .register_mcp(
                spec("mcp_fs__read_file", "Read a file from the mounted share."),
                stub_body(),
            )
            .unwrap();
        let out = run_search_for_test(
            &tools,
            &cordis::Context::new(),
            None,
            &seen(),
            r#"{"query":"mcp_fs__read_file"}"#,
        );
        assert_eq!(hit_names(&out), vec!["mcp_fs__read_file"], "{out}");
        assert!(out.contains("input_schema"), "{out}");
        assert!(!out.contains("Already in your tool list"), "{out}");
    }

    /// 预设没给的工具不能说「已经有了」：模型照着去调只会被拒。
    #[test]
    fn a_tool_outside_the_preset_is_not_called_resident() {
        let ctx = cordis::Context::new();
        let mut preset = crate::agent::presets::AgentPreset::new("probe");
        preset.tools = Some(
            ["bash", SEARCH_TOOL_NAME, USE_TOOL_NAME]
                .map(String::from)
                .to_vec(),
        );
        let _p = ctx
            .provide(crate::AGENT_PRESETS, crate::AgentPresets::overlay(preset))
            .unwrap();
        let tools = Tools::echo(ctx.clone());
        let _keep = job_catalog(&tools);
        let out = run_search_for_test(&tools, &ctx, None, &seen(), r#"{"query":"bash job"}"#);
        let note = serde_json::from_str::<Value>(&out).unwrap()["note"]
            .as_str()
            .unwrap_or_default()
            .to_string();
        assert!(
            note.contains("tool list, so not in this catalog: bash."),
            "{out}"
        );
        assert!(!note.contains("job"), "预设里没有 job：{out}");
    }

    /// 结果留在历史里、之后每轮重发：不缩进、不带分数；schema 已在上下文里的命中
    /// 只剩名字（描述上次已经给过）。
    #[test]
    fn search_output_spends_nothing_on_layout_scores_or_repeats() {
        let ctx = cordis::Context::new();
        let tools = Tools::echo(ctx);
        let _fat = fat_tools(&tools);
        let args = r#"{"query":"issue"}"#;
        let first = run_search_for_test(&tools, &cordis::Context::new(), None, &seen(), args);
        assert!(!first.contains('\n'), "该是紧凑 JSON：{first}");
        assert!(!first.contains("score"), "分数只用来排序：{first}");

        let again = run_search_for_test(
            &tools,
            &cordis::Context::new(),
            None,
            &schemas_in_context(&[search_row(&first)]),
            args,
        );
        let parsed: Value = serde_json::from_str(&again).unwrap();
        for group in parsed["results"].as_array().unwrap() {
            for row in group["tools"].as_array().unwrap() {
                assert_eq!(
                    row.as_object().unwrap().keys().collect::<Vec<_>>(),
                    vec!["schema_in_context", "tool_name"],
                    "{again}"
                );
            }
        }
        assert_eq!(hit_names(&again), hit_names(&first), "名字一个不少");
    }

    #[test]
    fn search_includes_deferred_local_and_caps_limit() {
        let ctx = cordis::Context::new();
        let tools = Tools::echo(ctx);
        let _s = tools
            .register_deferred(
                spec("scheduler_create", "create a scheduled task"),
                stub_body(),
            )
            .unwrap();
        let _m = tools
            .register_mcp(spec("mcp_linear__save_issue", "save an issue"), stub_body())
            .unwrap();
        let found = run_search_for_test(
            &tools,
            &cordis::Context::new(),
            None,
            &seen(),
            r#"{"query":"scheduler"}"#,
        );
        assert!(found.contains("scheduler_create"), "{found}");
        assert!(found.contains("\"server\":\"scheduler\""), "{found}");
        assert!(found.contains("\"total_hidden_tools\":2"), "{found}");
        assert_eq!(parse_limit(r#"{"query":"x","limit":999}"#), 255);
        assert_eq!(parse_limit(r#"{"query":"x"}"#), 5);
        assert_eq!(parse_limit(r#"{"query":"x","limit":0}"#), 5);
    }

    /// 按需名单里写了、允许名单里没有的工具：`use_tool` 叫不动，`search_tool` 也不该
    /// 搜出来——不然模型搜到、调用、被拒，白跑一轮。MCP 照旧穿过允许名单。
    #[test]
    fn search_skips_on_demand_tools_outside_the_preset_allowlist() {
        let ctx = cordis::Context::new();
        let mut preset = crate::agent::presets::AgentPreset::new("probe");
        preset.tools = Some(
            ["canvas_create", SEARCH_TOOL_NAME, USE_TOOL_NAME]
                .map(String::from)
                .to_vec(),
        );
        preset.on_demand_tools = Some(["canvas_*", "scheduler_*"].map(String::from).to_vec());
        let _p = ctx
            .provide(crate::AGENT_PRESETS, crate::AgentPresets::overlay(preset))
            .unwrap();
        let tools = Tools::echo(ctx.clone());
        let mut keep = Vec::new();
        for name in [
            "canvas_create",
            "scheduler_create",
            SEARCH_TOOL_NAME,
            USE_TOOL_NAME,
        ] {
            keep.push(
                tools
                    .register(spec(name, "create a thing"), stub_body())
                    .unwrap(),
            );
        }
        keep.push(
            tools
                .register_mcp(
                    spec("mcp_linear__create_issue", "create an issue"),
                    stub_body(),
                )
                .unwrap(),
        );
        let found = run_search_for_test(
            &tools,
            &ctx,
            None,
            &seen(),
            r#"{"query":"create","limit":10}"#,
        );
        assert!(found.contains("canvas_create"), "{found}");
        assert!(found.contains("mcp_linear__create_issue"), "{found}");
        assert!(!found.contains("scheduler_create"), "{found}");
        assert!(found.contains("\"total_hidden_tools\":2"), "{found}");
    }

    #[test]
    fn search_limit_truncates_hits() {
        let ctx = cordis::Context::new();
        let tools = Tools::echo(ctx);
        let _keeps: Vec<_> = (0..8)
            .map(|i| {
                tools
                    .register_deferred(
                        spec(&format!("probe_tool_{i}"), "probe catalog item"),
                        stub_body(),
                    )
                    .unwrap()
            })
            .collect();
        let limited = run_search_for_test(
            &tools,
            &cordis::Context::new(),
            None,
            &seen(),
            r#"{"query":"probe","limit":3}"#,
        );
        let n = limited.matches("probe_tool_").count();
        assert_eq!(n, 3, "{limited}");
        assert!(limited.contains("\"total_hidden_tools\":8"), "{limited}");
    }

    #[tokio::test]
    async fn use_tool_dispatches_deferred_and_caps_output() {
        let ctx = cordis::Context::new();
        let tools = Tools::echo(ctx.clone());
        let _d = tools
            .register_deferred(spec("scheduler_create", "sched"), stub_body())
            .unwrap();
        let ok = run_use_tool(
            &tools,
            &ctx,
            ToolCall {
                id: "1".into(),
                name: USE_TOOL_NAME.into(),
                arguments: r#"{"tool_name":"scheduler_create","tool_input":{}}"#.into(),
            },
        )
        .await;
        assert_eq!(ok.content, "pong");

        let fat: crate::tools::registry::ToolBody = Arc::new(|call| {
            Box::pin(async move { tool_result(call, "x".repeat(USE_TOOL_MAX_OUTPUT_BYTES + 50)) })
        });
        let _mcp = tools
            .register_mcp(
                ToolSpec {
                    name: "mcp_probe__blob".into(),
                    description: "blob".into(),
                    parameters_json: r#"{"type":"object"}"#.into(),
                },
                fat,
            )
            .unwrap();
        let _home = cordis_base::test_env::scoped().home();
        let capped = run_use_tool(
            &tools,
            &ctx,
            ToolCall {
                id: "2".into(),
                name: USE_TOOL_NAME.into(),
                arguments: r#"{"tool_name":"mcp_probe__blob","tool_input":{}}"#.into(),
            },
        )
        .await;
        assert!(capped.content.contains("output truncated"), "{capped:?}");
        assert!(capped.content.len() < USE_TOOL_MAX_OUTPUT_BYTES + 400);

        // 截断掉的部分落盘，模型能按路径捞回全文。
        let path = cordis_base::tool_output::spill_dir().join(format!(
            "{}.txt",
            cordis_base::tool_output::offload_stem("2")
        ));
        assert!(
            capped.content.contains(&path.to_string_lossy().to_string()),
            "{capped:?}"
        );
        assert_eq!(
            std::fs::read_to_string(&path).unwrap().len(),
            USE_TOOL_MAX_OUTPUT_BYTES + 50
        );
    }

    #[tokio::test]
    async fn use_tool_offload_stem_cannot_escape_the_folder() {
        let _home = cordis_base::test_env::scoped().home();
        let ctx = cordis::Context::new();
        let tools = Tools::echo(ctx.clone());
        let fat: crate::tools::registry::ToolBody = Arc::new(|call| {
            Box::pin(async move { tool_result(call, "y".repeat(USE_TOOL_MAX_OUTPUT_BYTES + 10)) })
        });
        let _mcp = tools
            .register_mcp(spec("mcp_probe__blob", "blob"), fat)
            .unwrap();
        let out = run_use_tool(
            &tools,
            &ctx,
            ToolCall {
                id: "../../escape".into(),
                name: USE_TOOL_NAME.into(),
                arguments: r#"{"tool_name":"mcp_probe__blob","tool_input":{}}"#.into(),
            },
        )
        .await;
        let dir = cordis_base::config::dock_home().join("tool-output");
        assert!(out.content.contains("output truncated"), "{out:?}");
        assert!(
            dir.join(format!(
                "{}.txt",
                cordis_base::tool_output::offload_stem("../../escape")
            ))
            .exists(),
            "{out:?}"
        );
    }
}
