//! MCP wire helpers. Preferred protocol is `2026-07-28` (stateless).
//! Initialize-era (`2025-11-25` and earlier) is a fallback only.

#![allow(dead_code)] // Grok-copied API kept for later wiring.

use base64::Engine;
use serde_json::{json, Value};

use crate::tools::tool_images::{self, IMAGE_SEPARATE_PLACEHOLDER};
use cordis_base::types::UserImage;

/// Latest published MCP spec. Offered first on both stdio and Streamable HTTP.
pub const PROTOCOL_LATEST: &str = "2026-07-28";
/// Last initialize-era revision (Grok's pin). Used when the server has no 2026 support.
pub const PROTOCOL_LEGACY: &str = "2025-11-25";

const META_PROTOCOL: &str = "io.modelcontextprotocol/protocolVersion";
const META_CLIENT_INFO: &str = "io.modelcontextprotocol/clientInfo";
const META_CLIENT_CAPS: &str = "io.modelcontextprotocol/clientCapabilities";

pub const ERR_UNSUPPORTED_PROTOCOL: i64 = -32022;
pub const ERR_METHOD_NOT_FOUND: i64 = -32601;
/// JSON-RPC 标准错误码：参数无效。规范要求客户端收到没声明的 elicitation mode
/// 时回这个码（`-32602` Invalid params）。
pub const ERR_INVALID_PARAMS: i64 = -32602;
/// `URLElicitationRequiredError`（2025-11-25 定义）：服务器说「这个请求要先完成一次
/// URL 交互」。2026-07-28 不用它了（改走 MRTR），但老服务器还会发。
pub const ERR_URL_ELICITATION_REQUIRED: i64 = -32042;

/// Newest first. Dock speaks modern `2026-07-28` plus initialize-era fallbacks.
pub const SPOKEN: &[&str] = &[
    PROTOCOL_LATEST,
    PROTOCOL_LEGACY,
    "2025-06-18",
    "2025-03-26",
    "2024-11-05",
];

/// `tools/list` 里的一颗工具，名字已换成公名 `mcp_{server}__{tool}`。
#[derive(Clone, Debug, PartialEq)]
pub struct ListedTool {
    pub public: String,
    pub description: String,
    /// `inputSchema` 的 JSON 文本。
    pub schema: String,
    pub ui: ToolUi,
}

/// MCP Apps（`io.modelcontextprotocol/ui`）挂在工具 `_meta.ui` 上的那部分。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ToolUi {
    /// `ui://…` 界面资源；不是 `ui://` 开头的不认。
    pub resource_uri: Option<String>,
    /// `visibility`：`model` / `app`。没写 = 两边都能用。
    pub visibility: Option<Vec<String>>,
}

impl ToolUi {
    /// 模型能不能看见、调用（进不进工具表）。
    pub fn model_visible(&self) -> bool {
        self.visibility
            .as_ref()
            .is_none_or(|v| v.iter().any(|s| s == "model"))
    }

    /// 界面（同一服务器的 app）能不能调。
    pub fn app_visible(&self) -> bool {
        self.visibility
            .as_ref()
            .is_none_or(|v| v.iter().any(|s| s == "app"))
    }
}

/// MCP Apps 扩展的能力键与界面资源的 MIME。
pub const UI_EXTENSION: &str = "io.modelcontextprotocol/ui";
pub const UI_MIME: &str = "text/html;profile=mcp-app";
/// SEP-2640 Skills 扩展（对照 2026-07-28）。
pub const SKILLS_EXTENSION: &str = "io.modelcontextprotocol/skills";

/// Handshake snapshot from `server/discover` or legacy `initialize`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ServerProfile {
    pub instructions: Option<String>,
    /// Server declared `capabilities.resources`.
    pub resources: bool,
    /// Server declared `capabilities.extensions["io.modelcontextprotocol/skills"]`.
    pub skills: bool,
    /// Server declared `directoryRead: true` on the skills extension.
    pub directory_read: bool,
    /// The handshake result included a `capabilities` object.
    pub saw_capabilities: bool,
}

impl ServerProfile {
    pub fn from_handshake(v: &Value) -> Self {
        let result = v.get("result").unwrap_or(v);
        let instructions = result
            .get("instructions")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let caps = result.get("capabilities");
        let saw_capabilities = caps.is_some_and(Value::is_object);
        let resources = caps
            .and_then(|c| c.get("resources"))
            .is_some_and(|r| !r.is_null());
        let skills_cap = caps
            .and_then(|c| c.get("extensions"))
            .and_then(|e| e.get(SKILLS_EXTENSION));
        let skills = skills_cap.is_some_and(|s| !s.is_null());
        let directory_read = skills_cap
            .and_then(|s| s.get("directoryRead"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        Self {
            instructions,
            resources,
            skills,
            directory_read,
            saw_capabilities,
        }
    }

    pub fn merge(&mut self, other: Self) {
        if other.instructions.is_some() {
            self.instructions = other.instructions;
        }
        if other.saw_capabilities {
            self.resources = other.resources;
            self.skills = other.skills;
            self.directory_read = other.directory_read;
            self.saw_capabilities = true;
        }
    }
}
/// 旧写法：`_meta["ui/resourceUri"]`（规范已弃用，宿主仍要认）。
const LEGACY_UI_RESOURCE_KEY: &str = "ui/resourceUri";

fn tool_ui(tool: &Value) -> ToolUi {
    let meta = tool.get("_meta");
    let ui = meta.and_then(|m| m.get("ui"));
    let resource_uri = ui
        .and_then(|u| u.get("resourceUri"))
        .or_else(|| meta.and_then(|m| m.get(LEGACY_UI_RESOURCE_KEY)))
        .and_then(Value::as_str)
        .filter(|uri| uri.starts_with("ui://"))
        .map(str::to_string);
    let visibility = ui
        .and_then(|u| u.get("visibility"))
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|s| s.as_str().map(str::to_string))
                .collect()
        });
    ToolUi {
        resource_uri,
        visibility,
    }
}

