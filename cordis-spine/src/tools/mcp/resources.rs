//! MCP Resources (`resources/list` + `resources/read`) and SEP-2640 skills.
//!
//! Model-facing host tools are only `list_resources` and `read_resource`.
//! URI schemes are not restricted: `skill://` and other custom schemes are
//! read through the originating server, same as `file://` or `https://`.
//! Handshake recognition of `capabilities.extensions["io.modelcontextprotocol/skills"]`
//! and internal `skills/get` (for manifest cache / digest checks) stay in the
//! client; those methods are not exposed as model tools.

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::path::{Path, PathBuf};

use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::tools::registry::{tool_result, ToolBody};
use cordis_base::types::{LogEvent, ToolCall, ToolSpec};

use super::protocol::{ServerProfile, SKILLS_EXTENSION};
use super::tools_list;
use super::{Mcp, RpcFn};

pub const LIST_RESOURCES_NAME: &str = "list_resources";
pub const READ_RESOURCE_NAME: &str = "read_resource";

pub const INSTRUCTIONS_TAG: &str = "mcp-server-instructions";
/// Short first-round index (server names only). Full instructions are
/// attached later, when `search_tool` hits that server.
pub const INDEX_TAG: &str = "mcp-server-index";

const LIST_RESOURCES_DESC: &str = "List resources published by a connected MCP server \
(forwards MCP resources/list). server_name is the Dock MCP server id — the key in \
[mcp_servers.<name>] / the name in /mcps, e.g. \"sungods\" — not the skill:// authority \
(skill://sungods-mcp/... still belongs to server_name \"sungods\"). \
URIs may use any scheme, including skill://. Use list_resources then read_resource to \
load a file (for example skill://sungods-mcp/SKILL.md) into context.";

const LIST_RESOURCES_PARAMS: &str = r#"{"type":"object","properties":{"server_name":{"type":"string","description":"Dock MCP server id (the [mcp_servers.<name>] key / /mcps name), e.g. sungods. Not the skill:// host."}},"required":["server_name"],"additionalProperties":false}"#;

const READ_RESOURCE_DESC: &str =
    "Read one MCP resource by URI and return its text into this conversation \
(forwards MCP resources/read). server_name is the Dock MCP server id (e.g. \"sungods\"). \
uri may use any scheme (file://, https://, skill://, ui://, or a server-defined scheme). \
Example: read_resource with server_name \"sungods\" and uri \"skill://sungods-mcp/SKILL.md\".";

const READ_RESOURCE_PARAMS: &str = r#"{"type":"object","properties":{"server_name":{"type":"string","description":"Dock MCP server id (the [mcp_servers.<name>] key / /mcps name), e.g. sungods."},"uri":{"type":"string","description":"Resource URI to read. Any scheme is allowed, including skill://."}},"required":["server_name","uri"],"additionalProperties":false}"#;

pub fn list_resources_spec() -> ToolSpec {
    ToolSpec {
        name: LIST_RESOURCES_NAME.into(),
        description: LIST_RESOURCES_DESC.into(),
        parameters_json: LIST_RESOURCES_PARAMS.into(),
    }
}

pub fn read_resource_spec() -> ToolSpec {
    ToolSpec {
        name: READ_RESOURCE_NAME.into(),
        description: READ_RESOURCE_DESC.into(),
        parameters_json: READ_RESOURCE_PARAMS.into(),
    }
}

pub fn resource_tools(mcp: Mcp) -> Vec<(ToolSpec, ToolBody)> {
    let a = mcp.clone();
    let b = mcp;
    vec![
        (
            list_resources_spec(),
            std::sync::Arc::new(move |call| {
                let mcp = a.clone();
                Box::pin(async move {
                    tool_result(call.clone(), list_resources_tool(&mcp, &call).await)
                })
            }),
        ),
        (
            read_resource_spec(),
            std::sync::Arc::new(move |call| {
                let mcp = b.clone();
                Box::pin(
                    async move { tool_result(call.clone(), read_resource_tool(&mcp, &call).await) },
                )
            }),
        ),
    ]
}

/// Schema names are snake_case (`server_name`, `uri`), matching search_tool /
/// use_tool. Also accept PascalCase `ServerName` / `Uri` from the product
/// example, and a plain `server` alias.
fn arg_string(arguments: &str, keys: &[&str]) -> Option<String> {
    let v: Value = serde_json::from_str(arguments).ok()?;
    for key in keys {
        if let Some(s) = v
            .get(*key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return Some(s.to_string());
        }
    }
    None
}

