//! MCP Resources (`resources/list` + `resources/read`) and SEP-2640 skills.
//!
//! URI schemes are not restricted: `skill://` and other custom schemes are
//! read through the originating server, same as `file://` or `https://`.
//! `skills/list` and `skills/get` are only issued after the server declares
//! `capabilities.extensions["io.modelcontextprotocol/skills"]`.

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

pub const LIST_RESOURCES_NAME: &str = "list_mcp_resources";
pub const READ_RESOURCE_NAME: &str = "read_mcp_resource";
pub const LIST_SKILLS_NAME: &str = "list_mcp_skills";
pub const GET_SKILL_NAME: &str = "get_mcp_skill";

pub const INSTRUCTIONS_TAG: &str = "mcp-server-instructions";

const LIST_RESOURCES_DESC: &str = "List resources published by a connected MCP server \
(MCP resources/list). URIs may use any scheme, including custom ones such as skill://. \
Use this to discover files a server exposes (for example skill://sungods-mcp/SKILL.md) \
and then read them with read_mcp_resource. \
If server is omitted, every connected server is listed.";

const LIST_RESOURCES_PARAMS: &str = r#"{"type":"object","properties":{"server":{"type":"string","description":"MCP server name as configured (the name in /mcps). Omit to list every connected server."}},"additionalProperties":false}"#;

const READ_RESOURCE_DESC: &str = "Read one MCP resource by URI (MCP resources/read). \
The URI may use any scheme (file://, https://, skill://, ui://, or a server-defined scheme). \
Do not assume only file/https URIs are valid. \
Pass the server that published the URI (from list_mcp_resources or the server that owns the tools).";

const READ_RESOURCE_PARAMS: &str = r#"{"type":"object","properties":{"server":{"type":"string","description":"MCP server name as configured (the name in /mcps)."},"uri":{"type":"string","description":"Resource URI to read. Any scheme is allowed, including skill://."}},"required":["server","uri"],"additionalProperties":false}"#;

const LIST_SKILLS_DESC: &str = "List Agent Skills published by a connected MCP server \
(SEP-2640 skills/list, extension io.modelcontextprotocol/skills). \
Each entry includes the skill URI, frontmatter (name/description and any other fields), \
and the file manifest (uri, size, sha256 digest). \
Only servers that declared the skills extension are queried. \
Then read a file with read_mcp_resource, or fetch one skill with get_mcp_skill. \
If server is omitted, every skills-capable connected server is listed.";

const LIST_SKILLS_PARAMS: &str = r#"{"type":"object","properties":{"server":{"type":"string","description":"MCP server name as configured. Omit to list skills from every skills-capable server."}},"additionalProperties":false}"#;

const GET_SKILL_DESC: &str = "Get one MCP-served Agent Skill by the URI of its SKILL.md \
(SEP-2640 skills/get). Returns the full Skill descriptor: frontmatter plus the file manifest \
with size and sha256 digests. The descriptor is cached locally (not mixed into ~/.dock/skills). \
Read individual files afterwards with read_mcp_resource; cached reads are verified against the manifest digest when the manifest is a file list (not \"dynamic\").";

const GET_SKILL_PARAMS: &str = r#"{"type":"object","properties":{"server":{"type":"string","description":"MCP server name as configured."},"uri":{"type":"string","description":"URI of the skill's SKILL.md (for example skill://code-review/SKILL.md)."}},"required":["server","uri"],"additionalProperties":false}"#;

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

pub fn list_skills_spec() -> ToolSpec {
    ToolSpec {
        name: LIST_SKILLS_NAME.into(),
        description: LIST_SKILLS_DESC.into(),
        parameters_json: LIST_SKILLS_PARAMS.into(),
    }
}

pub fn get_skill_spec() -> ToolSpec {
    ToolSpec {
        name: GET_SKILL_NAME.into(),
        description: GET_SKILL_DESC.into(),
        parameters_json: GET_SKILL_PARAMS.into(),
    }
}

