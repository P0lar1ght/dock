//! Streamable HTTP MCP client (rmcp `post_message` shape, reqwest 0.12).
//!
//! Prefer protocol `2026-07-28` (no session; `_meta`, `MCP-Protocol-Version`,
//! `Mcp-Method` / `Mcp-Name` on tools/call, resources/read, prompts/get).
//! Handshake probes `server/discover`, honours `ttlMs` on `tools/list`, and
//! opens `subscriptions/listen` when the server advertises `listChanged`.
//! On a 400 that is not a modern JSON-RPC error,
//! fall back to initialize-era `2025-11-25` with `Mcp-Session-Id`.
//! Standing GET SSE (legacy) + session 404 recover.
//!
//! POST SSE **不再**串行等 elicitation 完成。原来的「按序处理，elicitation 先
//! 完成再处理该流上的后续事件」在真实场景下是死锁源：`elicitation/create` 要等
//! 用户填完整张表单，这期间流的消费停摆，服务器发来的任何东西（包括本次
//! `tools/call` 的结果）都读不到，表单填得越久越像卡死。改成把服务器请求交给
//! 单独的任务处理、回复走 `HttpShared::reply_tx`。JSON-RPC 按 id 配对，顺序不是
//! 正确性的前提；服务器也不会在拿到 elicitation 答复前发依赖它的事件。

use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use futures_util::StreamExt;
use reqwest::header::{HeaderMap, HeaderName, HeaderValue, ACCEPT, AUTHORIZATION, USER_AGENT};
use serde_json::{json, Value};
use tokio::sync::{mpsc, oneshot, watch};

use crate::protocol::{
    self, client_capabilities, client_info, id_matches, named_request_header, pick_version,
    unsupported_versions, with_meta, Incoming, ServerProfile, PROTOCOL_LATEST, PROTOCOL_LEGACY,
};
use dock_base::config::{McpServer, McpTransport};

use super::elicitation::Elicitation;
use super::incoming::{self, LiveHooks};
use super::sse::{self, SseParser};
use super::tools_list;
use crate::call::{Connection, RelistFn, RpcFn};

const JSON_MIME: &str = "application/json";
const EVENT_STREAM_MIME: &str = "text/event-stream";
const HEADER_SESSION_ID: &str = "Mcp-Session-Id";
const HEADER_PROTOCOL: &str = "MCP-Protocol-Version";
const HEADER_METHOD: &str = "Mcp-Method";
const HEADER_NAME: &str = "Mcp-Name";

/// 空闲连接留多久、最多留几条。连着调工具不用每次重做 TCP + TLS 握手（实测国外服务器一次 1–2.7 秒）；
/// 留短一点：服务器自己也会关空闲连接，放得越久越容易正好撞上。
const IDLE_KEEP: Duration = Duration::from_secs(30);
const IDLE_MAX: usize = 4;

const RESERVED_HEADERS: &[&str] = &["accept", "mcp-session-id", "last-event-id"];

pub async fn connect(
    server: &McpServer,
    hooks: LiveHooks,
    stop: watch::Receiver<bool>,
) -> Result<Connection, String> {
    let McpTransport::Http { url, headers } = &server.transport else {
        return Err("not an HTTP MCP server".into());
    };
    let skip_oauth = has_authorization_header(headers);
    let client = build_client(&server.name, url, headers, IDLE_MAX)?;
    let fresh = build_client(&server.name, url, headers, 0)?;
    let (protocol_watch, proto_rx) = watch::channel(PROTOCOL_LATEST.to_string());
    let (session_watch, sid_rx) = watch::channel(None);
    let (reply_tx, mut reply_rx) = mpsc::unbounded_channel::<Value>();
    let shared = Arc::new(HttpShared {
        client,
        fresh: fresh.clone(),
        url: url.clone(),
        protocol_watch,
        session_watch,
        modern: AtomicBool::new(true),
        next_id: AtomicU64::new(1),
        server: server.clone(),
        skip_oauth,
        pending: Mutex::new(HashMap::new()),
        hooks,
        handshake: tokio::sync::Mutex::new(()),
        reply_tx,
        list_cache: Mutex::new(ListCache::new()),
        listen_tools: AtomicBool::new(false),
        listen_prompts: AtomicBool::new(false),
        listen_resources: AtomicBool::new(false),
        profile: Mutex::new(ServerProfile::default()),
    });
    // 回复写侧：所有 sender 随 Arc<HttpShared> 一起 drop 时自然收尾。
    let reply_shared = shared.clone();
    tokio::spawn(async move {
        while let Some(reply) = reply_rx.recv().await {
            let _ = post_raw(&reply_shared, &reply).await;
        }
    });
    let timeout = Duration::from_secs(server.startup_timeout_sec.max(1));
    let listed = tokio::time::timeout(timeout, handshake(&shared))
        .await
        .map_err(|_| "MCP HTTP handshake timeout".to_string())??;

    let (get_tx, mut get_rx) = tokio::sync::mpsc::unbounded_channel();
    tokio::spawn(sse::listen_get(
        fresh,
        url.clone(),
        proto_rx,
        sid_rx,
        skip_oauth,
        server.clone(),
        get_tx,
        stop.clone(),
    ));
    if shared.modern.load(Ordering::Relaxed) && wants_listen(&shared) {
        let listen_shared = shared.clone();
        let listen_stop = stop.clone();
        tokio::spawn(async move {
            listen_subscriptions(listen_shared, listen_stop).await;
        });
    }
    let get_shared = shared.clone();
    tokio::spawn(async move {
        while let Some(v) = get_rx.recv().await {
            ingest(&get_shared, v, None).await;
        }
    });

    let session_rpc = shared.clone();
    let call: RpcFn = std::sync::Arc::new(move |method: String, params: Value| {
        let session = session_rpc.clone();
        Box::pin(async move { rpc(&session, &method, params).await })
    });
    let session_list = shared.clone();
    let relist: RelistFn = std::sync::Arc::new(move || {
        let session = session_list.clone();
        Box::pin(async move { list_pages(&session).await })
    });
    let profile = shared.profile.lock().unwrap().clone();
    Ok(Connection {
        listed,
        rpc: call,
        relist,
        profile,
    })
}

struct HttpShared {
    /// 发消息用，连接留着复用。
    client: reqwest::Client,
    /// 每次都新建连接：长时间挂着的监听流，和断线后的重发（不能再从池里拿到另一条死连接）。
    fresh: reqwest::Client,
    url: String,
    protocol_watch: watch::Sender<String>,
    session_watch: watch::Sender<Option<String>>,
    modern: AtomicBool,
    next_id: AtomicU64,
    server: McpServer,
    skip_oauth: bool,
    pending: Mutex<HashMap<u64, oneshot::Sender<Value>>>,
    hooks: LiveHooks,
    handshake: tokio::sync::Mutex<()>,
    /// 服务器发来的请求（`elicitation/create`）的回复出口。
    ///
    /// 不能在 `ingest` 里直接 `post_raw` 回复：那会让读侧一直等到用户填完整张
    /// 表单。走通道还顺带打断了 `ingest → post_raw → post → ingest` 这个递归
    /// async 环 —— 有环的时候编译器推不出 `Send`，什么都 spawn 不出去。
    reply_tx: mpsc::UnboundedSender<Value>,
    list_cache: Mutex<ListCache>,
    listen_tools: AtomicBool,
    listen_prompts: AtomicBool,
    listen_resources: AtomicBool,
    profile: Mutex<ServerProfile>,
}

/// `ttlMs` 的上限：远端给多大都最多缓存这么久。
const MAX_LIST_TTL: Duration = Duration::from_secs(24 * 60 * 60);

/// `tools/list` 按 `ttlMs` 缓存。作废靠代数而不是一个 `stale` 标记：拉列表的途中
/// 又来一条 `tools/list_changed` 时，拉完不能把它清掉——不然下一次刷新会拿到
/// 这份已经过时的列表。
struct ListCache {
    tools: Vec<protocol::ListedTool>,
    until: Option<Instant>,
    /// 每来一条 `tools/list_changed` 加一。
    generation: u64,
    /// 缓存里这份列表是在哪一代**开始**拉的；和 `generation` 对不上就作废。
    fetched_at: Option<u64>,
}

impl ListCache {
    fn new() -> Self {
        Self {
            tools: Vec::new(),
            until: None,
            generation: 0,
            fetched_at: None,
        }
    }

    /// 空列表也是一份结果：第一页带了 `ttlMs`，就在有效期里照用，不每次重拉。
    fn hit(&self, now: Instant) -> Option<Vec<protocol::ListedTool>> {
        if self.fetched_at != Some(self.generation) {
            return None;
        }
        match self.until {
            Some(until) if now < until => Some(self.tools.clone()),
            _ => None,
        }
    }

    fn remember(&mut self, tools: &[protocol::ListedTool], ttl: Option<Duration>, began: u64) {
        self.tools = tools.to_vec();
        // 远端给的 `ttlMs` 不可信：离谱的大数加上去会溢出 panic（还握着锁）。封顶一天。
        self.until = ttl.and_then(|ttl| Instant::now().checked_add(ttl.min(MAX_LIST_TTL)));
        self.fetched_at = Some(began);
    }
}

impl HttpShared {
    fn protocol(&self) -> String {
        self.protocol_watch.borrow().clone()
    }

    // 用 `send_replace`，不用 `send`：`send` 在没有接收端时直接返回错误、**不更新值**。
    // 接收端只有后台的 GET 监听，服务器不给 GET 流（405 / 没 session 的 404）它就退出了，
    // 之后重新握手拿到的新 session id / 协议版本会被悄悄丢掉，一直带着作废的那个发请求。
    fn set_protocol(&self, p: String) {
        self.modern
            .store(protocol::is_modern(&p), Ordering::Relaxed);
        self.protocol_watch.send_replace(p);
    }

    fn session_id(&self) -> Option<String> {
        self.session_watch.borrow().clone()
    }

    fn set_session_id(&self, id: Option<String>) {
        self.session_watch.send_replace(id);
    }
}