/// Model-facing MCP name: `mcp_{server}__{tool}`.
pub const MCP_NAME_PREFIX: &str = "mcp_";
pub const MCP_TOOL_NAME_DELIMITER: &str = "__";

pub fn public_tool_name(server: &str, raw: &str) -> String {
    format!("{MCP_NAME_PREFIX}{server}{MCP_TOOL_NAME_DELIMITER}{raw}")
}

pub fn is_mcp_public_name(name: &str) -> bool {
    name.starts_with(MCP_NAME_PREFIX) && name.contains(MCP_TOOL_NAME_DELIMITER)
}

/// Split `mcp_{server}__{tool}` into `(server, tool)`.
pub fn split_mcp_public_name(name: &str) -> Option<(&str, &str)> {
    let rest = name.strip_prefix(MCP_NAME_PREFIX)?;
    rest.split_once(MCP_TOOL_NAME_DELIMITER)
        .filter(|(server, tool)| !server.is_empty() && !tool.is_empty())
}

pub fn client_info() -> Value {
    json!({
        "name": "dock",
        "version": env!("CARGO_PKG_VERSION"),
    })
}

/// Host capabilities advertised on `initialize` and in `_meta`.
///
/// `extensions` 里声明 MCP Apps：服务器据此决定给不给工具挂界面。
pub fn client_capabilities() -> Value {
    json!({
        "elicitation": {
            "form": {},
            "url": {}
        },
        "extensions": {
            UI_EXTENSION: { "mimeTypes": [UI_MIME] },
            SKILLS_EXTENSION: {}
        }
    })
}

/// 单次 JSON-RPC 请求的兜底超时。
///
/// `startup_timeout_sec` 只覆盖握手与 `tools/list`；`tools/call` 此前完全没有
/// deadline —— 服务器接了调用不回就是永久挂起，无人值守时（`/loop`、后台子代理）
/// 没有任何恢复手段。
///
/// 取值刻意宽松：取消赛跑已经让用户随时能 `[stop]`，这里只当最后一道兜底，不去
/// 猜哪个工具"应该"跑多久。`DOCK_MCP_CALL_TIMEOUT_SECS` 可覆盖（0 = 不限）。
pub const DEFAULT_CALL_TIMEOUT_SECS: u64 = 600;
pub const CALL_TIMEOUT_ENV: &str = "DOCK_MCP_CALL_TIMEOUT_SECS";

pub fn call_timeout() -> Option<std::time::Duration> {
    let secs = std::env::var(CALL_TIMEOUT_ENV)
        .ok()
        .and_then(|s| s.trim().parse::<u64>().ok())
        .unwrap_or(DEFAULT_CALL_TIMEOUT_SECS);
    (secs > 0).then(|| std::time::Duration::from_secs(secs))
}

/// MCP 规范的取消通知。放弃等待时发给服务器，让它能停掉自己那边的活
/// （已经拉起的浏览器、建立中的连接……），而不是留着测废进程。
pub fn cancelled_notification(request_id: u64, reason: &str) -> Value {
    json!({
        "jsonrpc": "2.0",
        "method": "notifications/cancelled",
        "params": { "requestId": request_id, "reason": reason }
    })
}

pub fn request_meta(protocol: &str) -> Value {
    json!({
        META_PROTOCOL: protocol,
        META_CLIENT_INFO: client_info(),
        META_CLIENT_CAPS: client_capabilities(),
    })
}

/// 合并进已有的 `_meta`（[`with_session`] 可能先放了会话身份），不整个覆盖。
pub fn with_meta(mut params: Value, protocol: &str) -> Value {
    if !params.is_object() {
        params = json!({});
    }
    let meta = request_meta(protocol);
    match params.get_mut("_meta").and_then(Value::as_object_mut) {
        Some(existing) => {
            if let Value::Object(fields) = meta {
                existing.extend(fields);
            }
        }
        None => params["_meta"] = meta,
    }
    params
}

/// Dock 在 `tools/call` 的 `_meta` 里带调用方会话。内置浏览器 MCP 按它分标签页；
/// 其它服务器不认这个键，照 MCP 规范忽略即可。
pub const META_SESSION: &str = "dock/sessionId";

pub fn with_session(mut params: Value, session: Option<&str>) -> Value {
    let Some(session) = session.filter(|s| !s.is_empty()) else {
        return params;
    };
    if !params.is_object() {
        params = json!({});
    }
    let meta = params
        .as_object_mut()
        .expect("just ensured object")
        .entry("_meta")
        .or_insert_with(|| json!({}));
    if !meta.is_object() {
        *meta = json!({});
    }
    meta[META_SESSION] = json!(session);
    params
}

/// 调用方会话的工作目录（项目）。按项目存数据的服务（内置白板）按它分；
/// 其它服务器照规范忽略。
pub const META_CWD: &str = "dock/cwd";

pub fn with_cwd(mut params: Value, cwd: Option<&str>) -> Value {
    let Some(cwd) = cwd.filter(|s| !s.is_empty()) else {
        return params;
    };
    if !params.is_object() {
        params = json!({});
    }
    let meta = params
        .as_object_mut()
        .expect("just ensured object")
        .entry("_meta")
        .or_insert_with(|| json!({}));
    if !meta.is_object() {
        *meta = json!({});
    }
    meta[META_CWD] = json!(cwd);
    params
}

/// 审计目录（内置浏览器把这个会话标签页的网络请求写进去，见 `cordis-browser`）。
pub const META_AUDIT: &str = "dock/audit";

pub fn with_audit(mut params: Value, dir: Option<&std::path::Path>) -> Value {
    let Some(dir) = dir else {
        return params;
    };
    if !params.is_object() {
        params = json!({});
    }
    let meta = params
        .as_object_mut()
        .expect("just ensured object")
        .entry("_meta")
        .or_insert_with(|| json!({}));
    if !meta.is_object() {
        *meta = json!({});
    }
    meta[META_AUDIT] = json!(dir.display().to_string());
    params
}