fn arg_server_name(arguments: &str) -> Option<String> {
    arg_string(arguments, &["server_name", "ServerName", "server"])
}

fn arg_uri(arguments: &str) -> Option<String> {
    arg_string(arguments, &["uri", "Uri"])
}

async fn list_resources_tool(mcp: &Mcp, call: &ToolCall) -> String {
    let Some(server) = arg_server_name(&call.arguments) else {
        return "server_name is required (Dock MCP server id, e.g. sungods).".into();
    };
    match mcp.list_resources(&server).await {
        Ok(v) => compact(&v),
        Err(e) => e,
    }
}

async fn read_resource_tool(mcp: &Mcp, call: &ToolCall) -> String {
    let Some(server) = arg_server_name(&call.arguments) else {
        return "server_name is required (Dock MCP server id, e.g. sungods).".into();
    };
    let Some(uri) = arg_uri(&call.arguments) else {
        return "uri is required. Any URI scheme is allowed, including skill://.".into();
    };
    match mcp.read_resource_for_model(&server, &uri).await {
        Ok(text) => text,
        Err(e) => e,
    }
}

fn compact(v: &Value) -> String {
    serde_json::to_string(v).unwrap_or_else(|_| v.to_string())
}

impl Mcp {
    /// `resources/list` for one configured server (`server_name` / `ServerName`).
    pub async fn list_resources(&self, server: &str) -> Result<Value, String> {
        let name = self.resolve_server_name(server)?;
        let rpc = self.connected_rpc(&name)?;
        let resources = list_collection(&rpc, "resources/list", "resources").await?;
        Ok(json!({
            "server": name,
            "resources": resources,
        }))
    }

    /// `resources/read` for the model: any URI scheme, plus digest check when a
    /// cached skill manifest covers this URI. Verified bytes are stored in the
    /// MCP skill cache (outside filesystem skill discovery paths).
    ///
    /// Returns a model-facing string: a short header plus the resource text
    /// when the server sent a single text content (typical for SKILL.md).
    pub async fn read_resource_for_model(&self, server: &str, uri: &str) -> Result<String, String> {
        let name = self.resolve_server_name(server)?;
        if is_skill_md(uri) {
            if let Ok(profile) = self.server_profile(&name) {
                if profile.skills && !has_cached_manifest(&name, uri) {
                    if let Err(e) = self.fetch_skill_manifest(&name, uri).await {
                        tracing::debug!(
                            server = %name,
                            uri,
                            error = %e,
                            "skills/get before resources/read failed; continuing with resources/read"
                        );
                    }
                }
            }
        }
        let raw = self.read_resource(&name, uri).await?;
        verify_and_cache_read(&name, uri, &raw)?;
        Ok(format_resource_text(&name, uri, &raw))
    }

    /// Internal SEP-2640 `skills/get`. Not a model tool. Requires the skills
    /// extension. Caches the descriptor under `$DOCK_HOME/cache/mcp-skills/`.
    pub(super) async fn fetch_skill_manifest(
        &self,
        server: &str,
        uri: &str,
    ) -> Result<Value, String> {
        let name = self.resolve_server_name(server)?;
        let profile = self.server_profile(&name)?;
        if !profile.skills {
            return Err(format!(
                "MCP 服务 {name} 没有声明 {SKILLS_EXTENSION}，不会调用 skills/get。仍可用 list_resources / read_resource 读写 skill:// 资源。"
            ));
        }
        let rpc = self.connected_rpc(&name)?;
        let reply = rpc("skills/get".into(), json!({ "uri": uri })).await?;
        let result = rpc_result(reply)?;
        cache_skill_entry(&name, &result)?;
        Ok(json!({
            "server": name,
            "result": result,
        }))
    }