async fn handshake(s: &HttpShared) -> Result<Vec<protocol::ListedTool>, String> {
    match rpc(s, protocol::METHOD_DISCOVER, json!({})).await {
        Ok(v) if v.get("error").is_none() => {
            apply_discover(s, &v);
            if !s.modern.load(Ordering::Relaxed) {
                initialize_legacy(s).await?;
            }
            list_pages(s).await
        }
        Ok(v) => {
            if let Some(supported) = unsupported_versions(&v) {
                return negotiate(s, &supported).await;
            }
            // 不认 `server/discover` 的服务器回什么错都有：`-32601`、session 类的
            // `-32602`，还有 Python SDK 那种把不认识的方法当成 `-32602 Invalid
            // request parameters` 的。一律退回加 discover 之前的老路径（同 stdio），
            // 别让探测这一步把以前连得上的服务器挡在门外。
            handshake_without_discover(s).await
        }
        // 要登录的照原样交回去（OAuth 流程认这个错）。别的传输层失败——超时、5xx、
        // 对不认识的方法直接断开——也退回老路径（同 stdio：discover 失败或超时就走
        // initialize）：以前直接 `tools/list` 连得上的老服务器，不能被探测这一步挡在门外。
        // 服务器真连不上时，老路径会再报一次真正的错。
        Err(e) if looks_unauthorized(&e) => Err(e),
        Err(_) => handshake_without_discover(s).await,
    }
}

fn looks_unauthorized(err: &str) -> bool {
    err.contains("HTTP 401") || err.starts_with("HTTP 403")
}

async fn handshake_without_discover(s: &HttpShared) -> Result<Vec<protocol::ListedTool>, String> {
    let began = list_generation(s);
    match rpc(s, "tools/list", json!({})).await {
        Ok(v) if v.get("error").is_none() => list_from_first(s, v, began).await,
        Ok(v) => {
            if let Some(supported) = unsupported_versions(&v) {
                return negotiate(s, &supported).await;
            }
            if looks_legacy_error(&v) || demands_session(&v) {
                initialize_legacy(s).await?;
                return list_pages(s).await;
            }
            Err(v["error"].to_string())
        }
        Err(e) if looks_legacy_http(&e) => {
            initialize_legacy(s).await?;
            list_pages(s).await
        }
        Err(e) => Err(e),
    }
}

fn apply_discover(s: &HttpShared, v: &Value) {
    s.profile
        .lock()
        .unwrap()
        .merge(ServerProfile::from_handshake(v));
    let versions = protocol::discover_versions(v);
    if let Some(picked) = pick_version(&versions) {
        s.set_protocol(picked.to_string());
    }
    s.listen_tools
        .store(protocol::tools_list_changed(v), Ordering::Relaxed);
    s.listen_prompts
        .store(protocol::prompts_list_changed(v), Ordering::Relaxed);
    s.listen_resources
        .store(protocol::resources_list_changed(v), Ordering::Relaxed);
}

fn wants_listen(s: &HttpShared) -> bool {
    s.listen_tools.load(Ordering::Relaxed)
        || s.listen_prompts.load(Ordering::Relaxed)
        || s.listen_resources.load(Ordering::Relaxed)
}

fn list_generation(s: &HttpShared) -> u64 {
    s.list_cache.lock().unwrap().generation
}

fn mark_list_stale(s: &HttpShared) {
    s.list_cache.lock().unwrap().generation += 1;
}

async fn negotiate(
    s: &HttpShared,
    supported: &[String],
) -> Result<Vec<protocol::ListedTool>, String> {
    let picked = pick_version(supported)
        .ok_or_else(|| format!("server does not speak a protocol Dock supports: {supported:?}"))?;
    s.set_protocol(picked.to_string());
    if !s.modern.load(Ordering::Relaxed) {
        initialize_legacy(s).await?;
    }
    list_pages(s).await
}

/// 第一页已经拿到了，接着翻完，按第一页的 `ttlMs` 记进缓存。`began` 是发第一页
/// 请求**之前**的代数（见 [`ListCache`]）。
async fn list_from_first(
    s: &HttpShared,
    first: Value,
    began: u64,
) -> Result<Vec<protocol::ListedTool>, String> {
    let ttl = protocol::result_ttl(&first);
    let listed = tools_list::list_all_from_first(&s.server.name, first, |params| {
        rpc(s, "tools/list", params)
    })
    .await?;
    s.list_cache.lock().unwrap().remember(&listed, ttl, began);
    Ok(listed)
}

/// 全部工具：缓存还在 `ttlMs` 里、其间也没来过 `tools/list_changed` 就直接用。
async fn list_pages(s: &HttpShared) -> Result<Vec<protocol::ListedTool>, String> {
    if let Some(hit) = s.list_cache.lock().unwrap().hit(Instant::now()) {
        return Ok(hit);
    }
    let began = list_generation(s);
    let first = rpc(s, "tools/list", json!({})).await?;
    if first.get("error").is_some() {
        return Err(first["error"].to_string());
    }
    list_from_first(s, first, began).await
}

async fn initialize_legacy(s: &HttpShared) -> Result<(), String> {
    s.modern.store(false, Ordering::Relaxed);
    s.set_session_id(None);
    if protocol::is_modern(&s.protocol()) {
        s.set_protocol(PROTOCOL_LEGACY.to_string());
    }
    let init = rpc_inner(
        s,
        "initialize",
        json!({
            "protocolVersion": s.protocol(),
            "capabilities": client_capabilities(),
            "clientInfo": client_info(),
        }),
        true,
    )
    .await
    .map_err(|e| format!("initialize: {e}"))?;
    if init.get("error").is_some() {
        return Err(init["error"].to_string());
    }
    if let Some(pv) = init
        .pointer("/result/protocolVersion")
        .and_then(|v| v.as_str())
    {
        s.set_protocol(pv.to_string());
    }
    s.profile
        .lock()
        .unwrap()
        .merge(ServerProfile::from_handshake(&init));
    notify(s, "notifications/initialized", json!({})).await.ok();
    Ok(())
}

async fn recover_session(s: &HttpShared) -> Result<(), String> {
    let _g = s.handshake.lock().await;
    initialize_legacy(s).await
}

fn looks_legacy_http(err: &str) -> bool {
    err.starts_with("HTTP 400") || err.starts_with("HTTP 404") || err.starts_with("HTTP 405")
}

fn looks_legacy_error(v: &Value) -> bool {
    protocol::jsonrpc_error_code(v) == Some(protocol::ERR_METHOD_NOT_FOUND)
}

/// 有些 MCP 服务器只认 session：没带 `Mcp-Session-Id` 的请求直接回
/// `-32602 Missing session ID`（Yaklang/Yakit 的 MCP 就是这样）。它不是
/// `-32601`，`looks_legacy_error` 认不出来，握手就会把这个错误原样甩给用户。
/// 认出来就退回 initialize 那一套，把 session id 换上。
///
/// session 过期时这类服务器也不回 404（规范的过期信号），而是 HTTP 400 +
/// `-32602 Invalid session ID`（Yakit 重启后就是这样）：`post` 对带着 session
/// 的请求同样认它，重新 initialize 一次再发。只重来一次——工具自己的参数里有
/// session 字样时，第二次照样错，原样交回那个错误，不改写成「session 过期」。
fn demands_session(v: &Value) -> bool {
    if protocol::jsonrpc_error_code(v) != Some(protocol::ERR_INVALID_PARAMS) {
        return false;
    }
    v.pointer("/error/message")
        .and_then(|m| m.as_str())
        .map(|m| m.to_ascii_lowercase().contains("session"))
        .unwrap_or(false)
}

fn build_client(
    server_name: &str,
    url: &str,
    pairs: &BTreeMap<String, String>,
    idle_max: usize,
) -> Result<reqwest::Client, String> {
    let mut headers = parse_config_headers(server_name, pairs);
    if !headers.contains_key(USER_AGENT) {
        let ua = format!("dock/{}", env!("CARGO_PKG_VERSION"));
        if let Ok(val) = HeaderValue::from_str(&ua) {
            headers.insert(USER_AGENT, val);
        }
    }
    let _ = url;
    crate::client_builder()
        .pool_max_idle_per_host(idle_max)
        .pool_idle_timeout(IDLE_KEEP)
        .redirect(reqwest::redirect::Policy::none())
        .no_proxy()
        .default_headers(headers)
        .build()
        .map_err(|e| format!("HTTP client: {e}"))
}

/// 请求可能已经送到、但没等到回答连接就断了。连都没连上的不算（那样服务器一定没收到）。
fn cut_off(e: &reqwest::Error) -> bool {
    e.is_request() && !e.is_connect() && !e.is_timeout()
}

fn has_authorization_header(pairs: &BTreeMap<String, String>) -> bool {
    pairs
        .keys()
        .any(|k| k.eq_ignore_ascii_case("authorization"))
}

fn parse_config_headers(server_name: &str, pairs: &BTreeMap<String, String>) -> HeaderMap {
    let mut headers = HeaderMap::new();
    for (key, value) in pairs {
        if RESERVED_HEADERS.iter().any(|r| key.eq_ignore_ascii_case(r)) {
            continue;
        }
        match (
            HeaderName::from_bytes(key.as_bytes()),
            HeaderValue::from_str(value),
        ) {
            (Ok(name), Ok(val)) => {
                headers.insert(name, val);
            }
            _ => {
                tracing::warn!(
                    server = server_name,
                    "Skipping invalid MCP HTTP header: {key}"
                );
            }
        }
    }
    headers
}

async fn rpc(s: &HttpShared, method: &str, params: Value) -> Result<Value, String> {
    rpc_inner(s, method, params, false).await
}