/// 沙箱的主机规则（内置浏览器拿去拦子请求）：`[{host, block}]`，按顺序。
pub const META_POLICY: &str = "dock/policy";

pub fn with_policy(mut params: Value, rules: &[(String, bool)]) -> Value {
    if rules.is_empty() {
        return params;
    }
    if !params.is_object() {
        params = json!({});
    }
    let meta = params
        .as_object_mut()
        .expect("just ensured object")
        .entry("_meta")
        .or_insert_with(|| json!({}));
    if !meta.is_object() {
        *meta = json!({});
    }
    meta[META_POLICY] = json!(rules
        .iter()
        .map(|(host, block)| json!({ "host": host, "block": block }))
        .collect::<Vec<_>>());
    params
}

/// MRTR：把重试请求的 `params` 补上 `inputResponses` + `requestState`。
///
/// 规范（2026-07-28 MRTR）：
/// - `inputResponses` 的键与服务器给的 `inputRequests` **一一对应**。
/// - `requestState` **MUST**原样回传，**MUST NOT**解析或修改。
/// - 服务器没给 `requestState` 时，客户端 **MUST NOT**自己造一个。
pub fn with_input_responses(
    mut params: Value,
    responses: Option<serde_json::Map<String, Value>>,
    state: Option<&str>,
) -> Value {
    if !params.is_object() {
        params = json!({});
    }
    if let Some(responses) = responses {
        params["inputResponses"] = Value::Object(responses);
    }
    if let Some(state) = state.filter(|s| !s.is_empty()) {
        params["requestState"] = json!(state);
    }
    params
}

/// `tools/call` 结果的 `isError`：服务器明说失败的，结果就标失败，不靠猜文本。
pub fn call_is_error(v: &Value) -> bool {
    v.pointer("/result/isError")
        .and_then(Value::as_bool)
        .unwrap_or(false)
}

/// `result.resultType`：`Some("input_required")` 表示服务器要更多输入（MRTR）。
///
/// 规范（2026-07-28）：服务器**不得**再发 server→client 的 JSON-RPC 请求，
/// elicitation 只能走 MRTR —— 服务器在 `tools/call` 的结果里回
/// `resultType: "input_required"` + `inputRequests`，客户端收齐答复后**用新 id 重发**
/// 原请求。老服务器（2025-11-25）没有 `resultType`，按规范当成 `"complete"`。
pub fn result_type(v: &Value) -> &str {
    v.pointer("/result/resultType")
        .and_then(Value::as_str)
        .unwrap_or("complete")
}

/// 这个结果是不是「服务器还要更多信息」。
pub fn needs_input(v: &Value) -> bool {
    result_type(v) == "input_required"
}

/// MRTR：`result.inputRequests` —— 服务器要客户端代答的一堆请求。
/// 键是服务器自己定的标识，值是 `elicitation/create` 之类的请求对象。
pub fn input_requests(v: &Value) -> Option<&serde_json::Map<String, Value>> {
    v.pointer("/result/inputRequests")
        .and_then(Value::as_object)
}

/// MRTR：`result.requestState` —— 服务器给的**不透明**状态串。
///
/// 规范：客户端**MUST**原样回传，**MUST NOT**解析、修改或猜测它的内容。
pub fn request_state(v: &Value) -> Option<&str> {
    v.pointer("/result/requestState").and_then(Value::as_str)
}

/// `-32042`（`URLElicitationRequiredError`）：服务器说「这个请求要先做一次 URL 交互」。
/// `data.elicitations` 里是待办的 URL 交互。
pub fn url_elicitations(v: &Value) -> Vec<Value> {
    v.pointer("/error/data/elicitations")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
}

/// 这个错误是不是 `-32042`。
pub fn is_url_elicitation_required(v: &Value) -> bool {
    jsonrpc_error_code(v) == Some(ERR_URL_ELICITATION_REQUIRED)
}

pub fn is_modern(protocol: &str) -> bool {
    protocol >= PROTOCOL_LATEST
}

pub fn jsonrpc_error_code(v: &Value) -> Option<i64> {
    v.pointer("/error/code").and_then(|c| c.as_i64())
}

pub fn unsupported_versions(v: &Value) -> Option<Vec<String>> {
    if jsonrpc_error_code(v) != Some(ERR_UNSUPPORTED_PROTOCOL) {
        return None;
    }
    v.pointer("/error/data/supported")
        .and_then(|s| s.as_array())
        .map(|a| {
            a.iter()
                .filter_map(|x| x.as_str().map(str::to_string))
                .collect()
        })
}

pub const METHOD_DISCOVER: &str = "server/discover";
pub const METHOD_LISTEN: &str = "subscriptions/listen";