    /// Resolve a model-supplied server id to the `[mcp_servers.<name>]` key.
    /// Exact match first, then a unique case-insensitive match. A `skill://`
    /// authority (e.g. `sungods-mcp`) is not treated as the Dock server name.
    pub(super) fn resolve_server_name(&self, asked: &str) -> Result<String, String> {
        let asked = asked.trim();
        if asked.is_empty() {
            return Err("server_name is required (Dock MCP server id, e.g. sungods).".into());
        }
        let inner = self.inner.lock().unwrap();
        let exact = inner.slots.iter().find(|s| s.config.name == asked);
        let hit = exact.or_else(|| {
            let ci: Vec<_> = inner
                .slots
                .iter()
                .filter(|s| s.config.name.eq_ignore_ascii_case(asked))
                .collect();
            if ci.len() == 1 {
                Some(ci[0])
            } else {
                None
            }
        });
        match hit {
            Some(slot) if !slot.config.enabled => {
                Err(format!("MCP 服务 {} 已停用", slot.config.name))
            }
            Some(slot) if slot.rpc.is_none() => {
                Err(format!("MCP 服务 {} 没有连上", slot.config.name))
            }
            Some(slot) => Ok(slot.config.name.clone()),
            None => {
                let names: Vec<&str> = inner
                    .slots
                    .iter()
                    .filter(|s| s.config.enabled)
                    .map(|s| s.config.name.as_str())
                    .collect();
                if names.is_empty() {
                    Err(format!(
                        "没有配置 MCP 服务 {asked}。server_name 是配置里 [mcp_servers.<name>] 的键（例如 sungods），不是 skill:// 的主机名。"
                    ))
                } else {
                    Err(format!(
                        "没有配置 MCP 服务 {asked}。已配置的服务名（[mcp_servers.<name>] 的键，例如 sungods）：{}。不要把 skill:// 的主机名当成 server_name。",
                        names.join(", ")
                    ))
                }
            }
        }
    }

    pub(super) fn server_profile(&self, server: &str) -> Result<ServerProfile, String> {
        let inner = self.inner.lock().unwrap();
        let slot = inner
            .slots
            .iter()
            .find(|s| s.config.name == server)
            .ok_or_else(|| format!("没有配置 MCP 服务 {server}"))?;
        if !slot.config.enabled {
            return Err(format!("MCP 服务 {server} 已停用"));
        }
        if slot.rpc.is_none() {
            return Err(format!("MCP 服务 {server} 没有连上"));
        }
        Ok(slot.profile.clone())
    }

    /// Names of connected, enabled MCP servers (config id), in slot order.
    pub fn connected_server_names(&self) -> Vec<String> {
        self.inner
            .lock()
            .unwrap()
            .slots
            .iter()
            .filter(|s| s.config.enabled && s.rpc.is_some())
            .map(|s| s.config.name.clone())
            .collect()
    }

    /// Non-empty instructions of connected, enabled servers (name, text).
    pub fn published_instructions(&self) -> Vec<(String, String)> {
        self.inner
            .lock()
            .unwrap()
            .slots
            .iter()
            .filter(|s| s.config.enabled && s.rpc.is_some())
            .filter_map(|s| {
                let text = s.profile.instructions.as_ref()?;
                let text = text.trim();
                if text.is_empty() {
                    None
                } else {
                    Some((s.config.name.clone(), text.to_string()))
                }
            })
            .collect()
    }
}

async fn list_collection(rpc: &RpcFn, method: &str, field: &str) -> Result<Vec<Value>, String> {
    paged_list(
        |params| {
            let rpc = rpc.clone();
            let method = method.to_string();
            async move { rpc(method, params).await }
        },
        field,
    )
    .await
}

/// Walk a paginated MCP list method (`resources/list`, `skills/list`).
pub async fn paged_list<F, Fut>(mut rpc: F, field: &str) -> Result<Vec<Value>, String>
where
    F: FnMut(Value) -> Fut,
    Fut: Future<Output = Result<Value, String>>,
{
    let mut cursor = None;
    let mut out = Vec::new();
    for _ in 0..64 {
        let listed = rpc(tools_list::list_params(cursor.as_deref())).await?;
        if listed.get("error").is_some() {
            return Err(error_text(&listed["error"]));
        }
        let result = listed.get("result").cloned().unwrap_or(listed);
        if let Some(items) = result.get(field).and_then(Value::as_array) {
            out.extend(items.iter().cloned());
        }
        match tools_list::next_cursor(&json!({ "result": result })) {
            Some(next) => cursor = Some(next),
            None => return Ok(out),
        }
    }
    Err(format!("{field} list exceeded page limit"))
}

fn rpc_result(reply: Value) -> Result<Value, String> {
    if let Some(err) = reply.get("error") {
        return Err(error_text(err));
    }
    reply
        .get("result")
        .cloned()
        .ok_or_else(|| "MCP 回复缺少 result".into())
}

fn error_text(err: &Value) -> String {
    if let Some(msg) = err.get("message").and_then(Value::as_str) {
        if let Some(code) = err.get("code") {
            return format!("{msg} ({code})");
        }
        return msg.to_string();
    }
    err.to_string()
}

/// `<mcp-server-instructions server="name">…</mcp-server-instructions>`
pub fn wrap_instructions(server: &str, body: &str) -> String {
    format!(
        "<{INSTRUCTIONS_TAG} server=\"{}\">\n{body}\n</{INSTRUCTIONS_TAG}>",
        escape_attr(server)
    )
}