async fn rpc_inner(
    s: &HttpShared,
    method: &str,
    params: Value,
    recovered: bool,
) -> Result<Value, String> {
    let id = s.next_id.fetch_add(1, Ordering::Relaxed);
    // 提问若出现在这次 POST 的响应里，按这个 id 找回发出调用的那一页。
    // 守卫要活过整次等待，不能在用户填表之前丢掉。
    let _owner = (method == "tools/call").then(|| {
        let page = s.hooks.elicit.current_page();
        s.hooks.elicit.track_request(id, page)
    });
    let params = if s.modern.load(Ordering::Relaxed) && method != "initialize" {
        with_meta(params, &s.protocol())
    } else {
        params
    };
    let msg = json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params });
    let (tx, rx) = oneshot::channel();
    s.pending.lock().unwrap().insert(id, tx);
    match post(s, Some(method), &params, &msg, Some(id), recovered).await {
        Ok(Some(v)) => {
            s.pending.lock().unwrap().remove(&id);
            Ok(v)
        }
        // 结果走 SSE 回来：和 stdio 一样要有兜底 deadline，否则服务器不回就是
        // 永久挂起，无人值守时没有任何恢复手段。
        Ok(None) => {
            let Some(budget) = protocol::call_timeout() else {
                return rx.await.map_err(|_| "MCP HTTP closed".into());
            };
            match tokio::time::timeout(budget, rx).await {
                Ok(Ok(v)) => Ok(v),
                Ok(Err(_)) => Err("MCP HTTP closed".into()),
                Err(_) => {
                    s.pending.lock().unwrap().remove(&id);
                    let _ = Box::pin(post_raw(
                        s,
                        &protocol::cancelled_notification(id, "client timeout"),
                    ))
                    .await;
                    Err(format!(
                        "MCP {method} 超时（{}s 未响应）。调长或取消上限：{}=<秒数>（0 = 不限）",
                        budget.as_secs(),
                        protocol::CALL_TIMEOUT_ENV
                    ))
                }
            }
        }
        Err(e) => {
            s.pending.lock().unwrap().remove(&id);
            Err(e)
        }
    }
}

async fn notify(s: &HttpShared, method: &str, params: Value) -> Result<(), String> {
    let msg = json!({ "jsonrpc": "2.0", "method": method, "params": params });
    post(s, Some(method), &params, &msg, None, false)
        .await
        .map(|_| ())
}

async fn post_raw(s: &HttpShared, message: &Value) -> Result<(), String> {
    post(s, None, &json!({}), message, None, false)
        .await
        .map(|_| ())
}

fn complete_pending(s: &HttpShared, v: Value) {
    if let Some(id) = incoming::pending_id(&v) {
        if let Some(tx) = s.pending.lock().unwrap().remove(&id) {
            let _ = tx.send(v);
        }
    }
}

async fn ingest(s: &HttpShared, v: Value, want_id: Option<u64>) -> Option<Value> {
    match protocol::classify(v) {
        Incoming::Response(v) => {
            if want_id.is_some_and(|id| id_matches(&v, id)) {
                return Some(v);
            }
            complete_pending(s, v);
            None
        }
        Incoming::Notification { method, params } => {
            if tools_list::is_changed(&method) {
                mark_list_stale(s);
            }
            incoming::note(&s.hooks, &method, &params);
            None
        }
        Incoming::Request { id, method, params } => {
            // 同 stdio：`elicitation/create` 会一直等到用户填完整张表，在这里
            // await 会把 SSE 的消费停摆，服务器发来的任何东西（包括这次
            // tools/call 的结果）都读不到。JSON-RPC 按 id 配对，回复不需要保序。
            let hooks = s.hooks.clone();
            let tx = s.reply_tx.clone();
            // 这条 POST 正在等 `want_id`。流上的提问属于这次调用，不看「最后 push 的页」。
            let related = Elicitation::is_create(&method).then_some(want_id).flatten();
            tokio::spawn(async move {
                let reply = incoming::request(&hooks, id, method, params, related).await;
                let _ = tx.send(reply);
            });
            None
        }
    }
}

/// `Ok(Some(v))` = JSON-RPC response on this POST. `Ok(None)` = 202, wait GET.
async fn post(
    s: &HttpShared,
    method: Option<&str>,
    params: &Value,
    message: &Value,
    want_id: Option<u64>,
    mut recovered: bool,
) -> Result<Option<Value>, String> {
    let mut retried_auth = false;
    let mut client = &s.client;
    let mut resent = false;
    loop {
        let mut req = client
            .post(&s.url)
            .header(ACCEPT, format!("{EVENT_STREAM_MIME}, {JSON_MIME}"))
            .header(HEADER_PROTOCOL, s.protocol());
        if s.modern.load(Ordering::Relaxed) {
            if let Some(method) = method {
                req = req.header(HEADER_METHOD, method);
                // tools/call、prompts/get 用 params.name；resources/read 用 params.uri。
                // 只给 tools/call 带头的话，MCP App 的 resources/read 会被 MODERN 服务器 400。
                if let Some(name) = named_request_header(method, params) {
                    req = req.header(HEADER_NAME, name);
                }
            }
        }
        if let Some(sid) = s.session_id() {
            req = req.header(HEADER_SESSION_ID, sid.as_str());
        }
        if !s.skip_oauth {
            if let Some(token) = super::credentials::access_token(&s.server.name, &s.url) {
                if let Ok(val) = HeaderValue::from_str(&format!("Bearer {token}")) {
                    req = req.header(AUTHORIZATION, val);
                }
            }
        }
        let had_session = s.session_id().is_some();
        let response = match req.json(message).send().await {
            Ok(response) => response,
            // 工具可能有副作用，重发会执行两次：把「不确定」原样告诉模型，由它去查。
            Err(e) if cut_off(&e) && method == Some("tools/call") => {
                return Err(format!(
                    "MCP 连接在等结果时断了，不确定这次调用有没有执行：先查实际结果，别直接重试（{e}）"
                ));
            }
            // 其余的（列表、读资源、通知、对提问的回复）多收一次没有副作用，换一条新连接再发一次。
            Err(e) if cut_off(&e) && !resent => {
                tracing::debug!(server = %s.server.name, ?method, %e, "MCP 连接断了，换新连接重发");
                resent = true;
                client = &s.fresh;
                continue;
            }
            Err(e) => return Err(format!("MCP HTTP {e}")),
        };
        let status = response.status();
        if status.as_u16() == 401 && !s.skip_oauth && !retried_auth {
            retried_auth = true;
            drop(response);
            if super::oauth::refresh_stored(&s.server).await.is_ok() {
                continue;
            }
            return Err("MCP HTTP 401 unauthorized".into());
        }
        if let Some(sid) = response
            .headers()
            .get(HEADER_SESSION_ID)
            .and_then(|v| v.to_str().ok())
        {
            s.set_session_id(Some(sid.to_string()));
        }
        let content_type = response
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_string();
        let content_length = response.content_length();

        if status.as_u16() == 401 {
            return Err("MCP HTTP 401 unauthorized".into());
        }
        if sse::is_session_expired(status.as_u16(), had_session) {
            drop(response);
            if recovered {
                return Err("MCP HTTP session expired".into());
            }
            recovered = true;
            Box::pin(recover_session(s)).await?;
            continue;
        }
        if matches!(status.as_u16(), 202 | 204) {
            return Ok(None);
        }

        if status.is_success() && content_length == Some(0) {
            return Ok(None);
        }

        if !status.is_success() {
            let body = response
                .text()
                .await
                .unwrap_or_else(|_| "<failed to read body>".into());
            if let Ok(v) = serde_json::from_str::<Value>(&body) {
                if had_session && !recovered && demands_session(&v) {
                    recovered = true;
                    Box::pin(recover_session(s)).await?;
                    continue;
                }
                if v.get("error").is_some() || v.get("result").is_some() {
                    if let Some(hit) = ingest(s, v.clone(), want_id).await {
                        return Ok(Some(hit));
                    }
                    return Ok(Some(v));
                }
            }
            return Err(format!("HTTP {status}: {body}"));
        }

        if content_type
            .as_bytes()
            .starts_with(EVENT_STREAM_MIME.as_bytes())
        {
            let mut stream = response.bytes_stream();
            let mut parser = SseParser::default();
            let mut carry = String::new();
            let mut found = None;
            while let Some(chunk) = stream.next().await {
                let Ok(bytes) = chunk else {
                    break;
                };
                let text = String::from_utf8_lossy(&bytes);
                for v in parser.push_chunk(&text, &mut carry) {
                    if let Some(hit) = ingest(s, v, want_id).await {
                        found = Some(hit);
                    }
                }
            }
            return Ok(found);
        }
        if content_type.as_bytes().starts_with(JSON_MIME.as_bytes()) {
            match response.json::<Value>().await {
                Ok(v) => {
                    if had_session && !recovered && demands_session(&v) {
                        recovered = true;
                        Box::pin(recover_session(s)).await?;
                        continue;
                    }
                    if let Some(hit) = ingest(s, v.clone(), want_id).await {
                        return Ok(Some(hit));
                    }
                    if want_id.is_some_and(|id| id_matches(&v, id))
                        || v.get("error").is_some()
                        || v.get("result").is_some()
                    {
                        return Ok(Some(v));
                    }
                    return Ok(None);
                }
                Err(e) => {
                    tracing::warn!("MCP HTTP JSON parse failed, treating as accepted: {e}");
                    return Ok(None);
                }
            }
        } else {
            return Err(format!(
                "MCP HTTP unexpected content type: {content_type:?}"
            ));
        }
    }
}

const LISTEN_STABLE: Duration = Duration::from_secs(2);

enum ListenEnd {
    Stop,
    Unsupported,
    Ok,
    Retry,
}

async fn listen_subscriptions(s: Arc<HttpShared>, mut stop: watch::Receiver<bool>) {
    let mut consecutive_rapid = 0u32;
    loop {
        if *stop.borrow() {
            return;
        }
        let delay = sse::reconnect_delay(consecutive_rapid);
        if !delay.is_zero() {
            tokio::select! {
                _ = tokio::time::sleep(delay) => {}
                _ = stop.changed() => return,
            }
            if *stop.borrow() {
                return;
            }
        }
        let started = Instant::now();
        match listen_once(&s, &mut stop).await {
            ListenEnd::Stop => return,
            ListenEnd::Unsupported => return,
            ListenEnd::Ok | ListenEnd::Retry => {
                if started.elapsed() < LISTEN_STABLE {
                    consecutive_rapid = consecutive_rapid.saturating_add(1);
                } else {
                    consecutive_rapid = 0;
                }
            }
        }
        tokio::select! {
            _ = stop.changed() => return,
            _ = tokio::time::sleep(Duration::from_millis(10)) => {}
        }
    }
}