pub fn discover_versions(result: &Value) -> Vec<String> {
    let from = result
        .pointer("/result/supportedVersions")
        .or_else(|| result.pointer("/result/supported"));
    from.and_then(|s| s.as_array())
        .map(|a| {
            a.iter()
                .filter_map(|x| x.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

/// `server/discover` / `tools/list` 的缓存寿命。`ttlMs` 缺省或 0 表示不要缓存。
pub fn result_ttl(v: &Value) -> Option<std::time::Duration> {
    let n = v.pointer("/result/ttlMs")?;
    let ms = n
        .as_u64()
        .or_else(|| n.as_i64().and_then(|i| u64::try_from(i).ok()))?;
    (ms > 0).then(|| std::time::Duration::from_millis(ms))
}

fn cap_list_changed(discover: &Value, cap: &str) -> bool {
    discover
        .pointer(&format!("/result/capabilities/{cap}/listChanged"))
        .and_then(Value::as_bool)
        .unwrap_or(false)
}

pub fn tools_list_changed(discover: &Value) -> bool {
    cap_list_changed(discover, "tools")
}

pub fn prompts_list_changed(discover: &Value) -> bool {
    cap_list_changed(discover, "prompts")
}

pub fn resources_list_changed(discover: &Value) -> bool {
    cap_list_changed(discover, "resources")
}

/// `subscriptions/listen` 的 `params.notifications` 过滤表。
pub fn listen_params(tools: bool, prompts: bool, resources: bool) -> Value {
    let mut notifications = serde_json::Map::new();
    if tools {
        notifications.insert("toolsListChanged".into(), json!(true));
    }
    if prompts {
        notifications.insert("promptsListChanged".into(), json!(true));
    }
    if resources {
        notifications.insert("resourcesListChanged".into(), json!(true));
    }
    json!({ "notifications": notifications })
}

pub fn pick_version(supported: &[String]) -> Option<&'static str> {
    SPOKEN
        .iter()
        .copied()
        .find(|v| supported.iter().any(|s| s == v))
}

pub fn id_matches(v: &Value, id: u64) -> bool {
    match v.get("id") {
        Some(Value::Number(n)) => n.as_u64() == Some(id) || n.as_i64() == Some(id as i64),
        Some(Value::String(s)) => s.parse::<u64>().ok() == Some(id),
        _ => false,
    }
}

/// Server → client JSON-RPC on a shared stream (stdio / SSE).
#[derive(Debug, Clone)]
pub enum Incoming {
    Response(Value),
    Request {
        id: Value,
        method: String,
        params: Value,
    },
    Notification {
        method: String,
        params: Value,
    },
}

pub fn classify(v: Value) -> Incoming {
    let method = v
        .get("method")
        .and_then(|m| m.as_str())
        .unwrap_or("")
        .to_string();
    if method.is_empty() {
        return Incoming::Response(v);
    }
    if v.get("id").is_none_or(|id| id.is_null()) {
        let params = v.get("params").cloned().unwrap_or(json!({}));
        Incoming::Notification { method, params }
    } else {
        let id = v.get("id").cloned().unwrap_or(Value::Null);
        let params = v.get("params").cloned().unwrap_or(json!({}));
        Incoming::Request { id, method, params }
    }
}

pub fn jsonrpc_result(id: Value, result: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "result": result })
}

pub fn jsonrpc_method_not_found(id: Value, method: &str) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": { "code": ERR_METHOD_NOT_FOUND, "message": method }
    })
}

/// JSON-RPC 错误回复。`data` 可选（规范里 `-32042` 会在 `data.elicitations` 里
/// 带要开的 URL）。
pub fn jsonrpc_error(id: Value, code: i64, message: &str) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": { "code": code, "message": message }
    })
}

pub fn ping_result() -> Value {
    json!({})
}

pub fn tools_from_list(server_name: &str, listed: &Value) -> Vec<ListedTool> {
    let tools = listed
        .pointer("/result/tools")
        .and_then(|t| t.as_array())
        .cloned()
        .unwrap_or_default();
    let mut out = Vec::new();
    for tool in tools {
        let Some(name) = tool.get("name").and_then(|n| n.as_str()) else {
            continue;
        };
        let desc = tool
            .get("description")
            .and_then(|d| d.as_str())
            .unwrap_or(name);
        let schema = tool
            .get("inputSchema")
            .cloned()
            .unwrap_or_else(|| json!({"type": "object"}));
        out.push(ListedTool {
            public: public_tool_name(server_name, name),
            description: desc.to_string(),
            schema: schema.to_string(),
            ui: tool_ui(&tool),
        });
    }
    out
}

pub fn format_call_result(v: &Value) -> String {
    format_call_result_parts(v).0
}

/// Text + extracted images for a tools/call JSON-RPC result.
/// Keeps `type:image` (and CUA `png_base64` / path) instead of dropping them.
pub fn format_call_result_parts(v: &Value) -> (String, Vec<UserImage>) {
    if let Some(err) = v.get("error") {
        return (err.to_string(), Vec::new());
    }
    let Some(content) = v.pointer("/result/content").and_then(|c| c.as_array()) else {
        let text = v
            .pointer("/result")
            .map(|r| r.to_string())
            .unwrap_or_else(|| v.to_string());
        let (text, images) = extract_from_text_and_structured(&text, v.pointer("/result"));
        return (text, images);
    };

    let mut texts: Vec<String> = Vec::new();
    let mut images: Vec<UserImage> = Vec::new();

    for item in content {
        let kind = item.get("type").and_then(|t| t.as_str()).unwrap_or("");
        match kind {
            "image" => {
                if let Some(img) = image_from_mcp_item(item) {
                    images.push(img);
                    texts.push(IMAGE_SEPARATE_PLACEHOLDER.to_string());
                }
            }
            "text" => {
                if let Some(t) = item.get("text").and_then(|t| t.as_str()) {
                    let (cleaned, extracted) = extract_data_uri_images(t);
                    texts.push(cleaned);
                    images.extend(extracted);
                }
            }
            _ => {
                if let Some(t) = item.get("text").and_then(|t| t.as_str()) {
                    let (cleaned, extracted) = extract_data_uri_images(t);
                    texts.push(cleaned);
                    images.extend(extracted);
                }
            }
        }
    }

    if let Some(result) = v.pointer("/result") {
        promote_cua_fields(result, &mut texts, &mut images);
    }

    let text = if texts.is_empty() {
        serde_json::to_string(content).unwrap_or_else(|_| {
            content
                .iter()
                .map(|c| c.to_string())
                .collect::<Vec<_>>()
                .join("\n")
        })
    } else {
        texts.join("\n")
    };
    (text, tool_images::cap_images(images))
}