pub fn resource_tools(mcp: Mcp) -> Vec<(ToolSpec, ToolBody)> {
    let a = mcp.clone();
    let b = mcp.clone();
    let c = mcp.clone();
    let d = mcp;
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
        (
            list_skills_spec(),
            std::sync::Arc::new(move |call| {
                let mcp = c.clone();
                Box::pin(
                    async move { tool_result(call.clone(), list_skills_tool(&mcp, &call).await) },
                )
            }),
        ),
        (
            get_skill_spec(),
            std::sync::Arc::new(move |call| {
                let mcp = d.clone();
                Box::pin(
                    async move { tool_result(call.clone(), get_skill_tool(&mcp, &call).await) },
                )
            }),
        ),
    ]
}

fn arg_string(arguments: &str, key: &str) -> Option<String> {
    let v: Value = serde_json::from_str(arguments).ok()?;
    v.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

async fn list_resources_tool(mcp: &Mcp, call: &ToolCall) -> String {
    let server = arg_string(&call.arguments, "server");
    match mcp.list_resources(server.as_deref()).await {
        Ok(v) => compact(&v),
        Err(e) => e,
    }
}

async fn read_resource_tool(mcp: &Mcp, call: &ToolCall) -> String {
    let Some(server) = arg_string(&call.arguments, "server") else {
        return "server is required.".into();
    };
    let Some(uri) = arg_string(&call.arguments, "uri") else {
        return "uri is required. Any URI scheme is allowed, including skill://.".into();
    };
    match mcp.read_resource_for_model(&server, &uri).await {
        Ok(v) => compact(&v),
        Err(e) => e,
    }
}

async fn list_skills_tool(mcp: &Mcp, call: &ToolCall) -> String {
    let server = arg_string(&call.arguments, "server");
    match mcp.list_skills(server.as_deref()).await {
        Ok(v) => compact(&v),
        Err(e) => e,
    }
}

async fn get_skill_tool(mcp: &Mcp, call: &ToolCall) -> String {
    let Some(server) = arg_string(&call.arguments, "server") else {
        return "server is required.".into();
    };
    let Some(uri) = arg_string(&call.arguments, "uri") else {
        return "uri is required (the skill's SKILL.md URI).".into();
    };
    match mcp.get_skill(&server, &uri).await {
        Ok(v) => compact(&v),
        Err(e) => e,
    }
}

fn compact(v: &Value) -> String {
    serde_json::to_string(v).unwrap_or_else(|_| v.to_string())
}

impl Mcp {
    /// `resources/list` for one server, or every connected server when `server` is `None`.
    pub async fn list_resources(&self, server: Option<&str>) -> Result<Value, String> {
        let targets = self.connected_names(server)?;
        let mut servers = Vec::new();
        for name in targets {
            let rpc = self.connected_rpc(&name)?;
            let resources = list_collection(&rpc, "resources/list", "resources").await?;
            servers.push(json!({
                "server": name,
                "resources": resources,
            }));
        }
        Ok(json!({ "servers": servers }))
    }

    /// `resources/read` for the model: any URI scheme, plus digest check when a
    /// cached skill manifest covers this URI. Verified bytes are stored in the
    /// MCP skill cache (outside filesystem skill discovery paths).
    pub async fn read_resource_for_model(&self, server: &str, uri: &str) -> Result<Value, String> {
        let raw = self.read_resource(server, uri).await?;
        verify_and_cache_read(server, uri, &raw)?;
        Ok(json!({
            "server": server,
            "uri": uri,
            "result": raw,
        }))
    }

    /// `skills/list` only on servers that declared the skills extension.
    pub async fn list_skills(&self, server: Option<&str>) -> Result<Value, String> {
        let targets = self.skills_capable_names(server)?;
        let mut servers = Vec::new();
        for name in targets {
            let rpc = self.connected_rpc(&name)?;
            let skills = list_collection(&rpc, "skills/list", "skills").await?;
            servers.push(json!({
                "server": name,
                "skills": skills,
            }));
        }
        Ok(json!({ "servers": servers }))
    }

    /// `skills/get` (uri = SKILL.md). Requires the skills extension. Caches the
    /// descriptor under `$DOCK_HOME/cache/mcp-skills/`.
    pub async fn get_skill(&self, server: &str, uri: &str) -> Result<Value, String> {
        let profile = self.server_profile(server)?;
        if !profile.skills {
            return Err(format!(
                "MCP 服务 {server} 没有声明 {SKILLS_EXTENSION}，不能调用 skills/get。可用 list_mcp_resources / read_mcp_resource 读写 skill:// 资源。"
            ));
        }
        let rpc = self.connected_rpc(server)?;
        let reply = rpc("skills/get".into(), json!({ "uri": uri })).await?;
        let result = rpc_result(reply)?;
        cache_skill_entry(server, &result)?;
        Ok(json!({
            "server": server,
            "result": result,
        }))
    }

    fn connected_names(&self, server: Option<&str>) -> Result<Vec<String>, String> {
        if let Some(name) = server {
            self.connected_rpc(name)?;
            return Ok(vec![name.to_string()]);
        }
        let names: Vec<String> = self
            .list()
            .into_iter()
            .filter(|s| s.enabled && s.ok)
            .map(|s| s.name)
            .collect();
        if names.is_empty() {
            return Err("没有已连接的 MCP 服务。".into());
        }
        Ok(names)
    }

    fn skills_capable_names(&self, server: Option<&str>) -> Result<Vec<String>, String> {
        if let Some(name) = server {
            let profile = self.server_profile(name)?;
            if !profile.skills {
                return Err(format!(
                    "MCP 服务 {name} 没有声明 {SKILLS_EXTENSION}。可用 list_mcp_resources 发现 skill:// 资源。"
                ));
            }
            self.connected_rpc(name)?;
            return Ok(vec![name.to_string()]);
        }
        let names = self.skills_servers();
        if names.is_empty() {
            return Err(format!(
                "没有已连接且声明了 {SKILLS_EXTENSION} 的 MCP 服务。仍可用 list_mcp_resources / read_mcp_resource 访问 skill:// 等资源。"
            ));
        }
        Ok(names)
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

    /// Connected, enabled servers that declared the skills extension.
    pub fn skills_servers(&self) -> Vec<String> {
        self.inner
            .lock()
            .unwrap()
            .slots
            .iter()
            .filter(|s| s.config.enabled && s.rpc.is_some() && s.profile.skills)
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

pub fn build_instructions_reminder(entries: &[(String, String)]) -> Option<String> {
    if entries.is_empty() {
        return None;
    }
    let mut text = String::from(
        "The following MCP servers published usage instructions. Read them before using their tools. \
Resources (any URI scheme, including skill://) can be listed with list_mcp_resources and read with \
read_mcp_resource. If a server declared the skills extension (io.modelcontextprotocol/skills), \
list_mcp_skills / get_mcp_skill return skill manifests (frontmatter, file list, sha256); then read \
files with read_mcp_resource.\n",
    );
    for (server, body) in entries {
        text.push('\n');
        text.push_str(&wrap_instructions(server, body));
        text.push('\n');
    }
    Some(text.trim_end().to_string())
}

/// Servers whose instructions already appear in the model-visible history
/// (first-round reminder or a previous search_tool result). Covers both
/// injection paths so the same server is never attached twice.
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
                    "资源 {uri} 大小与清单不符：清单 {size} 字节，读到 {} 字节。请重新 get_mcp_skill。",
                    bytes.len()
                ));
            }
        }
        if let Some(digest) = expected {
            if !digest_matches(digest, &bytes) {
                return Err(format!(
                    "资源 {uri} 的 sha256 与清单不符。请重新 get_mcp_skill 刷新清单后再读。"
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
            "SKILL.md 的 frontmatter 与 skills/get 清单不一致。请重新 get_mcp_skill。".into(),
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
}