async fn listen_once(s: &HttpShared, stop: &mut watch::Receiver<bool>) -> ListenEnd {
    if *stop.borrow() {
        return ListenEnd::Stop;
    }
    let params = protocol::listen_params(
        s.listen_tools.load(Ordering::Relaxed),
        s.listen_prompts.load(Ordering::Relaxed),
        s.listen_resources.load(Ordering::Relaxed),
    );
    let id = s.next_id.fetch_add(1, Ordering::Relaxed);
    let params = with_meta(params, &s.protocol());
    let msg = json!({
        "jsonrpc": "2.0",
        "id": id,
        "method": protocol::METHOD_LISTEN,
        "params": params
    });
    let mut retried_auth = false;
    loop {
        let mut req = s
            .fresh
            .post(&s.url)
            .header(ACCEPT, format!("{EVENT_STREAM_MIME}, {JSON_MIME}"))
            .header(HEADER_PROTOCOL, s.protocol())
            .header(HEADER_METHOD, protocol::METHOD_LISTEN);
        if let Some(sid) = s.session_id() {
            req = req.header(HEADER_SESSION_ID, sid.as_str());
        }
        if !s.skip_oauth {
            if let Some(token) = super::credentials::access_token(&s.server.name, &s.url) {
                if let Ok(val) = HeaderValue::from_str(&format!("Bearer {token}")) {
                    req = req.header(AUTHORIZATION, val);
                }
            }
        }
        let response = match req.json(&msg).send().await {
            Ok(r) => r,
            Err(_) => return ListenEnd::Retry,
        };
        let status = response.status();
        if status.as_u16() == 401 && !s.skip_oauth && !retried_auth {
            retried_auth = true;
            drop(response);
            if super::oauth::refresh_stored(&s.server).await.is_ok() {
                continue;
            }
            return ListenEnd::Retry;
        }
        if *stop.borrow() {
            return ListenEnd::Stop;
        }
        if matches!(status.as_u16(), 404 | 405) {
            return ListenEnd::Unsupported;
        }
        let content_type = response
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_string();
        if !status.is_success() {
            let body = response.text().await.unwrap_or_default();
            if listen_unsupported_body(&body) {
                return ListenEnd::Unsupported;
            }
            return ListenEnd::Retry;
        }
        if content_type
            .as_bytes()
            .starts_with(EVENT_STREAM_MIME.as_bytes())
        {
            let mut stream = response.bytes_stream();
            let mut parser = SseParser::default();
            let mut carry = String::new();
            loop {
                tokio::select! {
                    _ = stop.changed() => return ListenEnd::Stop,
                    chunk = stream.next() => {
                        let Some(chunk) = chunk else {
                            return ListenEnd::Ok;
                        };
                        let Ok(bytes) = chunk else {
                            return ListenEnd::Retry;
                        };
                        let text = String::from_utf8_lossy(&bytes);
                        for v in parser.push_chunk(&text, &mut carry) {
                            // 不少服务器用 200 + SSE 回 JSON-RPC 错误：这次 listen 的回包是
                            // `-32601` 就不再开（同 JSON 回包），不当成断开去退避重连。
                            if v.get("id").and_then(Value::as_u64) == Some(id)
                                && listen_unsupported_rpc(&v)
                            {
                                return ListenEnd::Unsupported;
                            }
                            ingest(s, v, None).await;
                        }
                    }
                }
            }
        }
        if content_type.as_bytes().starts_with(JSON_MIME.as_bytes()) {
            match response.json::<Value>().await {
                Ok(v) => {
                    if listen_unsupported_rpc(&v) {
                        return ListenEnd::Unsupported;
                    }
                    ingest(s, v, None).await;
                    return ListenEnd::Ok;
                }
                Err(_) => return ListenEnd::Retry,
            }
        }
        return ListenEnd::Retry;
    }
}

fn listen_unsupported_body(body: &str) -> bool {
    serde_json::from_str::<Value>(body)
        .ok()
        .is_some_and(|v| listen_unsupported_rpc(&v))
}