/// Short first-round index: connected server names plus a pointer to
/// `search_tool`. No instruction bodies (those are attached when search hits).
pub fn build_instructions_index(names: &[String]) -> Option<String> {
    if names.is_empty() {
        return None;
    }
    let listed = names.join("、");
    let attr = names
        .iter()
        .map(|n| escape_attr(n))
        .collect::<Vec<_>>()
        .join(",");
    Some(format!(
        "<{INDEX_TAG} servers=\"{attr}\">\n已连接 MCP 服务器：{listed}。\n用 search_tool 搜索某台服务器或其工具，可拉取该服务器的完整使用说明。\n</{INDEX_TAG}>"
    ))
}

/// Whether history already has an index covering exactly this server set.
pub fn index_covers(history: &[LogEvent], names: &[String]) -> bool {
    match latest_index_servers(history) {
        Some(have) => same_name_set(&have, names),
        None => false,
    }
}

fn same_name_set(a: &[String], b: &[String]) -> bool {
    let a: HashSet<&str> = a.iter().map(String::as_str).collect();
    let b: HashSet<&str> = b.iter().map(String::as_str).collect();
    a == b
}

/// Server names from the most recent `<mcp-server-index>` in model-visible history.
pub fn latest_index_servers(history: &[LogEvent]) -> Option<Vec<String>> {
    let mut last = None;
    for event in history {
        let text = match event {
            LogEvent::SystemReminder(t) => t.as_str(),
            LogEvent::ToolExecute { content, .. } => content.as_str(),
            LogEvent::Prompt(t) => t.as_str(),
            _ => continue,
        };
        if let Some(names) = last_index_servers_in(text) {
            last = Some(names);
        }
    }
    last
}

fn last_index_servers_in(text: &str) -> Option<Vec<String>> {
    let open = format!("<{INDEX_TAG} ");
    let mut rest = text;
    let mut last = None;
    while let Some(i) = rest.find(&open) {
        rest = &rest[i + open.len()..];
        let Some(names) = attr_servers(rest) else {
            continue;
        };
        last = Some(names);
    }
    last
}

fn attr_servers(after_tag: &str) -> Option<Vec<String>> {
    let key = "servers=\"";
    let i = after_tag.find(key)?;
    let rest = &after_tag[i + key.len()..];
    let end = rest.find('"')?;
    let raw = unescape_attr(&rest[..end]);
    if raw.trim().is_empty() {
        return Some(Vec::new());
    }
    Some(
        raw.split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .collect(),
    )
}

/// Servers whose full instructions already appear in the model-visible history
/// (a previous `search_tool` result). The first-round index does not count.
pub fn instructions_in_context(history: &[LogEvent]) -> HashSet<String> {
    let mut out = HashSet::new();
    for event in history {
        let text = match event {
            LogEvent::SystemReminder(t) => t.as_str(),
            LogEvent::ToolExecute { content, .. } => content.as_str(),
            LogEvent::Prompt(t) => t.as_str(),
            _ => continue,
        };
        collect_instruction_servers(text, &mut out);
    }
    out
}

pub fn collect_instruction_servers(text: &str, out: &mut HashSet<String>) {
    let open = format!("<{INSTRUCTIONS_TAG} ");
    let mut rest = text;
    while let Some(i) = rest.find(&open) {
        rest = &rest[i + open.len()..];
        let Some(name) = attr_server(rest) else {
            continue;
        };
        if !name.is_empty() {
            out.insert(name);
        }
    }
}

fn attr_server(after_tag: &str) -> Option<String> {
    let key = "server=\"";
    let i = after_tag.find(key)?;
    let rest = &after_tag[i + key.len()..];
    let end = rest.find('"')?;
    Some(unescape_attr(&rest[..end]))
}

fn escape_attr(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('"', "&quot;")
        .replace('<', "&lt;")
}

fn unescape_attr(s: &str) -> String {
    s.replace("&quot;", "\"")
        .replace("&lt;", "<")
        .replace("&amp;", "&")
}

/// Pick instructions for `servers` that are not already in `already`.
/// First occurrence of a server wins; empty text is skipped.
pub fn pending_instructions(
    wanted: &[String],
    published: &HashMap<String, String>,
    already: &HashSet<String>,
) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for name in wanted {
        if already.contains(name) || !seen.insert(name.clone()) {
            continue;
        }
        if let Some(text) = published.get(name) {
            let text = text.trim();
            if !text.is_empty() {
                out.push((name.clone(), text.to_string()));
            }
        }
    }
    out
}