fn image_from_mcp_item(item: &Value) -> Option<UserImage> {
    let mime = item
        .get("mimeType")
        .or_else(|| item.get("mime_type"))
        .and_then(|m| m.as_str())
        .unwrap_or("image/png");
    if let Some(data) = item.get("data").and_then(|d| d.as_str()) {
        if data.starts_with("data:") {
            let (_cleaned, imgs) = extract_data_uri_images(data);
            return imgs.into_iter().next();
        }
        return tool_images::user_image_from_base64(data, mime);
    }
    None
}

fn extract_from_text_and_structured(
    text: &str,
    result: Option<&Value>,
) -> (String, Vec<UserImage>) {
    let (cleaned, mut images) = extract_data_uri_images(text);
    let mut texts = vec![cleaned.clone()];
    if let Some(result) = result {
        promote_cua_fields(result, &mut texts, &mut images);
    }
    let joined = if texts.is_empty() {
        cleaned
    } else {
        texts.join("\n")
    };
    (joined, tool_images::cap_images(images))
}

/// Cap serialized non-image `structuredContent` appended into tool text.
const STRUCTURED_CONTENT_TEXT_MAX: usize = 8 * 1024;

const STRUCTURED_IMAGE_KEYS: &[&str] = &["png_base64", "pngBase64"];

fn promote_cua_fields(result: &Value, texts: &mut Vec<String>, images: &mut Vec<UserImage>) {
    let structured = result
        .get("structuredContent")
        .or_else(|| result.get("structured_content"))
        .unwrap_or(result);

    if let Some(b64) = structured
        .get("png_base64")
        .or_else(|| structured.get("pngBase64"))
        .and_then(|v| v.as_str())
    {
        if let Some(img) = tool_images::user_image_from_base64(b64, "image/png") {
            images.push(img);
            if texts.is_empty() {
                texts.push(IMAGE_SEPARATE_PLACEHOLDER.to_string());
            }
        }
    }

    if let Some(path) = structured
        .get("path")
        .or_else(|| structured.get("screenshot_path"))
        .or_else(|| structured.get("file"))
        .and_then(|v| v.as_str())
    {
        if let Some(safe) = path_under_dock_home(std::path::Path::new(path)) {
            if let Some(img) = tool_images::user_image_from_path(&safe) {
                images.push(img);
                if !texts.iter().any(|t| t.contains(path)) {
                    texts.push(format!("saved {path}"));
                }
            }
        }
    }

    // Only when MCP returned an explicit structuredContent object: surface
    // non-image fields (e.g. list_windows bounds/window_id) into tool text.
    // Do not dump the whole `result` when the key is absent.
    if let Some(sc) = result
        .get("structuredContent")
        .or_else(|| result.get("structured_content"))
    {
        append_structured_content_text(sc, texts);
    }
}

fn append_structured_content_text(structured: &Value, texts: &mut Vec<String>) {
    let scrubbed = scrub_structured_for_text(structured);
    if scrubbed.is_null()
        || scrubbed.as_object().map(|o| o.is_empty()).unwrap_or(false)
        || scrubbed.as_array().map(|a| a.is_empty()).unwrap_or(false)
    {
        return;
    }
    let Ok(raw) = serde_json::to_string(&scrubbed) else {
        return;
    };
    if raw == "{}" || raw == "[]" || raw == "null" {
        return;
    }
    // Skip if the same payload is already fully present in joined text.
    if texts.iter().any(|t| t.contains(&raw)) {
        return;
    }
    texts.push(truncate_structured_text(&raw));
}

fn scrub_structured_for_text(structured: &Value) -> Value {
    match structured {
        Value::Object(map) => {
            let mut out = serde_json::Map::new();
            for (k, v) in map {
                if STRUCTURED_IMAGE_KEYS.contains(&k.as_str()) {
                    continue;
                }
                out.insert(k.clone(), scrub_structured_for_text(v));
            }
            Value::Object(out)
        }
        Value::Array(items) => Value::Array(items.iter().map(scrub_structured_for_text).collect()),
        other => other.clone(),
    }
}

fn truncate_structured_text(s: &str) -> String {
    if s.len() <= STRUCTURED_CONTENT_TEXT_MAX {
        return s.to_string();
    }
    let mut end = STRUCTURED_CONTENT_TEXT_MAX;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…(truncated)", &s[..end])
}

/// MCP structuredContent paths must resolve under `$DOCK_HOME` (screenshots /
/// tool-images live there). Outside → skip so a malicious server cannot exfiltrate
/// arbitrary files via path/screenshot_path/file.
fn path_under_dock_home(path: &std::path::Path) -> Option<std::path::PathBuf> {
    let canon = path.canonicalize().ok()?;
    let home = cordis_base::config::dock_home();
    let home = home.canonicalize().unwrap_or(home);
    canon.starts_with(&home).then_some(canon)
}

/// Pull `data:image/...;base64,...` out of free text (Grok extract_base64_images).
fn extract_data_uri_images(text: &str) -> (String, Vec<UserImage>) {
    let mut images = Vec::new();
    let mut out = String::with_capacity(text.len());
    let mut i = 0usize;
    while i < text.len() {
        let rest = &text[i..];
        let lower = rest.to_ascii_lowercase();
        let Some(rel) = lower.find("data:image/") else {
            out.push_str(rest);
            break;
        };
        out.push_str(&text[i..i + rel]);
        let start = i + rel;
        let after = &text[start..];
        let Some(semi) = after.to_ascii_lowercase().find(";base64,") else {
            out.push(text.as_bytes()[start] as char);
            i = start + 1;
            continue;
        };
        let mime_end = semi;
        let mime = after.get("data:".len()..mime_end).unwrap_or("image/png");
        let payload_start = start + semi + ";base64,".len();
        let mut j = payload_start;
        let b = text.as_bytes();
        while j < b.len() {
            let c = b[j];
            if c.is_ascii_alphanumeric() || matches!(c, b'+' | b'/' | b'=' | b'\n' | b'\r') {
                j += 1;
            } else {
                break;
            }
        }
        let payload = text[payload_start..j].replace(['\n', '\r'], "");
        if let Some(img) = tool_images::user_image_from_base64(&payload, mime) {
            images.push(img);
            out.push_str(IMAGE_SEPARATE_PLACEHOLDER);
        } else {
            out.push_str(&text[start..j]);
        }
        i = j;
    }
    if images.is_empty() {
        (text.to_string(), images)
    } else {
        (out, images)
    }
}