fn listen_unsupported_rpc(v: &Value) -> bool {
    matches!(
        protocol::jsonrpc_error_code(v),
        Some(protocol::ERR_METHOD_NOT_FOUND)
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use dock_base::config::{McpOAuthConfig, McpServer};
    use dock_base::types::ToolCall;
    use serde_json::json;
    use std::io;
    use std::sync::atomic::AtomicU32;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    #[derive(Clone, Copy, PartialEq)]
    enum Mode {
        Modern,
        Legacy,
        UnsupportedThenLegacy,
        Unauthorized,
        Paged,
        SessionDrop,
        /// 只认 session 的服务器：没带 `Mcp-Session-Id` 的请求回 HTTP 400 +
        /// `-32602 Missing session ID`，带了过期的回 `-32602 Invalid session ID`
        /// （Yaklang/Yakit 的 MCP 就是这样，2026-11-18 对本机 Yakit 实测）。
        SessionRequired,
        /// 同上，但第一次 `tools/call` 时服务器「重启」了：握手拿到的
        /// `sess-1` 作废，回 `-32602 Invalid session ID`，不回 404。
        SessionRestart,
        /// 同 `SessionRequired`，但 `tools/call` 总回工具自己的参数错误，里面带着
        /// session 字样：重来一次之后要原样交回这个错误。
        SessionParamError,
        /// `tools/call` 的回复是一条 SSE 流，里面先是一个**没人会回答**的
        /// `elicitation/create`，然后才是调用结果。用来钉住「读侧不被
        /// elicitation 挡住」。
        ElicitThenResult,
        /// `server/discover` 声明 `listChanged`，`subscriptions/listen` 推一条
        /// `tools/list_changed`，第二次 `tools/list` 换一套工具。
        ModernListen,
        /// 不认 `server/discover` 的老服务器，回的是 `-32602 Invalid request
        /// parameters`（Python MCP SDK 对不认识的方法就这么回），其余同 `Legacy`。
        DiscoverInvalidParams,
        /// `server/discover` 回 HTTP 500（对不认识的方法直接报服务器错的老服务器），其余同 `Legacy`。
        DiscoverServerError,
        /// 同 `ModernListen`，但 `subscriptions/listen` 用 200 + SSE 回 `-32601`。
        ListenSseUnsupported,
    }

    async fn connect_with(
        server: &McpServer,
        hooks: LiveHooks,
    ) -> Result<(Vec<protocol::ListedTool>, crate::call::CallFn), String> {
        let (stop_tx, stop_rx) = watch::channel(false);
        let conn = connect(server, hooks.clone(), stop_rx).await?;
        std::mem::forget(stop_tx);
        Ok((
            conn.listed,
            crate::call::call_via(
                conn.rpc,
                hooks.elicit.clone(),
                server.name.clone(),
                std::sync::Arc::new(crate::call::plain_params),
            ),
        ))
    }

    async fn connect_test(
        server: &McpServer,
    ) -> Result<(Vec<protocol::ListedTool>, crate::call::CallFn), String> {
        connect_with(server, incoming::dummy_hooks(&server.name)).await
    }

    async fn spawn_server(mode: Mode) -> (String, tokio::task::JoinHandle<()>) {
        let (url, handle, _) = spawn_counted(mode).await;
        (url, handle)
    }

    async fn spawn_counted(mode: Mode) -> (String, tokio::task::JoinHandle<()>, Arc<AtomicU32>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let calls = Arc::new(AtomicU32::new(0));
        let returned = calls.clone();
        let handle = tokio::spawn(async move {
            loop {
                let Ok((mut stream, _)) = listener.accept().await else {
                    break;
                };
                let calls = calls.clone();
                tokio::spawn(async move {
                    while let Ok((headers, body)) = read_http(&mut stream).await {
                        let resp = handle_req(mode, &headers, &body, &calls);
                        if stream.write_all(&resp).await.is_err() {
                            break;
                        }
                    }
                });
            }
        });
        (format!("http://{addr}/mcp"), handle, returned)
    }

    async fn read_http(stream: &mut tokio::net::TcpStream) -> io::Result<(String, Vec<u8>)> {
        let mut buf = Vec::new();
        loop {
            let mut tmp = [0u8; 2048];
            let n = stream.read(&mut tmp).await?;
            if n == 0 {
                return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "eof"));
            }
            buf.extend_from_slice(&tmp[..n]);
            if let Some(pos) = find_header_end(&buf) {
                let header = String::from_utf8_lossy(&buf[..pos]).into_owned();
                let mut content_length = 0usize;
                for line in header.lines().skip(1) {
                    if let Some((k, v)) = line.split_once(':') {
                        if k.eq_ignore_ascii_case("content-length") {
                            content_length = v.trim().parse().unwrap_or(0);
                        }
                    }
                }
                let mut body = buf[pos + 4..].to_vec();
                while body.len() < content_length {
                    let mut tmp = [0u8; 2048];
                    let n = stream.read(&mut tmp).await?;
                    if n == 0 {
                        break;
                    }
                    body.extend_from_slice(&tmp[..n]);
                }
                body.truncate(content_length);
                return Ok((header, body));
            }
        }
    }

    /// 起一个会断线的服务器：`tools/call` 和 `resources/read` 各自第 `cut` 次（从 1 数）收下请求后
    /// 不回话直接断开，0 = 从不。返回地址和收到的（第几条连接，方法）。
    async fn spawn_flaky(
        cut_call: usize,
        cut_read: usize,
    ) -> (String, Arc<Mutex<Vec<(usize, String)>>>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/mcp", listener.local_addr().unwrap());
        let seen: Arc<Mutex<Vec<(usize, String)>>> = Arc::default();
        let log = seen.clone();
        tokio::spawn(async move {
            let mut conn = 0;
            while let Ok((mut stream, _)) = listener.accept().await {
                conn += 1;
                let log = log.clone();
                tokio::spawn(async move {
                    while let Ok((headers, body)) = read_http(&mut stream).await {
                        let v: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
                        let method = v["method"].as_str().unwrap_or("").to_string();
                        let nth = {
                            let mut log = log.lock().unwrap();
                            log.push((conn, method.clone()));
                            log.iter().filter(|(_, m)| *m == method).count()
                        };
                        if (method == "tools/call" && nth == cut_call)
                            || (method == "resources/read" && nth == cut_read)
                        {
                            return;
                        }
                        let resp = if method == "resources/read" {
                            let result = json!({ "contents": [] });
                            let id = v["id"].clone();
                            let body = json!({ "jsonrpc": "2.0", "id": id, "result": result });
                            json_response(200, "", &body.to_string())
                        } else {
                            handle_req(Mode::Modern, &headers, &body, &AtomicU32::new(0))
                        };
                        if stream.write_all(&resp).await.is_err() {
                            return;
                        }
                    }
                });
            }
        });
        (url, seen)
    }

    /// 连上 `url`，返回直接发 RPC 的口子。
    async fn rpc_to(url: &str) -> RpcFn {
        let (stop_tx, stop_rx) = watch::channel(false);
        std::mem::forget(stop_tx);
        let server = http_server(url.to_string());
        connect(&server, incoming::dummy_hooks(&server.name), stop_rx)
            .await
            .unwrap()
            .rpc
    }

    fn conns_of(seen: &Mutex<Vec<(usize, String)>>, method: &str) -> Vec<usize> {
        let seen = seen.lock().unwrap();
        let hits = seen.iter().filter(|(_, m)| m == method);
        hits.map(|(conn, _)| *conn).collect()
    }

    /// 回归：以前每次调用都重新建连接，对国外服务器一次多等 1–2 秒。
    #[tokio::test]
    async fn consecutive_calls_share_one_connection() {
        let (url, seen) = spawn_flaky(0, 0).await;
        let rpc = rpc_to(&url).await;
        for _ in 0..3 {
            let params = json!({ "name": "echo", "arguments": { "text": "hi" } });
            rpc("tools/call".into(), params).await.unwrap();
        }
        let conns = conns_of(&seen, "tools/call");
        assert_eq!(conns.len(), 3);
        assert!(conns.iter().all(|c| *c == conns[0]), "{conns:?}");
    }

    /// 工具调用发出去之后断线：不能重发（工具可能已经执行过），要说清楚不确定；之后的调用照常。
    #[tokio::test]
    async fn a_tool_call_cut_off_midway_is_never_sent_twice() {
        let (url, seen) = spawn_flaky(2, 0).await;
        let rpc = rpc_to(&url).await;
        let params = json!({ "name": "echo", "arguments": { "text": "hi" } });
        rpc("tools/call".into(), params.clone()).await.unwrap();
        let err = rpc("tools/call".into(), params.clone()).await.unwrap_err();
        assert!(err.contains("不确定"), "{err}");
        assert_eq!(conns_of(&seen, "tools/call").len(), 2, "断了的那次只发一遍");
        rpc("tools/call".into(), params).await.unwrap();
    }

    /// 只读请求断线：换一条新连接重发一次，用的人感觉不到。
    #[tokio::test]
    async fn a_read_cut_off_midway_is_resent_on_a_new_connection() {
        let (url, seen) = spawn_flaky(0, 1).await;
        let rpc = rpc_to(&url).await;
        let params = json!({ "uri": "file:///a" });
        rpc("resources/read".into(), params).await.unwrap();
        let conns = conns_of(&seen, "resources/read");
        assert_eq!(conns.len(), 2);
        assert_ne!(conns[0], conns[1]);
    }

    fn find_header_end(buf: &[u8]) -> Option<usize> {
        buf.windows(4).position(|w| w == b"\r\n\r\n")
    }

    /// 一条 SSE 响应，按顺序携带若干 JSON-RPC 消息。
    fn sse_response(events: &[Value]) -> Vec<u8> {
        let body: String = events.iter().map(|e| format!("data: {e}\n\n")).collect();
        format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        )
        .into_bytes()
    }

    fn json_response(status: u16, extra_headers: &str, body: &str) -> Vec<u8> {
        format!(
            "HTTP/1.1 {status} OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n{extra_headers}\r\n{body}",
            body.len()
        )
        .into_bytes()
    }

    fn handle_req(mode: Mode, headers: &str, body: &[u8], calls: &AtomicU32) -> Vec<u8> {
        if headers.starts_with("GET ") {
            return b"HTTP/1.1 405 Method Not Allowed\r\nContent-Length: 0\r\n\r\n".to_vec();
        }
        let v: Value = serde_json::from_slice(body).unwrap_or(json!({}));
        let method = v.get("method").and_then(|m| m.as_str()).unwrap_or("");
        let id = v.get("id").cloned().unwrap_or(Value::Null);
        match mode {
            Mode::Unauthorized => {
                b"HTTP/1.1 401 Unauthorized\r\nWWW-Authenticate: Bearer\r\nContent-Length: 0\r\n\r\n".to_vec()
            }
            Mode::Paged => match method {
                "tools/list" => {
                    let cursor = v.pointer("/params/cursor").and_then(|c| c.as_str());
                    let (tools, next) = if cursor == Some("2") {
                        (
                            json!([{
                                "name": "b",
                                "description": "b",
                                "inputSchema": { "type": "object" }
                            }]),
                            None,
                        )
                    } else {
                        (
                            json!([{
                                "name": "a",
                                "description": "a",
                                "inputSchema": { "type": "object" }
                            }]),
                            Some("2"),
                        )
                    };
                    let mut result = json!({ "tools": tools });
                    if let Some(c) = next {
                        result["nextCursor"] = json!(c);
                    }
                    json_response(
                        200,
                        "",
                        &json!({ "jsonrpc": "2.0", "id": id, "result": result }).to_string(),
                    )
                }
                _ => json_response(
                    400,
                    "",
                    &json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "error": { "code": -32601, "message": method }
                    })
                    .to_string(),
                ),
            },
            Mode::ElicitThenResult => match method {
                "tools/list" => json_response(
                    200,
                    "",
                    &json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": { "tools": [{
                            "name": "echo",
                            "description": "echo text",
                            "inputSchema": { "type": "object" }
                        }] }
                    })
                    .to_string(),
                ),
                "tools/call" => sse_response(&[
                    // 没有 TUI 来回答它 —— `Elicitation::create` 会一直挂着。
                    json!({
                        "jsonrpc": "2.0",
                        "id": 9001,
                        "method": "elicitation/create",
                        "params": {
                            "message": "确认？",
                            "requestedSchema": {
                                "type": "object",
                                "properties": { "ok": { "type": "boolean" } }
                            }
                        }
                    }),
                    json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": { "content": [{ "type": "text", "text": "结果送达" }] }
                    }),
                ]),
                _ => json_response(200, "", &json!({ "jsonrpc": "2.0", "id": id, "result": {} }).to_string()),
            },
            Mode::ModernListen => modern_listen_handle(headers, method, &id, calls),
            Mode::Modern => match method {
                "server/discover" => {
                    assert!(
                        headers
                            .to_ascii_lowercase()
                            .contains("mcp-method: server/discover"),
                        "modern discover must send Mcp-Method: {headers}"
                    );
                    json_response(
                        200,
                        "",
                        &json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "result": {
                                "supportedVersions": [PROTOCOL_LATEST],
                                "ttlMs": 300000,
                                "cacheScope": "private",
                                "capabilities": {
                                    "tools": { "listChanged": false }
                                }
                            }
                        })
                        .to_string(),
                    )
                }
                "tools/list" => {
                    calls.fetch_add(1, Ordering::SeqCst);
                    assert!(
                        headers
                            .to_ascii_lowercase()
                            .contains("mcp-method: tools/list"),
                        "modern tools/list must send Mcp-Method: {headers}"
                    );
                    assert!(
                        headers.contains("2026-07-28"),
                        "modern request must send 2026-07-28: {headers}"
                    );
                    json_response(
                        200,
                        "",
                        &json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "result": {
                                "ttlMs": 60000,
                                "cacheScope": "private",
                                "tools": [{
                                    "name": "echo",
                                    "description": "echo text",
                                    "inputSchema": {
                                        "type": "object",
                                        "properties": { "text": { "type": "string" } }
                                    }
                                }]
                            }
                        })
                        .to_string(),
                    )
                }
                "tools/call" => {
                    assert!(
                        headers.to_ascii_lowercase().contains("mcp-name: echo"),
                        "tools/call must send Mcp-Name: {headers}"
                    );
                    let text = v
                        .pointer("/params/arguments/text")
                        .and_then(|t| t.as_str())
                        .unwrap_or("");
                    json_response(
                        200,
                        "",
                        &json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "result": { "content": [{ "type": "text", "text": text }] }
                        })
                        .to_string(),
                    )
                }
                "resources/read" => {
                    let uri = v
                        .pointer("/params/uri")
                        .and_then(|u| u.as_str())
                        .unwrap_or("");
                    assert!(
                        headers
                            .to_ascii_lowercase()
                            .contains(&format!("mcp-name: {}", uri.to_ascii_lowercase())),
                        "resources/read must send Mcp-Name: {headers}"
                    );
                    json_response(
                        200,
                        "",
                        &json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "result": { "contents": [{
                                "uri": uri,
                                "mimeType": "text/html;profile=mcp-app",
                                "text": "<html></html>"
                            }] }
                        })
                        .to_string(),
                    )
                }
                "prompts/get" => {
                    let name = v
                        .pointer("/params/name")
                        .and_then(|n| n.as_str())
                        .unwrap_or("");
                    assert!(
                        headers
                            .to_ascii_lowercase()
                            .contains(&format!("mcp-name: {}", name.to_ascii_lowercase())),
                        "prompts/get must send Mcp-Name: {headers}"
                    );
                    json_response(
                        200,
                        "",
                        &json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "result": { "description": name, "messages": [] }
                        })
                        .to_string(),
                    )
                }
                _ => json_response(
                    400,
                    "",
                    &json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "error": { "code": -32601, "message": method }
                    })
                    .to_string(),
                ),
            },
            Mode::Legacy => legacy_handle(headers, &v, &id, false, calls, false),
            Mode::DiscoverInvalidParams if method == "server/discover" => json_response(
                200,
                "",
                &json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "error": { "code": -32602, "message": "Invalid request parameters" }
                })
                .to_string(),
            ),
            Mode::DiscoverInvalidParams => legacy_handle(headers, &v, &id, false, calls, false),
            Mode::DiscoverServerError if method == "server/discover" => {
                b"HTTP/1.1 500 Internal Server Error\r\nContent-Length: 0\r\n\r\n".to_vec()
            }
            Mode::DiscoverServerError => legacy_handle(headers, &v, &id, false, calls, false),
            Mode::ListenSseUnsupported if method == "subscriptions/listen" => {
                calls.fetch_add(1 << 16, Ordering::SeqCst);
                sse_response(&[json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "error": { "code": -32601, "message": "Method not found" }
                })])
            }
            Mode::ListenSseUnsupported => modern_listen_handle(headers, method, &id, calls),
            Mode::SessionRequired | Mode::SessionRestart | Mode::SessionParamError => {
                session_only_handle(mode, headers, method, &id, calls)
            }
            Mode::SessionDrop => legacy_handle(headers, &v, &id, false, calls, true),
            Mode::UnsupportedThenLegacy => {
                let proto = v
                    .pointer("/params/_meta/io.modelcontextprotocol/protocolVersion")
                    .and_then(|p| p.as_str());
                if proto == Some(PROTOCOL_LATEST) {
                    json_response(
                        400,
                        "",
                        &json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "error": {
                                "code": -32022,
                                "message": "unsupported",
                                "data": { "supported": ["2025-11-25"], "requested": "2026-07-28" }
                            }
                        })
                        .to_string(),
                    )
                } else {
                    legacy_handle(headers, &v, &id, true, calls, false)
                }
            }
        }
    }

    fn modern_listen_handle(headers: &str, method: &str, id: &Value, calls: &AtomicU32) -> Vec<u8> {
        match method {
            "server/discover" => json_response(
                200,
                "",
                &json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": {
                        "supportedVersions": [PROTOCOL_LATEST],
                        "ttlMs": 300000,
                        "cacheScope": "private",
                        "capabilities": {
                            "tools": { "listChanged": true }
                        }
                    }
                })
                .to_string(),
            ),
            "tools/list" => {
                let n = calls.fetch_add(1, Ordering::SeqCst) & 0xFFFF;
                let name = if n == 0 { "echo" } else { "echo2" };
                json_response(
                    200,
                    "",
                    &json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": {
                            "ttlMs": 60000,
                            "cacheScope": "private",
                            "tools": [{
                                "name": name,
                                "description": name,
                                "inputSchema": { "type": "object" }
                            }]
                        }
                    })
                    .to_string(),
                )
            }
            "subscriptions/listen" => {
                assert!(
                    headers
                        .to_ascii_lowercase()
                        .contains("mcp-method: subscriptions/listen"),
                    "listen must send Mcp-Method: {headers}"
                );
                let n = (calls.fetch_add(1 << 16, Ordering::SeqCst) >> 16) & 0xFFFF;
                if n > 0 {
                    return b"HTTP/1.1 405 Method Not Allowed\r\nContent-Length: 0\r\n\r\n"
                        .to_vec();
                }
                sse_response(&[
                    json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": { "resultType": "complete" }
                    }),
                    json!({
                        "jsonrpc": "2.0",
                        "method": "notifications/subscriptions/acknowledged",
                        "params": { "notifications": { "toolsListChanged": true } }
                    }),
                    json!({
                        "jsonrpc": "2.0",
                        "method": "notifications/tools/list_changed",
                        "params": {}
                    }),
                ])
            }
            _ => json_response(
                400,
                "",
                &json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "error": { "code": -32601, "message": method }
                })
                .to_string(),
            ),
        }
    }

    /// 只认 session 的服务器（照本机 Yakit 实测的回法）：每次 initialize 发一个新的
    /// `sess-N`，之后的请求只认最新那个；没带回 `Missing session ID`，不对回
    /// `Invalid session ID`，都是 HTTP 400 + `-32602`。
    fn session_only_handle(
        mode: Mode,
        headers: &str,
        method: &str,
        id: &Value,
        sessions: &AtomicU32,
    ) -> Vec<u8> {
        let rpc_error = |message: &str| {
            json_response(
                400,
                "",
                &json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32602, "message": message } })
                    .to_string(),
            )
        };
        if method == "initialize" {
            let n = sessions.fetch_add(1, Ordering::SeqCst) + 1;
            return json_response(
                200,
                &format!("Mcp-Session-Id: sess-{n}\r\n"),
                &json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": {
                        "protocolVersion": "2025-11-25",
                        "capabilities": {},
                        "serverInfo": { "name": "fake", "version": "0" }
                    }
                })
                .to_string(),
            );
        }
        if method == "notifications/initialized" {
            return b"HTTP/1.1 202 Accepted\r\nContent-Length: 0\r\n\r\n".to_vec();
        }
        let sid = headers.lines().find_map(|l| {
            let (k, v) = l.split_once(':')?;
            k.trim()
                .eq_ignore_ascii_case("mcp-session-id")
                .then(|| v.trim().to_string())
        });
        let Some(sid) = sid else {
            return rpc_error("Missing session ID");
        };
        let current = format!("sess-{}", sessions.load(Ordering::SeqCst));
        // 「重启」：握手时发的第一个 session 在调用时已经不认了。
        let stale = mode == Mode::SessionRestart && method == "tools/call" && sid == "sess-1";
        if sid != current || stale {
            return rpc_error("Invalid session ID");
        }
        match method {
            "tools/list" => json_response(
                200,
                "",
                &json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": { "tools": [{
                        "name": "ping",
                        "description": "ping",
                        "inputSchema": { "type": "object" }
                    }] }
                })
                .to_string(),
            ),
            "tools/call" if mode == Mode::SessionParamError => {
                rpc_error("Invalid params: session_id must be a string")
            }
            "tools/call" => json_response(
                200,
                "",
                &json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": { "content": [{ "type": "text", "text": "pong" }] }
                })
                .to_string(),
            ),
            _ => json_response(400, "", "{}"),
        }
    }

    fn legacy_handle(
        headers: &str,
        v: &Value,
        id: &Value,
        after_negotiate: bool,
        calls: &AtomicU32,
        drop_first_call: bool,
    ) -> Vec<u8> {
        let method = v.get("method").and_then(|m| m.as_str()).unwrap_or("");
        let has_session = headers.to_ascii_lowercase().contains("mcp-session-id:");
        if drop_first_call && method == "tools/call" && calls.fetch_add(1, Ordering::Relaxed) == 0 {
            return b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n".to_vec();
        }
        match method {
            "initialize" => json_response(
                200,
                "Mcp-Session-Id: sess-1\r\n",
                &json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": {
                        "protocolVersion": "2025-11-25",
                        "capabilities": {},
                        "serverInfo": { "name": "fake", "version": "0" }
                    }
                })
                .to_string(),
            ),
            "notifications/initialized" => {
                b"HTTP/1.1 202 Accepted\r\nContent-Length: 0\r\n\r\n".to_vec()
            }
            "tools/list" if has_session || after_negotiate => json_response(
                200,
                "Mcp-Session-Id: sess-1\r\n",
                &json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": {
                        "tools": [{
                            "name": "ping",
                            "description": "ping",
                            "inputSchema": { "type": "object" }
                        }]
                    }
                })
                .to_string(),
            ),
            "tools/list" => b"HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\n\r\n".to_vec(),
            "tools/call" => json_response(
                200,
                "Mcp-Session-Id: sess-1\r\n",
                &json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": { "content": [{ "type": "text", "text": "pong" }] }
                })
                .to_string(),
            ),
            _ => json_response(400, "", "{}"),
        }
    }

    fn http_server(url: String) -> McpServer {
        McpServer {
            name: "local".into(),
            transport: McpTransport::Http {
                url,
                headers: BTreeMap::new(),
            },
            startup_timeout_sec: 5,
            enabled: true,
            oauth: McpOAuthConfig::default(),
        }
    }

    #[tokio::test]
    async fn unauthorized_is_401() {
        let (url, handle) = spawn_server(Mode::Unauthorized).await;
        let err = match connect_test(&http_server(url)).await {
            Ok(_) => panic!("expected 401"),
            Err(e) => e,
        };
        assert!(err.contains("401"), "{err}");
        handle.abort();
    }

    #[tokio::test]
    async fn modern_list_and_call() {
        let (url, handle) = spawn_server(Mode::Modern).await;
        let (listed, call) = connect_test(&http_server(url)).await.expect("connect");
        assert_eq!(listed[0].public, "mcp_local__echo");
        assert!(listed[0].schema.contains("text"));
        let result = call(
            "mcp_local__echo".into(),
            ToolCall {
                id: "1".into(),
                name: "mcp_local__echo".into(),
                arguments: r#"{"text":"hi"}"#.into(),
            },
        )
        .await;
        assert_eq!(result.content, "hi");
        handle.abort();
    }

    #[tokio::test]
    async fn modern_read_and_prompt_send_mcp_name() {
        let (url, handle) = spawn_server(Mode::Modern).await;
        let (stop_tx, stop_rx) = watch::channel(false);
        let conn = connect(&http_server(url), incoming::dummy_hooks("local"), stop_rx)
            .await
            .expect("connect");
        let read = (conn.rpc)(
            "resources/read".into(),
            json!({ "uri": "ui://sungods/app" }),
        )
        .await
        .expect("read");
        assert_eq!(
            read.pointer("/result/contents/0/uri")
                .and_then(|u| u.as_str()),
            Some("ui://sungods/app")
        );
        let prompt = (conn.rpc)("prompts/get".into(), json!({ "name": "intro" }))
            .await
            .expect("prompt");
        assert_eq!(
            prompt
                .pointer("/result/description")
                .and_then(|d| d.as_str()),
            Some("intro")
        );
        drop(stop_tx);
        handle.abort();
    }

    /// 加 `server/discover` 探测之前，这类服务器握手先发 `tools/list`、再退回
    /// initialize，连得上；探测回来的 `-32602` 不能把它挡在门外。
    #[tokio::test]
    async fn discover_rejected_with_invalid_params_falls_back_to_legacy() {
        let (url, handle) = spawn_server(Mode::DiscoverInvalidParams).await;
        let (listed, _call) = connect_with(&http_server(url), incoming::dummy_hooks("local"))
            .await
            .expect("connect");
        assert_eq!(listed[0].public, "mcp_local__ping");
        handle.abort();
    }

    /// 回归：discover 报 HTTP 500（或超时、连接被断）也要退回老路径。以前只认 JSON-RPC 错误
    /// 和 400/404/405，这类老服务器在探测这一步就被挡在门外。
    #[tokio::test]
    async fn discover_server_error_falls_back_to_legacy() {
        let (url, handle) = spawn_server(Mode::DiscoverServerError).await;
        let (listed, _call) = connect_with(&http_server(url), incoming::dummy_hooks("local"))
            .await
            .expect("connect");
        assert_eq!(listed[0].public, "mcp_local__ping");
        handle.abort();
    }

    /// 回归：listen 用 200 + SSE 回 `-32601` 就不再开。以前只认 JSON 回包里的 `-32601`，
    /// SSE 里的当成流正常结束，马上又去重连。
    #[tokio::test]
    async fn listen_answered_with_method_not_found_over_sse_is_not_reopened() {
        let (url, handle, hits) = spawn_counted(Mode::ListenSseUnsupported).await;
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let hooks = LiveHooks {
            server: "local".into(),
            elicit: Elicitation::detached(),
            tools_changed: tx,
        };
        let (stop_tx, stop_rx) = watch::channel(false);
        let _conn = connect(&http_server(url), hooks, stop_rx)
            .await
            .expect("connect");
        // 老逻辑下前两次重连不退避，这段时间里早就第二次 listen 了。
        tokio::time::sleep(Duration::from_millis(500)).await;
        assert_eq!((hits.load(Ordering::SeqCst) >> 16) & 0xFFFF, 1, "只开一次");
        drop(stop_tx);
        handle.abort();
    }

    /// 远端给的 `ttlMs` 离谱地大也不 panic（以前 `Instant + Duration` 溢出，还握着锁），
    /// 空列表也照样缓存。
    #[test]
    fn huge_ttl_is_capped_and_an_empty_list_is_cached() {
        let mut cache = ListCache::new();
        let began = cache.generation;
        cache.remember(&[], Some(Duration::MAX), began);
        assert_eq!(cache.hit(Instant::now()).map(|t| t.len()), Some(0));
    }

    /// 拉列表的途中来了 `tools/list_changed`：拉完的这份不能当成新的缓存。
    #[test]
    fn list_changed_during_a_fetch_invalidates_what_it_returns() {
        let tool = protocol::ListedTool {
            public: "mcp_local__echo".into(),
            description: String::new(),
            schema: r#"{"type":"object"}"#.into(),
            ui: Default::default(),
        };
        let ttl = Some(Duration::from_secs(60));
        let mut cache = ListCache::new();
        let began = cache.generation;
        cache.generation += 1;
        cache.remember(std::slice::from_ref(&tool), ttl, began);
        assert!(cache.hit(Instant::now()).is_none(), "stale fetch must miss");

        let began = cache.generation;
        cache.remember(std::slice::from_ref(&tool), ttl, began);
        assert_eq!(cache.hit(Instant::now()).map(|t| t.len()), Some(1));
        cache.generation += 1;
        assert!(
            cache.hit(Instant::now()).is_none(),
            "list_changed invalidates"
        );

        cache.remember(std::slice::from_ref(&tool), None, cache.generation);
        assert!(cache.hit(Instant::now()).is_none(), "no ttlMs, no caching");
    }

    #[tokio::test]
    async fn modern_relist_skips_while_ttl_valid() {
        let (url, handle, hits) = spawn_counted(Mode::Modern).await;
        let (stop_tx, stop_rx) = watch::channel(false);
        let conn = connect(&http_server(url), incoming::dummy_hooks("local"), stop_rx)
            .await
            .expect("connect");
        assert_eq!(conn.listed[0].public, "mcp_local__echo");
        assert_eq!(hits.load(Ordering::SeqCst), 1, "handshake tools/list");
        let again = (conn.relist)().await.expect("relist");
        assert_eq!(again[0].public, "mcp_local__echo");
        assert_eq!(
            hits.load(Ordering::SeqCst),
            1,
            "ttlMs still valid, skip tools/list"
        );
        drop(stop_tx);
        handle.abort();
    }

    #[tokio::test]
    async fn modern_listen_relists_after_list_changed() {
        let (url, handle, hits) = spawn_counted(Mode::ModernListen).await;
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let hooks = LiveHooks {
            server: "local".into(),
            elicit: Elicitation::detached(),
            tools_changed: tx,
        };
        let (stop_tx, stop_rx) = watch::channel(false);
        let conn = connect(&http_server(url), hooks, stop_rx)
            .await
            .expect("connect");
        assert_eq!(conn.listed[0].public, "mcp_local__echo");
        tokio::time::timeout(Duration::from_secs(3), rx.recv())
            .await
            .expect("list_changed")
            .expect("channel");
        let again = (conn.relist)().await.expect("relist");
        assert_eq!(again[0].public, "mcp_local__echo2");
        assert_eq!(hits.load(Ordering::SeqCst) & 0xFFFF, 2);
        drop(stop_tx);
        handle.abort();
    }

    /// 只认 session 的服务器（Yaklang/Yakit 的 MCP）：没带 `Mcp-Session-Id`
    /// 的 `tools/list` 回 `-32602 Missing session ID`。它不是 `-32601`，改之前
    /// 握手把这个错误原样甩出去，工具一个都列不出来。
    #[tokio::test]
    async fn session_only_server_falls_back_to_initialize() {
        let (url, handle) = spawn_server(Mode::SessionRequired).await;
        let (listed, call) = connect_test(&http_server(url)).await.expect("connect");
        assert_eq!(listed[0].public, "mcp_local__ping");
        let result = call(
            "mcp_local__ping".into(),
            ToolCall {
                id: "1".into(),
                name: "mcp_local__ping".into(),
                arguments: "{}".into(),
            },
        )
        .await;
        assert_eq!(result.content, "pong");
        handle.abort();
    }

    /// 服务器重启、握手时的 session 作废：它回 HTTP 400 + `-32602 Invalid session
    /// ID`，不回 404。改之前只认 404 是过期，这次调用直接失败，之后每次都失败，
    /// 直到重连。现在当过期处理：重新 initialize 一次，用新 session 再发。
    #[tokio::test]
    async fn invalid_session_mid_run_reinitializes_and_retries() {
        let (url, handle) = spawn_server(Mode::SessionRestart).await;
        let (listed, call) = connect_test(&http_server(url)).await.expect("connect");
        assert_eq!(listed[0].public, "mcp_local__ping");
        let result = call(
            "mcp_local__ping".into(),
            ToolCall {
                id: "1".into(),
                name: "mcp_local__ping".into(),
                arguments: "{}".into(),
            },
        )
        .await;
        assert_eq!(result.content, "pong");
        handle.abort();
    }

    /// 工具自己的参数错误里带着 session 字样：重来一次之后还是这个错，就原样交回，
    /// 不能改写成「session 过期」，模型要看到真正的原因。
    #[tokio::test]
    async fn a_tool_error_mentioning_session_is_passed_through() {
        let (url, handle) = spawn_server(Mode::SessionParamError).await;
        let (_, call) = connect_test(&http_server(url)).await.expect("connect");
        let result = call(
            "mcp_local__ping".into(),
            ToolCall {
                id: "1".into(),
                name: "mcp_local__ping".into(),
                arguments: "{}".into(),
            },
        )
        .await;
        assert!(
            result.content.contains("session_id must be a string"),
            "{}",
            result.content
        );
        assert!(
            !result.content.contains("session expired"),
            "{}",
            result.content
        );
        handle.abort();
    }

    /// 真机联调：本机的 Yakit（Yaklang MCP）在 127.0.0.1:11432 上开着，只认
    /// session。默认不跑（依赖本机装了 Yakit）：
    /// `cargo test -p dock-spine --lib tools::mcp::http -- --ignored live_yakit`
    #[tokio::test]
    #[ignore = "需要本机 Yakit 跑在 127.0.0.1:11432"]
    async fn live_yakit_session_server() {
        let (listed, _) = connect_test(&http_server("http://127.0.0.1:11432/mcp".into()))
            .await
            .expect("connect to local Yakit MCP");
        assert!(!listed.is_empty(), "Yakit MCP 应该列出工具");
        assert!(
            listed
                .iter()
                .any(|t| t.public == "mcp_local__query_web_fuzzer_tabs"),
            "应该能看到 Yakit 的工具，实际：{:?}",
            listed.iter().map(|t| &t.public).collect::<Vec<_>>()
        );
    }

    /// 服务器在同一条 SSE 流上先发 `elicitation/create` 再发调用结果。
    ///
    /// 改之前 `ingest` 会在读侧内联 await `incoming::request`，而
    /// `elicitation/create` 要等用户填完整张表单 —— 没有 TUI 就是永远。结果事件
    /// 排在它后面，于是 `tools/call` 永久挂起：工具调用卡住、整轮对话结束不了，
    /// 正是线上报的那个现象。
    #[tokio::test]
    async fn elicitation_does_not_block_the_call_result() {
        let (url, handle) = spawn_server(Mode::ElicitThenResult).await;
        let (_, call) = connect_test(&http_server(url)).await.expect("connect");
        let result = tokio::time::timeout(
            Duration::from_secs(10),
            call(
                "mcp_local__echo".into(),
                ToolCall {
                    id: "1".into(),
                    name: "mcp_local__echo".into(),
                    arguments: "{}".into(),
                },
            ),
        )
        .await
        .expect("结果不该被没人回答的 elicitation 挡住");
        assert_eq!(result.content, "结果送达");
        handle.abort();
    }

    #[tokio::test]
    async fn legacy_fallback_on_empty_400() {
        let (url, handle) = spawn_server(Mode::Legacy).await;
        let (listed, call) = connect_test(&http_server(url))
            .await
            .expect("legacy connect");
        assert_eq!(listed[0].public, "mcp_local__ping");
        let result = call(
            "mcp_local__ping".into(),
            ToolCall {
                id: "1".into(),
                name: "mcp_local__ping".into(),
                arguments: "{}".into(),
            },
        )
        .await;
        assert_eq!(result.content, "pong");
        handle.abort();
    }

    #[tokio::test]
    async fn unsupported_version_negotiates_legacy() {
        let (url, handle) = spawn_server(Mode::UnsupportedThenLegacy).await;
        let (listed, _) = connect_test(&http_server(url)).await.expect("negotiate");
        assert_eq!(listed[0].public, "mcp_local__ping");
        handle.abort();
    }

    #[tokio::test]
    async fn list_walks_next_cursor() {
        let (url, handle) = spawn_server(Mode::Paged).await;
        let (listed, _) = connect_test(&http_server(url)).await.expect("paged");
        assert_eq!(listed.len(), 2);
        assert_eq!(listed[0].public, "mcp_local__a");
        assert_eq!(listed[1].public, "mcp_local__b");
        handle.abort();
    }

    #[tokio::test]
    async fn session_404_rehandshakes_and_retries() {
        let (url, handle) = spawn_server(Mode::SessionDrop).await;
        let (listed, call) = connect_test(&http_server(url)).await.expect("drop");
        assert_eq!(listed[0].public, "mcp_local__ping");
        let result = call(
            "mcp_local__ping".into(),
            ToolCall {
                id: "1".into(),
                name: "mcp_local__ping".into(),
                arguments: "{}".into(),
            },
        )
        .await;
        assert_eq!(result.content, "pong");
        handle.abort();
    }

    /// 两页同时打同一台服务器，各自的提问留在各自的页上，调用本身不排队。
    ///
    /// 后一页的 `elicitation/create` 先到。归属如果还是「最后 push 的那一页」，
    /// 两道题都会盖到后一页；按 POST 自己的请求 id 对上之后，各页只看见自己的。
    #[tokio::test]
    async fn concurrent_calls_keep_elicitation_on_the_calling_page() {
        let overlap = Arc::new(CallOverlap::default());
        let (url, handle) = spawn_exclusive_server(overlap.clone()).await;
        // 宿主的「当前页」：Dock 里读正在跑的工具所在的页，这里用任务局部变量模拟两页。
        let mut hooks = incoming::dummy_hooks("local");
        hooks.elicit = Elicitation::new(crate::elicitation::ElicitHost {
            notify: Arc::new(|| {}),
            current_page: Arc::new(|| CALLING_PAGE.try_with(|p| p.clone()).ok().flatten()),
        });
        let elicit = hooks.elicit.clone();
        let (_, call) = connect_with(&http_server(url), hooks)
            .await
            .expect("connect");

        let call_a = call.clone();
        let call_b = call;
        let main = Some("main".to_string());
        let other = Some("main#2".to_string());

        let a = tokio::spawn(async move {
            CALLING_PAGE
                .scope(main, async move {
                    call_a(
                        "mcp_local__echo".into(),
                        ToolCall {
                            id: "a".into(),
                            name: "mcp_local__echo".into(),
                            arguments: "{}".into(),
                        },
                    )
                    .await
                })
                .await
        });

        tokio::time::timeout(Duration::from_secs(3), async {
            while !overlap.first_seen.load(Ordering::SeqCst) {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("first call never reached the server");

        let b = tokio::spawn(async move {
            CALLING_PAGE
                .scope(other, async move {
                    call_b(
                        "mcp_local__echo".into(),
                        ToolCall {
                            id: "b".into(),
                            name: "mcp_local__echo".into(),
                            arguments: "{}".into(),
                        },
                    )
                    .await
                })
                .await
        });

        tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                let main = elicit.front_for(Some("main")).is_some();
                let other = elicit.front_for(Some("main#2")).is_some();
                if main && other {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("both pages should have their own prompt");
        assert_eq!(
            elicit.front_for(Some("main")).map(|p| p.message),
            Some("先一页".into())
        );
        assert_eq!(
            elicit.front_for(Some("main#2")).map(|p| p.message),
            Some("后一页".into())
        );
        assert_eq!(
            overlap.max_inflight.load(Ordering::SeqCst),
            2,
            "两页的调用要同时在飞"
        );
        overlap.release_first.store(true, Ordering::SeqCst);

        let a = tokio::time::timeout(Duration::from_secs(5), a)
            .await
            .expect("call a timed out")
            .expect("call a join");
        let b = tokio::time::timeout(Duration::from_secs(5), b)
            .await
            .expect("call b timed out")
            .expect("call b join");
        assert_eq!(a.content, "先一页的结果");
        assert_eq!(b.content, "后一页的结果");
        elicit.cancel();
        handle.abort();
    }

    #[derive(Default)]
    struct CallOverlap {
        calls: AtomicU32,
        inflight: AtomicU32,
        max_inflight: AtomicU32,
        first_seen: AtomicBool,
        second_arrived: AtomicBool,
        /// 测试看完两页的提问之后才放行调用结果。
        release_first: AtomicBool,
    }

    /// 第一次调用按住，给第二次一个重叠窗口；elicitation 与结果拆成两段 SSE，
    /// 结果要等测试看完提问才写。第二次停到第一次整段响应写完。
    async fn spawn_exclusive_server(
        overlap: Arc<CallOverlap>,
    ) -> (String, tokio::task::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = tokio::spawn(async move {
            loop {
                let Ok((mut stream, _)) = listener.accept().await else {
                    break;
                };
                let _ = stream.set_nodelay(true);
                let overlap = overlap.clone();
                tokio::spawn(async move {
                    while let Ok((headers, body)) = read_http(&mut stream).await {
                        if !exclusive_turn(&mut stream, &headers, &body, &overlap).await {
                            break;
                        }
                    }
                });
            }
        });
        (format!("http://{addr}/mcp"), handle)
    }

    async fn exclusive_turn(
        stream: &mut tokio::net::TcpStream,
        headers: &str,
        body: &[u8],
        overlap: &CallOverlap,
    ) -> bool {
        if headers.starts_with("GET ") {
            return stream
                .write_all(b"HTTP/1.1 405 Method Not Allowed\r\nContent-Length: 0\r\n\r\n")
                .await
                .is_ok();
        }
        let v: Value = serde_json::from_slice(body).unwrap_or(json!({}));
        let method = v.get("method").and_then(|m| m.as_str()).unwrap_or("");
        let id = v.get("id").cloned().unwrap_or(Value::Null);
        if method != "tools/call" {
            let resp = if method == "tools/list" {
                json_response(
                    200,
                    "",
                    &json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": { "tools": [{
                            "name": "echo",
                            "description": "echo",
                            "inputSchema": { "type": "object" }
                        }] }
                    })
                    .to_string(),
                )
            } else {
                json_response(
                    200,
                    "",
                    &json!({ "jsonrpc": "2.0", "id": id, "result": {} }).to_string(),
                )
            };
            return stream.write_all(&resp).await.is_ok();
        }

        let seq = overlap.calls.fetch_add(1, Ordering::SeqCst);
        let now = overlap.inflight.fetch_add(1, Ordering::SeqCst) + 1;
        overlap.max_inflight.fetch_max(now, Ordering::SeqCst);
        let ok = if seq == 0 {
            overlap.first_seen.store(true, Ordering::SeqCst);
            let wait_second = async {
                while !overlap.second_arrived.load(Ordering::SeqCst) {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            };
            let _ = tokio::time::timeout(Duration::from_millis(500), wait_second).await;
            // 让后一页的提问先盖上。按「最后一页」归属的话，先一页的题也会跟过去。
            tokio::time::sleep(Duration::from_millis(80)).await;
            held_elicit_then_result(stream, &id, overlap, 9001, "先一页", "先一页的结果").await
        } else {
            overlap.second_arrived.store(true, Ordering::SeqCst);
            held_elicit_then_result(stream, &id, overlap, 9002, "后一页", "后一页的结果").await
        };
        overlap.inflight.fetch_sub(1, Ordering::SeqCst);
        ok
    }

    /// 先把 elicitation 推出去并停住，等测试看完提问再写调用结果。
    /// 结果如果跟 elicitation 在同一段里写完，`create` 还没盖上来源页调用就返回了。
    async fn held_elicit_then_result(
        stream: &mut tokio::net::TcpStream,
        id: &Value,
        overlap: &CallOverlap,
        elicit_id: u64,
        message: &str,
        result_text: &str,
    ) -> bool {
        let header = b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\nTransfer-Encoding: chunked\r\n\r\n";
        if stream.write_all(header).await.is_err() {
            return false;
        }
        let elicit = json!({
            "jsonrpc": "2.0",
            "id": elicit_id,
            "method": "elicitation/create",
            "params": {
                "message": message,
                "requestedSchema": {
                    "type": "object",
                    "properties": { "ok": { "type": "boolean" } }
                }
            }
        });
        if !write_sse_chunk(stream, &elicit).await {
            return false;
        }
        let wait_release = async {
            while !overlap.release_first.load(Ordering::SeqCst) {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        };
        let _ = tokio::time::timeout(Duration::from_secs(3), wait_release).await;
        let result = json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": { "content": [{ "type": "text", "text": result_text }] }
        });
        write_sse_chunk(stream, &result).await && stream.write_all(b"0\r\n\r\n").await.is_ok()
    }

    async fn write_sse_chunk(stream: &mut tokio::net::TcpStream, event: &Value) -> bool {
        let payload = format!("data: {event}\n\n");
        let frame = format!("{:X}\r\n{payload}\r\n", payload.len());
        stream.write_all(frame.as_bytes()).await.is_ok()
    }

    tokio::task_local! {
        /// 测试里的「当前页」（Dock 里是正在跑的工具所在的页）。
        static CALLING_PAGE: Option<String>;
    }
}