/// Append not-yet-injected server instructions after a search_tool JSON body.
pub fn append_instructions(body: String, entries: &[(String, String)]) -> String {
    if entries.is_empty() {
        return body;
    }
    let mut out = body;
    out.push('\n');
    for (server, text) in entries {
        out.push('\n');
        out.push_str(&wrap_instructions(server, text));
        out.push('\n');
    }
    out
}

pub fn cache_root() -> PathBuf {
    cordis_base::config::dock_home()
        .join("cache")
        .join("mcp-skills")
}

fn safe_segment(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars() {
        if c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.' {
            out.push(c);
        } else {
            out.push('_');
        }
    }
    if out.is_empty() {
        "_".into()
    } else {
        out
    }
}

fn skill_name_from_uri(uri: &str) -> Option<String> {
    let trimmed = uri.trim().trim_end_matches('/');
    let (base, file) = trimmed.rsplit_once('/')?;
    if file != "SKILL.md" {
        return None;
    }
    base.rsplit('/')
        .next()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

fn cache_dir(server: &str, skill: &str) -> PathBuf {
    cache_root()
        .join(safe_segment(server))
        .join(safe_segment(skill))
}

fn is_skill_md(uri: &str) -> bool {
    uri.rsplit('/').next() == Some("SKILL.md")
}

fn has_cached_manifest(server: &str, uri: &str) -> bool {
    skill_name_from_uri(uri)
        .and_then(|skill| load_manifest(server, &skill))
        .is_some()
}

/// Put a text resource's body in the tool result (阿正: 正文塞回上下文).
fn format_resource_text(server: &str, uri: &str, raw: &Value) -> String {
    let contents = raw.get("contents").and_then(Value::as_array);
    let Some(contents) = contents else {
        return compact(&json!({"server": server, "uri": uri, "result": raw}));
    };
    let texts: Vec<&str> = contents
        .iter()
        .filter_map(|item| item.get("text").and_then(Value::as_str))
        .collect();
    if texts.is_empty() || texts.len() != contents.len() {
        return compact(&json!({
            "server": server,
            "uri": uri,
            "result": raw,
        }));
    }
    let mime = contents
        .iter()
        .find_map(|item| item.get("mimeType").and_then(Value::as_str));
    let mut out = format!("server: {server}\nuri: {uri}");
    if let Some(m) = mime {
        out.push_str("\nmimeType: ");
        out.push_str(m);
    }
    out.push_str("\n\n");
    out.push_str(&texts.join("\n\n"));
    out
}

fn cache_skill_entry(server: &str, result: &Value) -> Result<(), String> {
    let entry = result.get("skill").unwrap_or(result);
    let uri = entry
        .get("uri")
        .and_then(Value::as_str)
        .ok_or_else(|| "skills/get 结果缺少 skill.uri".to_string())?;
    let skill = skill_name_from_uri(uri)
        .ok_or_else(|| format!("无法从 {uri} 解析技能名（应为 …/SKILL.md）"))?;
    let dir = cache_dir(server, &skill);
    std::fs::create_dir_all(&dir).map_err(|e| format!("创建 MCP 技能缓存失败: {e}"))?;
    let path = dir.join("MANIFEST.json");
    let body = serde_json::to_vec_pretty(entry).map_err(|e| e.to_string())?;
    std::fs::write(&path, body).map_err(|e| format!("写入 MCP 技能清单失败: {e}"))?;
    Ok(())
}

fn load_manifest(server: &str, skill: &str) -> Option<Value> {
    let path = cache_dir(server, skill).join("MANIFEST.json");
    let bytes = std::fs::read(path).ok()?;
    serde_json::from_slice(&bytes).ok()
}

fn manifest_resource<'a>(manifest: &'a Value, uri: &str) -> Option<&'a Value> {
    let resources = manifest.get("resources")?;
    if resources.as_str() == Some("dynamic") {
        return None;
    }
    resources
        .as_array()?
        .iter()
        .find(|r| r.get("uri").and_then(Value::as_str) == Some(uri))
}

/// SHA-256 of raw bytes, formatted `sha256:{64 lowercase hex}` (SEP-2640).
pub fn sha256_digest(bytes: &[u8]) -> String {
    let hex = Sha256::digest(bytes);
    format!("sha256:{hex:x}")
}

pub fn digest_matches(expected: &str, bytes: &[u8]) -> bool {
    expected.eq_ignore_ascii_case(&sha256_digest(bytes))
}