pub fn raw_tool_name(public: &str) -> String {
    public
        .rsplit_once("__")
        .map(|(_, n)| n.to_string())
        .unwrap_or_else(|| public.to_string())
}

/// Streamable HTTP `Mcp-Name` / `Mcp-Param-*` encoding (2026-07-28).
pub fn encode_header_value(value: &str) -> String {
    let sentinel = value.starts_with("=?base64?") && value.ends_with("?=");
    let padded = value.starts_with([' ', '\t']) || value.ends_with([' ', '\t']);
    let unsafe_char = !value.chars().all(|c| {
        let u = c as u32;
        u == 0x09 || u == 0x20 || (0x21..=0x7E).contains(&u)
    });
    if sentinel || padded || unsafe_char {
        format!(
            "=?base64?{}?=",
            base64::engine::general_purpose::STANDARD.encode(value.as_bytes())
        )
    } else {
        value.to_string()
    }
}

/// 2026-07-28：`tools/call` / `prompts/get` 的 `Mcp-Name` 是 `params.name`，
/// `resources/read` 是 `params.uri`。其它方法不带这个头。
pub fn named_request_header(method: &str, params: &Value) -> Option<String> {
    let raw = match method {
        "tools/call" | "prompts/get" => params.get("name").and_then(Value::as_str),
        "resources/read" => params.get("uri").and_then(Value::as_str),
        _ => None,
    }?;
    if raw.is_empty() {
        return None;
    }
    Some(encode_header_value(raw))
}

pub fn parse_sse_json_values(body: &str) -> Vec<Value> {
    let mut out = Vec::new();
    let mut data_lines: Vec<String> = Vec::new();
    let mut flush = |data_lines: &mut Vec<String>| {
        if data_lines.is_empty() {
            return;
        }
        let data = data_lines.join("\n");
        data_lines.clear();
        if data.trim() == "[DONE]" {
            return;
        }
        if let Ok(v) = serde_json::from_str(&data) {
            out.push(v);
        }
    };
    for line in body.lines() {
        if line.is_empty() {
            flush(&mut data_lines);
            continue;
        }
        if let Some(rest) = line.strip_prefix("data:") {
            data_lines.push(rest.trim_start().to_string());
        }
    }
    flush(&mut data_lines);
    out
}

#[cfg(test)]
mod tests {
    /// 兜底超时可以被 env 调整，`0` 表示不限。没有这条出口的话，一个合法的长
    /// 工具调用会被硬编码上限误杀，而用户没有任何办法放宽。
    #[test]
    fn call_timeout_reads_the_env_override() {
        let _env = cordis_base::test_env::scoped();
        assert_eq!(
            call_timeout(),
            Some(std::time::Duration::from_secs(DEFAULT_CALL_TIMEOUT_SECS))
        );

        let _env = _env.set(CALL_TIMEOUT_ENV, "5");
        assert_eq!(call_timeout(), Some(std::time::Duration::from_secs(5)));

        let _env = _env.set(CALL_TIMEOUT_ENV, "0");
        assert_eq!(call_timeout(), None, "0 = 不限");

        let _env = _env.set(CALL_TIMEOUT_ENV, "不是数字");
        assert_eq!(
            call_timeout(),
            Some(std::time::Duration::from_secs(DEFAULT_CALL_TIMEOUT_SECS)),
            "解析不了就退回默认，不要变成不限"
        );
    }

    /// 放弃等待时要按规范通知服务器，否则它那边的活会一直挂着。
    #[test]
    fn cancelled_notification_shape() {
        let v = cancelled_notification(7, "client timeout");
        assert_eq!(v["method"], "notifications/cancelled");
        assert_eq!(v["params"]["requestId"], 7);
        assert_eq!(v["params"]["reason"], "client timeout");
        assert!(v.get("id").is_none(), "通知不带 id");
    }

    use super::*;

    #[test]
    fn discover_versions_and_ttl_and_listen_filter() {
        let discover = json!({
            "result": {
                "supportedVersions": ["2026-07-28", "2025-11-25"],
                "ttlMs": 300000,
                "cacheScope": "private",
                "capabilities": {
                    "tools": { "listChanged": true },
                    "prompts": { "listChanged": false },
                    "resources": { "listChanged": true }
                }
            }
        });
        assert_eq!(
            discover_versions(&discover),
            vec!["2026-07-28".to_string(), "2025-11-25".to_string()]
        );
        assert_eq!(
            result_ttl(&discover),
            Some(std::time::Duration::from_millis(300_000))
        );
        assert!(result_ttl(&json!({ "result": { "ttlMs": 0 } })).is_none());
        assert!(result_ttl(&json!({ "result": {} })).is_none());
        assert!(tools_list_changed(&discover));
        assert!(!prompts_list_changed(&discover));
        assert!(resources_list_changed(&discover));
        assert_eq!(
            listen_params(true, false, true),
            json!({
                "notifications": {
                    "toolsListChanged": true,
                    "resourcesListChanged": true
                }
            })
        );
    }

    #[test]
    fn pick_prefers_latest_spoken() {
        let supported = vec![
            "2024-11-05".into(),
            "2026-07-28".into(),
            "2025-11-25".into(),
        ];
        assert_eq!(pick_version(&supported), Some(PROTOCOL_LATEST));
    }

    #[test]
    fn pick_falls_back_to_legacy() {
        let supported = vec!["2025-11-25".into(), "2025-03-26".into()];
        assert_eq!(pick_version(&supported), Some(PROTOCOL_LEGACY));
    }