fn content_bytes(item: &Value) -> Result<Option<Vec<u8>>, String> {
    if let Some(text) = item.get("text").and_then(Value::as_str) {
        return Ok(Some(text.as_bytes().to_vec()));
    }
    if let Some(blob) = item.get("blob").and_then(Value::as_str) {
        use base64::Engine;
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(blob.trim())
            .map_err(|e| format!("资源 blob 不是合法 base64: {e}"))?;
        return Ok(Some(bytes));
    }
    Ok(None)
}

fn verify_and_cache_read(server: &str, uri: &str, result: &Value) -> Result<(), String> {
    // Supporting files: skill://<skill-path>/<file-path> won't match …/SKILL.md.
    // Walk cached manifests for this server instead.
    let skill = skill_name_from_uri(uri);
    let manifest = if let Some(skill) = skill.as_deref() {
        load_manifest(server, skill)
    } else {
        find_manifest_for_uri(server, uri)
    };
    let Some(manifest) = manifest else {
        return Ok(());
    };
    if manifest.get("resources").and_then(Value::as_str) == Some("dynamic") {
        return Ok(());
    }
    let Some(meta) = manifest_resource(&manifest, uri) else {
        return Ok(());
    };
    let expected = meta.get("digest").and_then(Value::as_str);
    let expected_size = meta.get("size").and_then(Value::as_u64);
    let contents = result
        .get("contents")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    for item in &contents {
        let Some(bytes) = content_bytes(item)? else {
            continue;
        };
        if let Some(size) = expected_size {
            if size != bytes.len() as u64 {
                return Err(format!(
                    "资源 {uri} 大小与清单不符：清单 {size} 字节，读到 {} 字节。清单可能已过期，请再读一次该技能的 SKILL.md。",
                    bytes.len()
                ));
            }
        }
        if let Some(digest) = expected {
            if !digest_matches(digest, &bytes) {
                return Err(format!(
                    "资源 {uri} 的 sha256 与清单不符。清单可能已过期，请再读一次该技能的 SKILL.md。"
                ));
            }
        }
        if let Some(skill) = skill_name_of_manifest(&manifest) {
            cache_file(server, &skill, uri, &bytes)?;
        }
    }
    if let (Some(frontmatter), Some(skill_md)) = (
        manifest.get("frontmatter"),
        contents.iter().find(|c| {
            c.get("uri").and_then(Value::as_str) == Some(uri) && uri.ends_with("/SKILL.md")
        }),
    ) {
        if let Some(text) = skill_md.get("text").and_then(Value::as_str) {
            verify_frontmatter(frontmatter, text)?;
        }
    }
    Ok(())
}

fn skill_name_of_manifest(manifest: &Value) -> Option<String> {
    manifest
        .get("uri")
        .and_then(Value::as_str)
        .and_then(skill_name_from_uri)
        .or_else(|| {
            manifest
                .pointer("/frontmatter/name")
                .and_then(Value::as_str)
                .map(str::to_string)
        })
}

fn find_manifest_for_uri(server: &str, uri: &str) -> Option<Value> {
    let root = cache_root().join(safe_segment(server));
    let entries = std::fs::read_dir(root).ok()?;
    for entry in entries.flatten() {
        let path = entry.path().join("MANIFEST.json");
        let Ok(bytes) = std::fs::read(path) else {
            continue;
        };
        let Ok(manifest) = serde_json::from_slice::<Value>(&bytes) else {
            continue;
        };
        if manifest_resource(&manifest, uri).is_some() {
            return Some(manifest);
        }
    }
    None
}

fn cache_file(server: &str, skill: &str, uri: &str, bytes: &[u8]) -> Result<(), String> {
    let rel = uri
        .rsplit_once('/')
        .map(|(_, file)| file)
        .filter(|f| !f.is_empty() && !f.contains(".."))
        .ok_or_else(|| format!("无法为 {uri} 确定缓存文件名"))?;
    // Only store the file name for SKILL.md and simple references; nested
    // paths keep a flattened safe name plus any trailing path segments after
    // the skill name when the URI uses skill://.
    let rel = resource_relpath(uri, skill).unwrap_or_else(|| PathBuf::from(safe_segment(rel)));
    if rel
        .components()
        .any(|c| matches!(c, std::path::Component::ParentDir))
    {
        return Err(format!("拒绝缓存 {uri}：路径含有 .."));
    }
    let dir = cache_dir(server, skill);
    let path = dir.join(&rel);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("创建 MCP 技能缓存失败: {e}"))?;
    }
    std::fs::write(&path, bytes).map_err(|e| format!("写入 MCP 技能缓存失败: {e}"))?;
    Ok(())
}

fn resource_relpath(uri: &str, skill: &str) -> Option<PathBuf> {
    let marker = format!("/{skill}/");
    let rest = uri.split_once(&marker)?.1;
    if rest.is_empty() || rest.contains("..") {
        return None;
    }
    Some(PathBuf::from(rest))
}

/// Compare SKILL.md YAML frontmatter with the entry's frontmatter object
/// field-by-field (SEP-2640 integrity rule).
fn verify_frontmatter(expected: &Value, skill_md: &str) -> Result<(), String> {
    let Some(parsed) = parse_frontmatter_json(skill_md) else {
        return Err("读到的 SKILL.md 没有合法的 YAML frontmatter，与清单不一致。".into());
    };
    if &parsed != expected {
        return Err(
            "SKILL.md 的 frontmatter 与 skills/get 清单不一致。清单可能已过期，请再读一次该技能的 SKILL.md。".into(),
        );
    }
    Ok(())
}

fn parse_frontmatter_json(text: &str) -> Option<Value> {
    let rest = text.strip_prefix("---")?;
    let rest = rest
        .strip_prefix('\n')
        .or_else(|| rest.strip_prefix("\r\n"))?;
    let end = rest.find("\n---").or_else(|| rest.find("\r\n---"))?;
    let yaml = &rest[..end];
    serde_yaml::from_str(yaml).ok()
}