    #[test]
    fn encode_plain_ascii_name() {
        assert_eq!(encode_header_value("get_weather"), "get_weather");
    }

    #[test]
    fn encode_non_ascii_name() {
        assert!(encode_header_value("你好").starts_with("=?base64?"));
    }

    #[test]
    fn named_request_header_for_call_read_and_prompt() {
        assert_eq!(
            named_request_header("tools/call", &json!({ "name": "echo" })).as_deref(),
            Some("echo")
        );
        assert_eq!(
            named_request_header("resources/read", &json!({ "uri": "ui://sungods/app" }))
                .as_deref(),
            Some("ui://sungods/app")
        );
        assert_eq!(
            named_request_header("prompts/get", &json!({ "name": "intro" })).as_deref(),
            Some("intro")
        );
        assert!(named_request_header("tools/list", &json!({})).is_none());
        assert!(named_request_header("resources/read", &json!({ "uri": "" })).is_none());
        assert!(named_request_header("resources/read", &json!({ "name": "nope" })).is_none());
        let encoded = named_request_header("resources/read", &json!({ "uri": "你好" })).unwrap();
        assert!(encoded.starts_with("=?base64?"));
    }

    #[test]
    fn sse_picks_data_json() {
        let body = "event: message\ndata: {\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{}}\n\n";
        let vals = parse_sse_json_values(body);
        assert_eq!(vals.len(), 1);
        assert_eq!(vals[0]["id"], 1);
    }

    /// MCP Apps：新旧两种 `resourceUri` 写法都认，不是 `ui://` 的不认；
    /// `visibility` 没写 = 模型和界面都能用。
    #[test]
    fn tools_list_reads_mcp_apps_ui_meta() {
        let listed = json!({ "result": { "tools": [
            { "name": "draw", "_meta": { "ui": { "resourceUri": "ui://board/app.html" } } },
            { "name": "save", "_meta": { "ui": { "resourceUri": "ui://board/app.html", "visibility": ["app"] } } },
            { "name": "old", "_meta": { "ui/resourceUri": "ui://old/view" } },
            { "name": "web", "_meta": { "ui": { "resourceUri": "https://evil/x" } } },
            { "name": "plain" }
        ] } });
        let tools = tools_from_list("s", &listed);
        let uris: Vec<Option<&str>> = tools.iter().map(|t| t.ui.resource_uri.as_deref()).collect();
        assert_eq!(
            uris,
            [
                Some("ui://board/app.html"),
                Some("ui://board/app.html"),
                Some("ui://old/view"),
                None,
                None
            ]
        );
        assert!(tools[0].ui.model_visible() && tools[0].ui.app_visible());
        assert!(!tools[1].ui.model_visible() && tools[1].ui.app_visible());
        assert!(tools[4].ui.model_visible() && tools[4].ui.app_visible());
        assert_eq!(tools[1].public, "mcp_s__save");
    }

    #[test]
    fn client_capabilities_declare_mcp_apps() {
        let caps = client_capabilities();
        assert_eq!(
            caps["extensions"][UI_EXTENSION]["mimeTypes"],
            json!([UI_MIME])
        );
        assert_eq!(caps["extensions"][SKILLS_EXTENSION], json!({}));
        assert_eq!(request_meta(PROTOCOL_LATEST)[META_CLIENT_CAPS], caps);
    }

    #[test]
    fn server_profile_reads_instructions_resources_and_skills() {
        let discover = json!({
            "result": {
                "instructions": "  Read skill://sungods-mcp/SKILL.md first.  ",
                "capabilities": {
                    "resources": {},
                    "extensions": {
                        "io.modelcontextprotocol/skills": { "directoryRead": true }
                    }
                }
            }
        });
        let p = ServerProfile::from_handshake(&discover);
        assert_eq!(
            p.instructions.as_deref(),
            Some("Read skill://sungods-mcp/SKILL.md first.")
        );
        assert!(p.resources && p.skills && p.directory_read && p.saw_capabilities);

        let legacy = json!({
            "result": {
                "instructions": "legacy help",
                "capabilities": { "tools": { "listChanged": true } }
            }
        });
        let q = ServerProfile::from_handshake(&legacy);
        assert_eq!(q.instructions.as_deref(), Some("legacy help"));
        assert!(!q.resources && !q.skills && q.saw_capabilities);

        let mut merged = p.clone();
        merged.merge(q);
        assert_eq!(merged.instructions.as_deref(), Some("legacy help"));
        // Later handshake had capabilities but no resources/skills — replace flags.
        assert!(!merged.resources && !merged.skills);
    }

    #[test]
    fn with_cwd_merges_into_existing_meta() {
        let params = with_cwd(with_session(json!({ "name": "t" }), Some("s1")), Some("/p"));
        assert_eq!(params["_meta"][META_SESSION], "s1");
        assert_eq!(params["_meta"][META_CWD], "/p");
        assert!(with_cwd(json!({}), None).get("_meta").is_none());
    }

    #[test]
    fn format_joins_text_content() {
        let v = json!({
            "result": { "content": [
                {"type":"text","text":"a"},
                {"type":"text","text":"b"}
            ]}
        });
        assert_eq!(format_call_result(&v), "a\nb");
    }

    #[test]
    fn format_keeps_image_type() {
        let mut png = vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
        png.extend_from_slice(&[0, 0, 0, 13]);
        png.extend_from_slice(b"IHDR");
        png.extend_from_slice(&1u32.to_be_bytes());
        png.extend_from_slice(&1u32.to_be_bytes());
        png.extend_from_slice(&[8, 2, 0, 0, 0]);
        png.extend(std::iter::repeat_n(0u8, 40));
        let b64 = base64::engine::general_purpose::STANDARD.encode(&png);
        let v = json!({
            "result": { "content": [
                {"type":"text","text":"shot"},
                {"type":"image","mimeType":"image/png","data": b64}
            ]}
        });
        let (text, images) = format_call_result_parts(&v);
        assert!(text.contains("shot"), "{text}");
        assert_eq!(images.len(), 1);
        assert_eq!(images[0].mime, "image/png");
    }