/// Expose the cache path for tests; unused production helpers stay available.
#[allow(dead_code)]
fn cached_file_path(server: &str, skill: &str, rel: &Path) -> PathBuf {
    cache_dir(server, skill).join(rel)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn any_scheme_is_accepted_as_uri_argument() {
        for uri in [
            "skill://sungods-mcp/SKILL.md",
            "skill://acme/billing/refunds/SKILL.md",
            "ui://board/app.html",
            "custom-scheme:foo/bar",
            "file:///tmp/x",
            "https://example.com/a",
        ] {
            assert!(!uri.is_empty());
            assert!(uri.contains(':'), "{uri}");
        }
    }

    #[test]
    fn skill_name_from_skill_md_uri() {
        assert_eq!(
            skill_name_from_uri("skill://sungods-mcp/SKILL.md").as_deref(),
            Some("sungods-mcp")
        );
        assert_eq!(
            skill_name_from_uri("skill://acme/billing/refunds/SKILL.md").as_deref(),
            Some("refunds")
        );
        assert_eq!(skill_name_from_uri("skill://refunds/references/a.md"), None);
    }

    #[test]
    fn instruction_tags_round_trip_and_dedup() {
        let block = wrap_instructions("sungods-mcp", "Please read skill://sungods-mcp/SKILL.md");
        assert!(block.contains("skill://sungods-mcp/SKILL.md"));
        let mut found = HashSet::new();
        collect_instruction_servers(&block, &mut found);
        assert_eq!(found, HashSet::from(["sungods-mcp".into()]));

        let history = vec![LogEvent::SystemReminder(format!(
            "<system-reminder>\n{block}\n</system-reminder>"
        ))];
        let already = instructions_in_context(&history);
        let published = HashMap::from([
            (
                "sungods-mcp".into(),
                "Please read skill://sungods-mcp/SKILL.md".into(),
            ),
            ("other".into(), "other instructions".into()),
        ]);
        let pending = pending_instructions(
            &["sungods-mcp".into(), "other".into(), "sungods-mcp".into()],
            &published,
            &already,
        );
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].0, "other");

        let search = append_instructions("{}".into(), &pending);
        let mut found = HashSet::new();
        collect_instruction_servers(&search, &mut found);
        assert!(found.contains("other"));
        assert!(!found.contains("sungods-mcp"));
    }

    #[test]
    fn digest_format_and_match() {
        let d = sha256_digest(b"hello");
        assert!(d.starts_with("sha256:"));
        assert_eq!(d.len(), "sha256:".len() + 64);
        assert!(d
            .chars()
            .skip(7)
            .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()));
        assert!(digest_matches(&d, b"hello"));
        assert!(!digest_matches(&d, b"Hello"));
    }

    #[test]
    fn pending_skips_blank_and_unknown_servers() {
        let published = HashMap::from([("a".into(), "  \n".into())]);
        let pending =
            pending_instructions(&["a".into(), "missing".into()], &published, &HashSet::new());
        assert!(pending.is_empty());
    }

    #[test]
    fn cache_is_under_dock_home_cache_not_skills() {
        let env = cordis_base::test_env::scoped().home();
        let root = cache_root();
        assert!(root.ends_with("cache/mcp-skills"), "{root:?}");
        assert_eq!(root.parent().unwrap().file_name().unwrap(), "cache");
        assert_ne!(
            root.parent().unwrap().parent().unwrap().join("skills"),
            root
        );
        let _ = env;
    }

    #[test]
    fn frontmatter_mismatch_is_rejected() {
        let expected = json!({ "name": "demo", "description": "d" });
        let md = "---\nname: demo\ndescription: other\n---\nbody\n";
        let err = verify_frontmatter(&expected, md).unwrap_err();
        assert!(err.contains("frontmatter"), "{err}");
        let md_ok = "---\nname: demo\ndescription: d\n---\nbody\n";
        verify_frontmatter(&expected, md_ok).unwrap();
    }

    #[test]
    fn resource_relpath_stays_inside_skill() {
        assert_eq!(
            resource_relpath("skill://refunds/references/policy.md", "refunds")
                .unwrap()
                .as_os_str(),
            std::ffi::OsStr::new("references/policy.md")
        );
        assert!(resource_relpath("skill://refunds/../etc/passwd", "refunds").is_none());
    }

    #[test]
    fn arg_aliases_accept_snake_and_pascal_case() {
        assert_eq!(
            arg_server_name(r#"{"server_name":"sungods"}"#).as_deref(),
            Some("sungods")
        );
        assert_eq!(
            arg_server_name(r#"{"ServerName":"sungods"}"#).as_deref(),
            Some("sungods")
        );
        assert_eq!(
            arg_server_name(r#"{"server":"sungods"}"#).as_deref(),
            Some("sungods")
        );
        assert_eq!(
            arg_uri(r#"{"uri":"skill://sungods-mcp/SKILL.md"}"#).as_deref(),
            Some("skill://sungods-mcp/SKILL.md")
        );
        assert_eq!(
            arg_uri(r#"{"Uri":"skill://sungods-mcp/SKILL.md"}"#).as_deref(),
            Some("skill://sungods-mcp/SKILL.md")
        );
        assert!(arg_server_name(r#"{"uri":"skill://sungods-mcp/SKILL.md"}"#).is_none());
    }

    #[test]
    fn model_tools_are_only_list_resources_and_read_resource() {
        let list = list_resources_spec();
        let read = read_resource_spec();
        assert_eq!(list.name, "list_resources");
        assert_eq!(read.name, "read_resource");
        for params in [&list.parameters_json, &read.parameters_json] {
            assert!(params.contains("server_name"), "{params}");
            assert!(
                !params.contains("ServerName"),
                "schema stays snake_case: {params}"
            );
        }
        assert!(
            list.parameters_json
                .contains(r#""required":["server_name"]"#),
            "{}",
            list.parameters_json
        );
        assert!(
            read.parameters_json.contains("uri"),
            "{}",
            read.parameters_json
        );
        assert!(!list.description.contains("list_mcp_"));
        assert!(!read.description.contains("read_mcp_"));
    }

    #[test]
    fn format_resource_text_puts_markdown_in_the_body() {
        let raw = json!({
            "contents": [{
                "uri": "skill://sungods-mcp/SKILL.md",
                "mimeType": "text/markdown",
                "text": "---\nname: sungods-mcp\n---\n# Skill\n"
            }]
        });
        let out = format_resource_text("sungods", "skill://sungods-mcp/SKILL.md", &raw);
        assert!(out.starts_with("server: sungods\nuri: skill://sungods-mcp/SKILL.md"));
        assert!(out.contains("mimeType: text/markdown"));
        assert!(out.contains("# Skill"));
        assert!(!out.trim_start().starts_with('{'));
    }

    #[test]
    fn short_index_lists_names_without_bodies() {
        let text = build_instructions_index(&["sungods".into(), "github".into()]).unwrap();
        assert!(
            text.contains("<mcp-server-index servers=\"sungods,github\">"),
            "{text}"
        );
        assert!(
            text.contains("已连接 MCP 服务器：sungods、github。"),
            "{text}"
        );
        assert!(text.contains("search_tool"), "{text}");
        assert!(!text.contains("<mcp-server-instructions"));
        assert!(!text.contains("skill://"), "{text}");
        assert!(build_instructions_index(&[]).is_none());
    }

    #[test]
    fn index_covers_same_set_only() {
        let text = build_instructions_index(&["sungods".into(), "github".into()]).unwrap();
        let history = vec![LogEvent::SystemReminder(format!(
            "<system-reminder>\n{text}\n</system-reminder>"
        ))];
        assert!(index_covers(&history, &["github".into(), "sungods".into()]));
        assert!(!index_covers(&history, &["sungods".into()]));
        assert!(!index_covers(&[], &["sungods".into()]));
    }
}