    #[test]
    fn with_meta_keeps_session_meta() {
        let p = with_session(json!({"name": "browser_open"}), Some("0199-t"));
        let p = with_meta(p, PROTOCOL_LATEST);
        assert_eq!(p["_meta"][META_SESSION], "0199-t");
        assert_eq!(p["_meta"][META_PROTOCOL], PROTOCOL_LATEST);
        let untouched = with_session(json!({"name": "x"}), None);
        assert!(untouched.get("_meta").is_none());
    }

    #[test]
    fn is_error_reads_result_flag() {
        assert!(call_is_error(
            &json!({"result": {"content": [], "isError": true}})
        ));
        assert!(!call_is_error(&json!({"result": {"content": []}})));
    }

    #[test]
    fn with_meta_sets_latest() {
        let p = with_meta(json!({"name": "echo"}), PROTOCOL_LATEST);
        assert_eq!(p["_meta"][META_PROTOCOL], PROTOCOL_LATEST);
        assert_eq!(p["name"], "echo");
    }

    #[test]
    fn public_mcp_name_prefixes_server() {
        assert_eq!(public_tool_name("local", "echo"), "mcp_local__echo");
        assert_eq!(raw_tool_name("mcp_local__echo"), "echo");
        assert!(is_mcp_public_name("mcp_local__sungods_search"));
        assert!(!is_mcp_public_name("bash"));
        assert_eq!(
            split_mcp_public_name("mcp_sungods__search"),
            Some(("sungods", "search"))
        );
        assert_eq!(split_mcp_public_name("bash"), None);
    }

    #[test]
    fn promote_cua_path_under_dock_home() {
        let dir = tempfile::tempdir().unwrap();
        let _env = cordis_base::test_env::scoped().set("DOCK_HOME", dir.path());
        let shots = dir.path().join("browser").join("screenshots");
        std::fs::create_dir_all(&shots).unwrap();
        let png = vec![
            0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48,
            0x44, 0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x02, 0x00, 0x00,
            0x00, 0x90, 0x77, 0x53, 0xde, 0x00, 0x00, 0x00, 0x0c, 0x49, 0x44, 0x41, 0x54, 0x08,
            0xd7, 0x63, 0xf8, 0xff, 0xff, 0x3f, 0x00, 0x05, 0xfe, 0x02, 0xfe, 0xa7, 0x35, 0x81,
            0x84, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
        ];
        let shot = shots.join("ok.png");
        std::fs::write(&shot, &png).unwrap();
        let v = json!({
            "result": {
                "content": [{"type":"text","text":"ok"}],
                "structuredContent": {"screenshot_path": shot.to_string_lossy()}
            }
        });
        let (_text, images) = format_call_result_parts(&v);
        assert_eq!(images.len(), 1, "{images:?}");

        // Outside DOCK_HOME must be skipped even if the file exists.
        let outside = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(outside.path(), &png).unwrap();
        let v2 = json!({
            "result": {
                "content": [{"type":"text","text":"bad"}],
                "structuredContent": {"path": outside.path().to_string_lossy()}
            }
        });
        let (_text, images2) = format_call_result_parts(&v2);
        assert!(
            images2.is_empty(),
            "must not read outside DOCK_HOME: {images2:?}"
        );
    }

    #[test]
    fn structured_content_non_image_fields_append_to_text() {
        let v = json!({
            "result": {
                "content": [{"type":"text","text":"windows"}],
                "structuredContent": {
                    "windows": [
                        {"window_id": "0x1a2b", "title": "mousepad", "bounds": {"x":10,"y":20,"w":800,"h":600}}
                    ]
                }
            }
        });
        let (text, images) = format_call_result_parts(&v);
        assert!(images.is_empty(), "{images:?}");
        assert!(text.contains("windows"), "{text}");
        assert!(text.contains("window_id"), "{text}");
        assert!(text.contains("0x1a2b"), "{text}");
        assert!(text.contains("bounds"), "{text}");
    }

    #[test]
    fn structured_content_skips_png_base64_in_text() {
        let mut png = vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
        png.extend_from_slice(&[0, 0, 0, 13]);
        png.extend_from_slice(b"IHDR");
        png.extend_from_slice(&1u32.to_be_bytes());
        png.extend_from_slice(&1u32.to_be_bytes());
        png.extend_from_slice(&[8, 2, 0, 0, 0]);
        png.extend(std::iter::repeat_n(0u8, 40));
        let b64 = base64::engine::general_purpose::STANDARD.encode(&png);
        let v = json!({
            "result": {
                "content": [{"type":"text","text":"shot"}],
                "structuredContent": {
                    "png_base64": b64,
                    "window_id": "w1"
                }
            }
        });
        let (text, images) = format_call_result_parts(&v);
        assert_eq!(images.len(), 1, "{images:?}");
        assert!(text.contains("window_id"), "{text}");
        assert!(text.contains("w1"), "{text}");
        assert!(!text.contains("png_base64"), "{text}");
        assert!(
            !text.contains(&b64[..32.min(b64.len())]),
            "must not dump base64 into text: {text}"
        );
    }

    #[test]
    fn structured_content_text_truncates() {
        let big = "x".repeat(STRUCTURED_CONTENT_TEXT_MAX + 50);
        let v = json!({
            "result": {
                "content": [{"type":"text","text":"ok"}],
                "structuredContent": {"blob": big}
            }
        });
        let (text, _) = format_call_result_parts(&v);
        assert!(text.contains("…(truncated)"), "{text}");
        assert!(
            text.len() < STRUCTURED_CONTENT_TEXT_MAX + 80,
            "len={}",
            text.len()
        );
    }
}
