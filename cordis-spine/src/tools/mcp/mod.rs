//! MCP client: one plugin, tools register into `"tools"`. Connect/list fail-open.
//!
//! Protocol: offer `2026-07-28` first; fall back to initialize-era `2025-11-25`.
//! Transports: stdio (Content-Length or NDJSON) and Streamable HTTP (`url`).
//! Public names: `mcp_{server}__{tool}`. Sampler sees `search_tool` / `use_tool`
//! (Grok progressive disclosure); MCP extras stay registered for dispatch,
//! omitted from `specs_for_model` and occupancy. Enabled MCP tools bypass Agent
//! preset allowlists on execute.

mod apps;
mod credentials;
mod discover;
mod elicitation;
mod http;
mod incoming;
mod oauth;
mod protocol;
mod resources;
mod sse;
mod stdio;
mod tool_index;
mod tools_list;

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use cordis::{plugin, plugin_async, Context, Disposable, Inject, Plugin};

use crate::names::{MCP, PRE_STEP, SESSIONS, TOOLS};
use crate::session::log::Sessions;
use crate::tools::registry::{own_registered, tool_result, ToolBody, Tools};
use cordis_base::config::{self, McpServer, McpTransport};
use cordis_base::types::{LogEvent, PreStep, ToolCall, ToolResult, ToolSpec};

use incoming::LiveHooks;

pub(super) type CallFn = std::sync::Arc<
    dyn Fn(String, ToolCall) -> crate::agent::runtime::BoxFuture<'static, ToolResult> + Send + Sync,
>;

/// 一条连接上的原始 JSON-RPC：`(method, params)` → 整条回复（含 `result` / `error`）。
/// 传输层负责协议版本的 `_meta`；调用方会话、工作目录由上层（[`call_params`]）放。
pub(super) type RpcFn = std::sync::Arc<
    dyn Fn(
            String,
            serde_json::Value,
        ) -> crate::agent::runtime::BoxFuture<'static, Result<serde_json::Value, String>>
        + Send
        + Sync,
>;

/// 调用方会话的持久 id（落盘会话 id，即 GUI 的 threadId）；还没落过盘的用页身份
/// （`main` / `main#2` / 子代理身份）。在工具执行的 [`crate::tools::registry::exec_ctx`]
/// 里读，所以是**发起这次调用的那一页 / 那个子代理**，不是当前焦点页。
pub(super) fn calling_session() -> Option<String> {
    let exec = crate::tools::registry::exec_ctx()?;
    let sessions = exec.get::<Sessions>(SESSIONS)?;
    Some(session_key(&sessions))
}

/// 调用方会话的工作目录（项目）。同 [`calling_session`]，在 exec ctx 里读。
pub(super) fn calling_cwd() -> Option<String> {
    let exec = crate::tools::registry::exec_ctx()?;
    let sessions = exec.get::<Sessions>(SESSIONS)?;
    sessions
        .workspace_cwd()
        .map(|p| p.to_string_lossy().into_owned())
}

/// `tools/call` 的参数：服务器上的原名 + 实参；`_meta` 带调用方会话。`local`（本机 stdio
/// 服务器）再带工作目录——那是本机绝对路径，不发给远程 HTTP 服务器。
pub(super) fn call_params(public: &str, arguments: &str, local: bool) -> serde_json::Value {
    let args: serde_json::Value = serde_json::from_str(arguments).unwrap_or(serde_json::json!({}));
    let params = protocol::with_session(
        serde_json::json!({ "name": raw_tool_name(public), "arguments": args }),
        calling_session().as_deref(),
    );
    if !local {
        return params;
    }
    let params = protocol::with_cwd(params, calling_cwd().as_deref());
    // 内置浏览器：调用页开着审计时带上审计目录，它把这个会话标签页的网络请求写进去。
    // 只给它：目录路径不发给第三方服务器。
    if public.starts_with(crate::tools::browser::BROWSER_MCP_PREFIX) {
        let dir = crate::host::audit::calling_audit_dir();
        let params = protocol::with_audit(params, dir.as_deref());
        return protocol::with_policy(params, &crate::host::audit::calling_host_rules());
    }
    params
}

/// 本机子进程（stdio）服务器：本来就看得到本机文件，可以告诉它工作目录。
pub(super) fn is_local(server: &McpServer) -> bool {
    matches!(server.transport, McpTransport::Stdio { .. })
}

/// 在一条连接上跑 `tools/call`，结果收成 [`ToolResult`]。`local` 见 [`call_params`]。
/// 在一条连接上跑 `tools/call`，结果收成 [`ToolResult]`。`local` 见 [`call_params`]。
///
/// 带 MRTR 重试：服务器回 `resultType: "input_required"` 时（规范 2026-07-28），
/// 客户端把 `inputRequests` 里的提问收齐，**用新 id 重发**原请求（带上
/// `inputResponses` + `requestState`），直到拿到最终结果。
pub(super) fn call_via(rpc: RpcFn, local: bool, elicit: Elicitation, server: String) -> CallFn {
    std::sync::Arc::new(move |public: String, c: ToolCall| {
        let rpc = rpc.clone();
        let server = server.clone();
        let elicit = elicit.clone();
        Box::pin(async move {
            let params = call_params(&public, &c.arguments, local);
            match call_with_input(rpc, server, params, elicit).await {
                Ok(v) => call_result(c, &v),
                Err(e) => tool_result(c, e),
            }
        })
    })
}

/// MRTR 重试循环。
///
/// 规范（2026-07-28 MRTR）：客户端收到 `resultType: "input_required"` 时
/// **MUST**构造出 `inputRequests` 要求的输入再重试原请求；重试的 JSON-RPC `id`
/// **MUST**与初次不同（是两次独立请求）；`requestState` **MUST**原样回传、
/// **MUST NOT**解析或修改。
///
/// 服务器可以反复要输入（规范允许），但每次都弹框会烦人 —— 限制轮数，
/// 超过就报错，别把整轮对话挂死。
const MAX_INPUT_ROUNDS: usize = 8;

async fn call_with_input(
    rpc: RpcFn,
    server: String,
    params: serde_json::Value,
    elicit: Elicitation,
) -> Result<serde_json::Value, String> {
    let mut params = params;
    // 这次调用归属哪一页：**进循环前**就定下来。
    //
    // MRTR / `-32042` 的提问是 `tools/call` **返回之后**才弹的 —— 那时
    // `inflight` 里已经没有这次调用了（`RequestGuard` 已 drop），靠 `pick_origin`
    // 猜会落到别的页上：别的页会看到这题，或者把它抢去回答。
    //
    // `exec_ctx` 是 task-local，工具执行期间一直挂着（`Tools::execute_on` 的
    // scope），所以在这里读得到。
    let page = crate::tools::registry::exec_ctx()
        .as_ref()
        .and_then(crate::session::log::Sessions::page_of);
    for _ in 0..MAX_INPUT_ROUNDS {
        let v = rpc("tools/call".into(), params.clone()).await?;
        // `-32042`（2025-11-25）：服务器说「这个请求要先做一次 URL 交互」。
        // 2026-07-28 不用这个码了（改走 MRTR），但老服务器还会发。
        if protocol::is_url_elicitation_required(&v) {
            let elicitations = protocol::url_elicitations(&v);
            if elicitations.is_empty() {
                return Err("服务器要 URL 交互，但没说要哪个 URL".into());
            }
            for e in &elicitations {
                let url = e
                    .get("url")
                    .and_then(|u| u.as_str())
                    .unwrap_or("")
                    .to_string();
                let message = e
                    .get("message")
                    .and_then(|m| m.as_str())
                    .unwrap_or("请在浏览器里完成这次交互")
                    .to_string();
                let id = e
                    .get("elicitationId")
                    .and_then(|i| i.as_str())
                    .unwrap_or("")
                    .to_string();
                // `reply_on_consent = false`：这里没有挂着的 JSON-RPC 请求要回，
                // 等 `notifications/elicitation/complete` 到了再重试原请求。
                elicit
                    .require_url(&server, &url, &message, &id, page.clone())
                    .await
                    .map_err(|e| format!("URL 交互没完成：{e}"))?;
            }
            // 用户同意过了：重试原请求（服务器自己看 `requestState` 判断做完没有）。
            continue;
        }
        if !protocol::needs_input(&v) {
            return Ok(v);
        }
        let state = protocol::request_state(&v);
        let requests = protocol::input_requests(&v);
        let responses = match requests {
            Some(requests) => {
                let answers = elicit
                    .answer_requests(&server, requests, page.clone())
                    .await
                    .map_err(|e| format!("MCP 服务器要的信息没答成：{e}"))?;
                // 用户拒了或取消了：不该重试。
                //
                // 规范（MRTR）：「Servers **MUST NOT** assume that clients will
                // fulfill the `inputRequests` or retry the original request.」
                // 用户不答，重试也没意义；硬重试还会让服务器再弹一次框，没人答，
                // 就挂死了。
                if answers
                    .values()
                    .any(|r| r.get("action").and_then(serde_json::Value::as_str) != Some("accept"))
                {
                    return Err("MCP 服务器要的信息没答成：用户没有回答".into());
                }
                Some(answers)
            }
            None => {
                // `input_required` 但没给 `inputRequests`：规范说服务器**MUST**至少给
                // `inputRequests` 或 `requestState` 一个。只有 `requestState` 时客户端
                // **MAY**直接重试（规范：「If the InputRequiredResult does not contain
                // the `inputRequests` field, the client **MAY** retry the original
                // request immediately.」）。
                if state.is_none() {
                    return Err("服务器说需要更多输入，但没说要什么".into());
                }
                None
            }
        };
        params = protocol::with_input_responses(params, responses, state);
    }

    Err("MCP 服务器反复要输入，已放弃".into())
}

/// 一页在 MCP 服务眼里的会话身份：落盘会话 id，还没落盘就用页身份。
/// MCP 客户端（`_meta["dock/sessionId"]`）和网关（按会话找浏览器标签页）共用这条规则。
pub fn session_key(sessions: &Sessions) -> String {
    let id = sessions.live_session_id();
    if id.is_empty() {
        sessions.identity().to_string()
    } else {
        id
    }
}

/// `tools/call` 的 JSON-RPC 结果 → [`ToolResult`]：文本 + 图片，外加服务器的 `isError`。
pub(crate) fn call_result(call: ToolCall, v: &serde_json::Value) -> ToolResult {
    let (text, images) = protocol::format_call_result_parts(v);
    let mut result = if images.is_empty() {
        tool_result(call, text)
    } else {
        crate::tools::registry::tool_result_with_images(call, text, images)
    };
    result.is_error = protocol::call_is_error(v);
    result
}

pub(super) type RelistFn = std::sync::Arc<
    dyn Fn() -> crate::agent::runtime::BoxFuture<'static, Result<Vec<protocol::ListedTool>, String>>
        + Send
        + Sync,
>;

/// One connected transport: tools, RPC, and the handshake snapshot.
pub(super) struct Connection {
    pub listed: Vec<protocol::ListedTool>,
    pub rpc: RpcFn,
    pub relist: RelistFn,
    pub profile: protocol::ServerProfile,
}

pub use apps::{read_record as read_app_record, McpAppTool, RECORD_DIR as APP_RECORD_DIR};
pub(crate) use discover::on_demand_line;
pub use discover::{announce_instructions_after_search, SEARCH_TOOL_NAME, USE_TOOL_NAME};
pub use elicitation::{ElicitPrompt, Elicitation};
pub use protocol::{is_mcp_public_name, public_tool_name, raw_tool_name, split_mcp_public_name};
pub use resources::{LIST_RESOURCES_NAME, READ_RESOURCE_NAME};

#[derive(Clone, Debug)]
pub struct McpToolStatus {
    pub name: String,
    pub public_name: String,
    pub description: String,
    pub enabled: bool,
}

#[derive(Clone, Debug)]
pub struct McpStatus {
    pub name: String,
    pub command: String,
    pub ok: bool,
    pub enabled: bool,
    pub needs_auth: bool,
    pub detail: String,
    pub tools: Vec<McpToolStatus>,
}

/// 一次 [`Mcp::reload`] 做了什么。`added` 记的是「配置里新出现」，与 `failed`
/// 不互斥：新服务器连不上时两边都有它。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct McpReloadReport {
    pub added: Vec<String>,
    pub removed: Vec<String>,
    /// 配置改过、或上次没连上这次重试成功的。
    pub reconnected: Vec<String>,
    /// 配置里被改成 `enabled = false` 的。
    pub disabled: Vec<String>,
    /// 配置一致且连接健康，一个字节都没碰。
    pub unchanged: usize,
    pub failed: Vec<(String, String)>,
}

impl McpReloadReport {
    pub fn is_noop(&self) -> bool {
        self.added.is_empty()
            && self.removed.is_empty()
            && self.reconnected.is_empty()
            && self.disabled.is_empty()
            && self.failed.is_empty()
    }

    /// 给 TUI flash 用的一行中文摘要。
    pub fn summary(&self) -> String {
        if self.is_noop() {
            return "MCP 配置无变化".into();
        }
        let mut parts = Vec::new();
        let mut push = |label: &str, names: &[String]| {
            if !names.is_empty() {
                parts.push(format!("{label} {}", names.join("、")));
            }
        };
        push("新增", &self.added);
        push("移除", &self.removed);
        push("重连", &self.reconnected);
        push("禁用", &self.disabled);
        if !self.failed.is_empty() {
            let detail: Vec<String> = self
                .failed
                .iter()
                .map(|(name, err)| format!("{name}（{}）", clip(err, 40)))
                .collect();
            parts.push(format!("失败 {}", detail.join("、")));
        }
        format!("MCP 配置已重载：{}", parts.join("；"))
    }
}

fn clip(text: &str, max_chars: usize) -> String {
    let mut out: String = text.chars().take(max_chars).collect();
    if out.chars().count() < text.chars().count() {
        out.push('…');
    }
    out
}

/// 一个 slot 在重载时该怎么处理。判定见 [`plan_for`]。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SlotPlan {
    /// 配置里新出现。
    Add,
    /// 配置里整条没了。
    Remove,
    /// 配置里转成 `enabled = false`。
    Unplug,
    /// 配置内容变了（命令 / args / env / url / headers / timeout / oauth / 转成启用）。
    Reconnect,
    /// 配置一致但没连上（从没连过，或上次报错）—— 改完命令行重载就能自愈。
    Retry,
    /// 配置一致且连接健康 —— 不碰。重连 stdio 会杀掉子进程，
    /// 连带丢掉它自己的会话状态（cua-driver 的浏览器就是这样）。
    Keep,
}

/// `current` 是 `(当前配置, 是否已连上)`，两侧的 `None` 表示这个名字在
/// slots / 配置文件里不存在。`McpServer` 的 `Eq` 含 `enabled`，所以
/// 「禁用转启用」自然落进 `Reconnect`。
pub(super) fn plan_for(
    current: Option<(&McpServer, bool)>,
    desired: Option<&McpServer>,
) -> SlotPlan {
    match (current, desired) {
        (None, Some(_)) => SlotPlan::Add,
        (Some(_), None) => SlotPlan::Remove,
        (None, None) => SlotPlan::Keep,
        (Some((current, connected)), Some(desired)) => {
            if !desired.enabled {
                return if current.enabled {
                    SlotPlan::Unplug
                } else {
                    SlotPlan::Keep
                };
            }
            if current != desired {
                SlotPlan::Reconnect
            } else if connected {
                SlotPlan::Keep
            } else {
                SlotPlan::Retry
            }
        }
    }
}

struct Slot {
    config: McpServer,
    /// MRTR 重试要用的提问队列（全局一份，Slot 只存个引用）。
    elicit: Elicitation,
    rpc: Option<RpcFn>,
    relist: Option<RelistFn>,
    stop: Option<tokio::sync::watch::Sender<bool>>,
    listed: Vec<protocol::ListedTool>,
    disabled_tools: HashSet<String>,
    registered: HashMap<String, Disposable>,
    last_error: Option<String>,
    /// `server/discover` / `initialize` 记下的 instructions 与能力（含 skills 扩展）。
    profile: protocol::ServerProfile,
    /// 第几次连接。每次 `connect_slot` 开始、每次停用都加一；握手回来时对不上（期间被
    /// 停用、重连、重载换了配置）就是过期结果，不写回。
    attempt: u64,
}

struct Inner {
    slots: Vec<Slot>,
    tools: Option<Tools>,
}

#[derive(Clone)]
pub struct Mcp {
    ctx: Context,
    inner: Arc<Mutex<Inner>>,
    elicit: Elicitation,
    changed_tx: tokio::sync::mpsc::UnboundedSender<String>,
    dirty: Arc<AtomicBool>,
    /// 算增量到写进历史这一段串起来：重连回调和 pre-step 同时给一个会话发，会各自
    /// 算出同一份增量、写两遍。
    announcing: Arc<Mutex<()>>,
    reloading: Arc<AtomicBool>,
}

/// drop 时放开重载闸，panic 也不会把标志位卡死。
struct ReloadGuard(Arc<AtomicBool>);

impl Drop for ReloadGuard {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

impl Mcp {
    fn new(ctx: Context, tools: Option<Tools>, elicit: Elicitation) -> Self {
        let (changed_tx, changed_rx) = tokio::sync::mpsc::unbounded_channel();
        let mcp = Self {
            ctx,
            inner: Arc::new(Mutex::new(Inner {
                slots: Vec::new(),
                tools,
            })),
            elicit,
            changed_tx,
            dirty: Arc::new(AtomicBool::new(false)),
            announcing: Arc::new(Mutex::new(())),
            reloading: Arc::new(AtomicBool::new(false)),
        };
        spawn_changed_refresh(mcp.clone(), changed_rx);
        mcp
    }

    pub fn elicitation(&self) -> Elicitation {
        self.elicit.clone()
    }

    pub fn list(&self) -> Vec<McpStatus> {
        self.inner
            .lock()
            .unwrap()
            .slots
            .iter()
            .map(slot_status)
            .collect()
    }

    /// 不经工具表直接调某个 MCP 服务的一颗工具：不过允许名单和权限门，结果也
    /// 不进对话流。会话身份（`_meta["dock/sessionId"]`）按 `page` 这一页算，和那页的
    /// agent 自己调时一样。
    ///
    /// 给网关这类「用户在界面上亲手点的」操作用：浏览器面板地址栏开页、跟着面板改视口、
    /// 桌面面板截实时画面。开出来的标签页记在这个会话名下，agent 接着就能用。
    pub async fn call_as(
        &self,
        page: &Context,
        server: &str,
        tool: &str,
        arguments: serde_json::Value,
    ) -> Result<ToolResult, String> {
        let call = {
            let inner = self.inner.lock().unwrap();
            let slot = inner
                .slots
                .iter()
                .find(|s| s.config.name == server)
                .ok_or_else(|| format!("没有配置 MCP 服务 {server}"))?;
            let local = is_local(&slot.config);
            slot.rpc
                .clone()
                .map(|rpc| call_via(rpc, local, self.elicit.clone(), server.to_string()))
                .ok_or_else(|| format!("MCP 服务 {server} 没有连上"))?
        };
        let public = public_tool_name(server, tool);
        let tool_call = ToolCall {
            id: format!("ui-{tool}"),
            name: public.clone(),
            arguments: arguments.to_string(),
        };
        Ok(
            crate::tools::registry::with_exec_ctx_async(page.clone(), call(public, tool_call))
                .await,
        )
    }

    pub fn catalog_ready(&self) -> bool {
        self.inner
            .lock()
            .unwrap()
            .slots
            .iter()
            .all(|s| !s.config.enabled || s.rpc.is_some() || s.last_error.is_some())
    }

    fn mark_dirty(&self) {
        self.dirty.store(true, Ordering::SeqCst);
    }

    /// 目录变了（开关、重连、重载）：马上告诉第 1 页；别的页在它们下一轮开头补上
    /// （[`Self::pre_step`]）。
    fn maybe_inject_reminder(&self) {
        if !self.dirty.swap(false, Ordering::SeqCst) {
            return;
        }
        if let Some(sessions) = self.ctx.get::<Sessions>(SESSIONS) {
            self.announce_to(&self.ctx, &sessions);
        }
    }

    /// 把这个会话还不知道的 MCP 工具清单写进它的历史。格式是一份
    /// `<mcp_servers>` 块：每个已连接服务器一个小节，列出全部工具公名。
    /// 集合不变不重发；增删或重连导致集合变了就再发一份更新后的完整清单。
    /// 没有已连接/已启用的服务器时不发空块。
    ///
    /// 「它知道什么」不另外记，从它这次采样看得到的历史里那几条 MCP 提醒反推：
    /// 换页重开、Dock 重启都不会重发；撤回到清单之前、压缩掉了，就照着补。
    ///
    /// 只列 `page` 的预设准用的服务（预设的 `mcp_servers`）：名单外的连着也不提。
    /// 完整 Instructions 不在这里注入，等 `search_tool` 命中该服务器后以独立的系统提示注入。
    fn announce_to(&self, page: &cordis::Context, sessions: &Sessions) {
        let presets = page.get::<crate::agent::presets::AgentPresets>(crate::names::AGENT_PRESETS);
        let servers: Vec<_> = discover::visible_servers(&self.list())
            .into_iter()
            .filter(|s| {
                presets
                    .as_ref()
                    .is_none_or(|p| p.allows_mcp_server(&s.name))
            })
            .collect();
        let _announcing = self.announcing.lock().unwrap();
        let known =
            discover::announced_from_history(&sessions.model_reminders(discover::is_mcp_reminder));
        if let Some(text) = discover::build_delta_reminder(&known, &servers) {
            sessions.append(LogEvent::SystemReminder(format!(
                "<system-reminder>\n{text}\n</system-reminder>"
            )));
        }
    }

    /// `agent/pre-step`：一轮开始前告诉模型有哪些 MCP 服务器。
    pub(crate) fn pre_step(&self, step: &PreStep) {
        // Main session only: the catalog notice is drained once. A
        // child turn would spend it on the parent's transcript, and the
        // user would never see why `/mcps` changed.
        if !(step.enter && step.is_main_session()) {
            return;
        }
        // 写进正在跑这一轮的那一页（waterfall 拿不到调用方 ctx，走 exec ctx）。
        let page = crate::tools::registry::exec_ctx()
            .filter(|c| {
                c.get::<Sessions>(SESSIONS)
                    .is_some_and(|s| s.identity() == step.identity)
            })
            .unwrap_or_else(|| self.ctx.clone());
        if let Some(sessions) = page.get::<Sessions>(SESSIONS) {
            self.dirty.store(false, Ordering::SeqCst);
            self.announce_to(&page, &sessions);
        }
    }

    /// 收掉全部服务器并清空名册：还在路上的连接回来时找不到自己的位置，直接停掉，
    /// 不会在插件卸下之后再往工具表里登记。
    fn shutdown(&self) {
        let mut inner = self.inner.lock().unwrap();
        for mut slot in inner.slots.drain(..) {
            stop_slot(&mut slot);
            drop_registered(&mut slot);
        }
    }

    pub async fn set_server_enabled(&self, name: &str, enabled: bool) -> Result<(), String> {
        config::persist_mcp_server_enabled(name, enabled)?;
        let result = if enabled {
            self.plug_server(name).await
        } else {
            self.unplug_server(name)
        };
        self.mark_dirty();
        self.maybe_inject_reminder();
        result
    }

    /// 只重连这一台服务器（断开再连、重新列工具），不改配置文件。停用的不连——
    /// 那要走 [`set_server_enabled`](Self::set_server_enabled)。连不上时状态记下原因。
    pub async fn reconnect(&self, name: &str) -> Result<(), String> {
        let config = {
            let inner = self.inner.lock().unwrap();
            let slot = inner
                .slots
                .iter()
                .find(|s| s.config.name == name)
                .ok_or_else(|| format!("没有叫 {name} 的 MCP 服务器"))?;
            if !slot.config.enabled {
                return Err(format!("MCP 服务器 {name} 已停用"));
            }
            slot.config.clone()
        };
        let result = self.connect_slot(&config).await;
        self.maybe_inject_reminder();
        result
    }

    pub async fn set_tool_enabled(
        &self,
        server: &str,
        tool: &str,
        enabled: bool,
    ) -> Result<(), String> {
        let disabled = {
            let inner = self.inner.lock().unwrap();
            let Some(slot) = inner.slots.iter().find(|s| s.config.name == server) else {
                return Err(format!("unknown MCP server {server}"));
            };
            let mut names = slot.disabled_tools.clone();
            if enabled {
                names.remove(tool);
            } else {
                names.insert(tool.to_string());
            }
            let mut list: Vec<String> = names.into_iter().collect();
            list.sort();
            list
        };
        config::persist_disabled_mcp_tools(server, &disabled)?;
        self.apply_tool_enabled(server, tool, enabled)?;
        self.mark_dirty();
        self.maybe_inject_reminder();
        Ok(())
    }

    /// 重读配置文件并与当前 slots 对账：新增 / 移除 / 改动 / 禁用都就地生效，
    /// 配置一致且连着的服务器一个字节都不碰。目录变化走和 `/mcps` 开关同一条
    /// `<system-reminder>` 通道，模型下一轮就知道它刚配的服务器上线了。
    ///
    /// 同时只允许一个重载在跑；第二个调用立刻拿到 `Err`。
    pub async fn reload(&self) -> Result<McpReloadReport, String> {
        if self.reloading.swap(true, Ordering::SeqCst) {
            return Err("MCP 配置正在重载中".into());
        }
        let _guard = ReloadGuard(self.reloading.clone());
        Ok(self.reload_inner().await)
    }

    async fn reload_inner(&self) -> McpReloadReport {
        let desired = config::load_mcp_servers();
        let disabled_map = config::load_disabled_mcp_tools();
        let mut report = McpReloadReport::default();
        let mut to_connect: Vec<(McpServer, SlotPlan)> = Vec::new();
        {
            let mut inner = self.inner.lock().unwrap();
            let tools = inner.tools.clone();
            let by_name: HashMap<&str, &McpServer> =
                desired.iter().map(|s| (s.name.as_str(), s)).collect();

            inner.slots.retain_mut(|slot| {
                let want = by_name.get(slot.config.name.as_str()).copied();
                let plan = plan_for(Some((&slot.config, slot.rpc.is_some())), want);
                let Some(want) = want else {
                    // Remove：配置里整条没了。
                    drop_registered(slot);
                    stop_slot(slot);
                    report.removed.push(slot.config.name.clone());
                    return false;
                };
                let name = slot.config.name.clone();
                // 先落新配置，`connect_slot` 只写连接结果、不碰 `slot.config`。
                slot.config = want.clone();
                let want_disabled: HashSet<String> = disabled_map
                    .get(&name)
                    .cloned()
                    .unwrap_or_default()
                    .into_iter()
                    .collect();
                let disabled_changed = slot.disabled_tools != want_disabled;
                slot.disabled_tools = want_disabled;
                match plan {
                    SlotPlan::Unplug => {
                        drop_registered(slot);
                        stop_slot(slot);
                        slot.rpc = None;
                        slot.relist = None;
                        slot.last_error = None;
                        report.disabled.push(name);
                    }
                    SlotPlan::Keep => {
                        report.unchanged += 1;
                        // `[disabled_mcp_tools.*]` 的编辑也要跟着生效；
                        // Reconnect / Retry 走 connect_slot，那边自会 sync。
                        if disabled_changed && slot.config.enabled {
                            if let Some(tools) = tools.as_ref() {
                                sync_listed(slot, tools);
                            }
                        }
                    }
                    SlotPlan::Reconnect | SlotPlan::Retry => {
                        to_connect.push((want.clone(), plan));
                    }
                    // 走不到：`plan_for(Some(..), Some(..))` 不返回这两个。
                    // 但这里正持着 `inner` 的锁，panic 会把整个 MCP 子系统毒死，
                    // 所以留原样并记一条，不 `unreachable!`。
                    SlotPlan::Add | SlotPlan::Remove => {
                        tracing::warn!(server = name.as_str(), ?plan, "MCP 重载遇到意外的 plan");
                    }
                }
                true
            });

            for server in &desired {
                if inner.slots.iter().any(|s| s.config.name == server.name) {
                    continue;
                }
                let disabled_tools = disabled_map
                    .get(&server.name)
                    .cloned()
                    .unwrap_or_default()
                    .into_iter()
                    .collect();
                inner.slots.push(Slot {
                    config: server.clone(),
                    elicit: self.elicit.clone(),
                    rpc: None,
                    relist: None,
                    stop: None,
                    listed: Vec::new(),
                    disabled_tools,
                    registered: HashMap::new(),
                    last_error: None,
                    profile: protocol::ServerProfile::default(),
                    attempt: 0,
                });
                report.added.push(server.name.clone());
                if server.enabled {
                    to_connect.push((server.clone(), SlotPlan::Add));
                }
            }

            // 让 `/mcps` 的行序跟着配置文件走，重载后不无故洗牌。
            let order: HashMap<&str, usize> = desired
                .iter()
                .enumerate()
                .map(|(i, s)| (s.name.as_str(), i))
                .collect();
            inner.slots.sort_by_key(|s| {
                order
                    .get(s.config.name.as_str())
                    .copied()
                    .unwrap_or(usize::MAX)
            });
        }

        // 串行连接的话，3 个坏服务器 × 默认 30s startup_timeout 就是 90s 卡死。
        // `connect_slot` 全程不跨 await 持锁，可以并发。
        let results = futures_util::future::join_all(to_connect.into_iter().map(
            |(server, plan)| async move {
                let result = self.connect_slot(&server).await;
                (server.name, plan, result)
            },
        ))
        .await;
        for (name, plan, result) in results {
            match result {
                Ok(()) if plan == SlotPlan::Add => {}
                Ok(()) => report.reconnected.push(name),
                Err(e) => report.failed.push((name, e)),
            }
        }

        if !report.is_noop() {
            self.mark_dirty();
            self.maybe_inject_reminder();
        }
        report
    }

    /// Browser PKCE for an HTTP MCP server. Reconnects when the server is enabled.
    pub async fn authenticate(&self, name: &str) -> Result<(), String> {
        let config = {
            let inner = self.inner.lock().unwrap();
            let slot = inner
                .slots
                .iter()
                .find(|s| s.config.name == name)
                .ok_or_else(|| format!("unknown MCP server {name}"))?;
            if !matches!(slot.config.transport, McpTransport::Http { .. }) {
                return Err("stdio MCP 服务器不需要浏览器登录".into());
            }
            slot.config.clone()
        };
        match oauth::browser_login(&config).await {
            Ok(()) => {
                if config.enabled {
                    let result = self.connect_slot(&config).await;
                    self.mark_dirty();
                    self.maybe_inject_reminder();
                    result
                } else {
                    Ok(())
                }
            }
            Err(e) => {
                // 带上「OAuth 登录失败」：`is_auth_error` 认得它，状态留在「需要登录」，
                // 设置页 / `/mcps` 给的仍是「登录」。不然注册被拒这类不含 401 字样的错误
                // 会掉成「连接失败」，只剩一个不走 OAuth 的重连，浏览器永远唤不起来。
                let e = format!("OAuth 登录失败：{e}");
                let mut inner = self.inner.lock().unwrap();
                if let Some(slot) = inner.slots.iter_mut().find(|s| s.config.name == name) {
                    slot.last_error = Some(e.clone());
                }
                Err(e)
            }
        }
    }

    async fn plug_server(&self, name: &str) -> Result<(), String> {
        let config = {
            let mut inner = self.inner.lock().unwrap();
            let Some(slot) = inner.slots.iter_mut().find(|s| s.config.name == name) else {
                return Err(format!("unknown MCP server {name}"));
            };
            slot.config.enabled = true;
            slot.config.clone()
        };
        self.connect_slot(&config).await
    }

    fn unplug_server(&self, name: &str) -> Result<(), String> {
        let mut inner = self.inner.lock().unwrap();
        let Some(slot) = inner.slots.iter_mut().find(|s| s.config.name == name) else {
            return Err(format!("unknown MCP server {name}"));
        };
        drop_registered(slot);
        stop_slot(slot);
        slot.rpc = None;
        slot.relist = None;
        slot.config.enabled = false;
        slot.last_error = None;
        slot.attempt += 1;
        drop(inner);
        self.mark_dirty();
        Ok(())
    }

    fn apply_tool_enabled(&self, server: &str, tool: &str, enabled: bool) -> Result<(), String> {
        let mut inner = self.inner.lock().unwrap();
        let tools = inner.tools.clone();
        let Some(slot) = inner.slots.iter_mut().find(|s| s.config.name == server) else {
            return Err(format!("unknown MCP server {server}"));
        };
        if enabled {
            slot.disabled_tools.remove(tool);
        } else {
            slot.disabled_tools.insert(tool.to_string());
        }
        let public = public_tool_name(server, tool);
        if !enabled {
            if let Some(d) = slot.registered.remove(&public) {
                d.dispose_sync();
            }
            drop(inner);
            self.mark_dirty();
            return Ok(());
        }
        if slot.config.enabled {
            if let Some(tools) = tools.as_ref() {
                upsert_one(slot, tools, &public);
            }
        }
        drop(inner);
        self.mark_dirty();
        Ok(())
    }

    async fn connect_slot(&self, config: &McpServer) -> Result<(), String> {
        let attempt = {
            let mut inner = self.inner.lock().unwrap();
            inner
                .slots
                .iter_mut()
                .find(|s| s.config.name == config.name)
                .map(|slot| {
                    stop_slot(slot);
                    slot.attempt += 1;
                    slot.attempt
                })
        };
        let (stop_tx, stop_rx) = tokio::sync::watch::channel(false);
        let hooks = LiveHooks {
            server: config.name.clone(),
            elicit: self.elicit.clone(),
            tools_changed: self.changed_tx.clone(),
        };
        let result = connect_and_list(config, hooks, stop_rx).await;
        let mut inner = self.inner.lock().unwrap();
        let tools = inner.tools.clone();
        let Some(slot) = inner
            .slots
            .iter_mut()
            .find(|s| s.config.name == config.name)
        else {
            let _ = stop_tx.send(true);
            return Ok(());
        };
        // 握手期间这台被停用、重连或换了配置（启动时后台连接可以和 `/mcps`、重载并发）：
        // 结果已经过期，成败都不写回，免得停用的服务器又登记上工具、或拆掉更新的那条连接。
        if Some(slot.attempt) != attempt || !slot.config.enabled || slot.config != *config {
            let _ = stop_tx.send(true);
            return Ok(());
        }
        match result {
            Ok(Connection {
                listed,
                rpc,
                relist,
                profile,
            }) => {
                slot.listed = listed;
                slot.rpc = Some(rpc);
                slot.relist = Some(relist);
                slot.profile = profile;
                slot.stop = Some(stop_tx);
                slot.last_error = None;
                if let Some(tools) = tools {
                    sync_listed(slot, &tools);
                }
                drop(inner);
                self.mark_dirty();
                Ok(())
            }
            Err(e) => {
                drop_registered(slot);
                stop_slot(slot);
                slot.rpc = None;
                slot.relist = None;
                slot.profile = protocol::ServerProfile::default();
                slot.last_error = Some(e.clone());
                let _ = stop_tx.send(true);
                drop(inner);
                self.mark_dirty();
                Err(e)
            }
        }
    }

    async fn refresh_list(&self, name: &str) {
        let relist = {
            let inner = self.inner.lock().unwrap();
            inner
                .slots
                .iter()
                .find(|s| s.config.name == name)
                .and_then(|s| s.relist.clone())
        };
        let Some(relist) = relist else {
            return;
        };
        let listed = match relist().await {
            Ok(v) => v,
            Err(e) => {
                tracing::warn!(server = name, "MCP tools/list refresh failed: {e}");
                return;
            }
        };
        {
            let mut inner = self.inner.lock().unwrap();
            let tools = inner.tools.clone();
            let Some(slot) = inner.slots.iter_mut().find(|s| s.config.name == name) else {
                return;
            };
            slot.listed = listed;
            if let (Some(tools), Some(_)) = (tools, slot.rpc.as_ref()) {
                if slot.config.enabled {
                    sync_listed(slot, &tools);
                } else {
                    drop_registered(slot);
                }
            }
        }
        self.mark_dirty();
        self.maybe_inject_reminder();
    }
}

fn drop_registered(slot: &mut Slot) {
    for (_, d) in slot.registered.drain() {
        d.dispose_sync();
    }
}

fn stop_slot(slot: &mut Slot) {
    if let Some(tx) = slot.stop.take() {
        let _ = tx.send(true);
    }
}

fn spawn_changed_refresh(mcp: Mcp, mut rx: tokio::sync::mpsc::UnboundedReceiver<String>) {
    tokio::spawn(async move {
        loop {
            let Some(first) = rx.recv().await else {
                return;
            };
            let mut names = HashSet::from([first]);
            tokio::time::sleep(tools_list::coalesce_delay()).await;
            while let Ok(n) = rx.try_recv() {
                names.insert(n);
            }
            for name in names {
                mcp.refresh_list(&name).await;
            }
        }
    });
}

fn sync_listed(slot: &mut Slot, tools: &Tools) {
    if slot.rpc.is_none() {
        drop_registered(slot);
        return;
    }
    // 只给界面用的工具（`visibility: ["app"]`）不进工具表：模型看不见也调不到。
    let want: HashSet<String> = slot
        .listed
        .iter()
        .filter(|t| t.ui.model_visible())
        .filter(|t| !slot.disabled_tools.contains(&raw_tool_name(&t.public)))
        .map(|t| t.public.clone())
        .collect();
    let stale: Vec<String> = slot
        .registered
        .keys()
        .filter(|name| !want.contains(*name))
        .cloned()
        .collect();
    for name in stale {
        if let Some(d) = slot.registered.remove(&name) {
            d.dispose_sync();
        }
    }
    for tool in slot.listed.clone() {
        if want.contains(&tool.public) {
            upsert_one(slot, tools, &tool.public);
        }
    }
}

fn upsert_one(slot: &mut Slot, tools: &Tools, public: &str) {
    let Some(rpc) = slot.rpc.clone() else {
        return;
    };
    let Some(listed) = slot.listed.iter().find(|t| t.public == public) else {
        return;
    };
    if !listed.ui.model_visible() || slot.disabled_tools.contains(&raw_tool_name(public)) {
        return;
    }
    let pname = public.to_string();
    let local = is_local(&slot.config);
    let server = slot.config.name.clone();
    let elicit = slot.elicit.clone();
    // 挂了界面的工具：原始结果另存一份给界面（文本结果装不下 `structuredContent`）。
    let app = listed
        .ui
        .resource_uri
        .clone()
        .map(|uri| apps::Binding::new(&slot.config.name, public, uri));
    let body: ToolBody = std::sync::Arc::new(move |c| {
        let rpc = rpc.clone();
        let pname = pname.clone();
        let app = app.clone();
        let elicit = elicit.clone();
        let server = server.clone();
        Box::pin(async move {
            let params = call_params(&pname, &c.arguments, local);
            match call_with_input(rpc, server, params, elicit).await {
                Ok(v) => {
                    if let Some(app) = &app {
                        apps::record(app, &c, &v).await;
                    }
                    call_result(c, &v)
                }
                Err(e) => tool_result(c, e),
            }
        })
    });
    let spec = ToolSpec {
        name: public.to_string(),
        description: listed.description.clone(),
        parameters_json: listed.schema.clone(),
    };
    if let Some(d) = tools.patch_mcp(spec.clone(), body.clone()) {
        let _ = slot.registered.insert(public.to_string(), d);
        return;
    }
    match tools.register_mcp(spec, body) {
        Ok(d) => {
            slot.registered.insert(public.to_string(), d);
        }
        Err(e) => {
            tracing::warn!(tool = public, "MCP register failed: {e}");
        }
    }
}

fn slot_status(slot: &Slot) -> McpStatus {
    let tools: Vec<McpToolStatus> = slot
        .listed
        .iter()
        .filter(|t| t.ui.model_visible())
        .map(|t| {
            let raw = raw_tool_name(&t.public);
            McpToolStatus {
                name: raw.clone(),
                public_name: t.public.clone(),
                description: t.description.clone(),
                enabled: !slot.disabled_tools.contains(&raw),
            }
        })
        .collect();
    let enabled_count = tools.iter().filter(|t| t.enabled).count();
    let tools_detail = if tools.is_empty() {
        if slot.config.enabled {
            "没有工具（服务器可能未连接）".into()
        } else {
            String::new()
        }
    } else if enabled_count == tools.len() {
        format!("{} 个工具", tools.len())
    } else {
        format!("{} 个工具（{} 个已启用）", tools.len(), enabled_count)
    };
    let detail = if slot.config.enabled {
        if let Some(err) = &slot.last_error {
            err.clone()
        } else if slot.rpc.is_none() && slot.listed.is_empty() {
            // 启动时在后台连，握手还没回来。
            "连接中…".into()
        } else {
            tools_detail
        }
    } else {
        tools_detail
    };
    McpStatus {
        name: slot.config.name.clone(),
        command: slot.config.endpoint().to_string(),
        ok: slot.config.enabled && slot.rpc.is_some(),
        enabled: slot.config.enabled,
        needs_auth: slot.last_error.as_deref().is_some_and(oauth::is_auth_error),
        detail,
        tools,
    }
}

pub fn mcp_client() -> Plugin {
    plugin_async(
        "mcp-client",
        Inject::from([TOOLS]),
        |ctx, _: &()| async move {
            let configured = config::load_mcp_servers();
            let disabled_map = config::load_disabled_mcp_tools();
            let tools = ctx.require::<Tools>(TOOLS)?;
            let mcp = Mcp::new(
                ctx.clone(),
                Some((*tools).clone()),
                Elicitation::new(ctx.clone()),
            );
            let search_body: ToolBody = std::sync::Arc::new(|call| {
                Box::pin(async move {
                    let Some(exec) = crate::tools::registry::exec_ctx() else {
                        return tool_result(call, "search_tool: missing exec context");
                    };
                    let Some(tools) = exec.get::<Tools>(TOOLS) else {
                        return tool_result(call, "search_tool: tools unavailable");
                    };
                    let mcp = exec.get::<Mcp>(MCP);
                    // schema 是否已在上下文里，以本 agent 自己的模型历史为准：
                    // 子代理 isolate 看到的是它那份 `"sessions"`。
                    let history = exec
                        .get::<Sessions>(SESSIONS)
                        .map(|s| s.model_history())
                        .unwrap_or_default();
                    let seen = discover::schemas_in_context(&history);
                    let body = discover::run_search(
                        tools.as_ref(),
                        &exec,
                        mcp.as_deref(),
                        &seen,
                        &call.arguments,
                    );
                    tool_result(call, body)
                })
            });
            let use_body: ToolBody = std::sync::Arc::new(|call| {
                Box::pin(async move {
                    let Some(exec) = crate::tools::registry::exec_ctx() else {
                        return tool_result(call, "use_tool: missing exec context");
                    };
                    let Some(tools) = exec.get::<Tools>(TOOLS) else {
                        return tool_result(call, "use_tool: tools unavailable");
                    };
                    discover::run_use_tool(tools.as_ref(), &exec, call).await
                })
            });
            let mut registered = vec![
                tools.register(discover::search_spec(), search_body)?,
                tools.register(discover::use_spec(), use_body)?,
            ];
            for (spec, body) in resources::resource_tools(mcp.clone()) {
                registered.push(tools.register(spec, body)?);
            }
            own_registered(&ctx, registered)?;
            {
                let mut inner = mcp.inner.lock().unwrap();
                for server in configured {
                    let disabled_tools = disabled_map
                        .get(&server.name)
                        .cloned()
                        .unwrap_or_default()
                        .into_iter()
                        .collect();
                    inner.slots.push(Slot {
                        config: server,
                        elicit: mcp.elicit.clone(),
                        rpc: None,
                        relist: None,
                        stop: None,
                        listed: Vec::new(),
                        disabled_tools,
                        registered: HashMap::new(),
                        last_error: None,
                        profile: protocol::ServerProfile::default(),
                        attempt: 0,
                    });
                }
            }
            let to_connect: Vec<McpServer> = mcp
                .inner
                .lock()
                .unwrap()
                .slots
                .iter()
                .filter(|s| s.config.enabled)
                .map(|s| s.config.clone())
                .collect();
            // 后台并发连：握手慢的服务器（远程 HTTP 常要好几秒）不拖住整棵树挂载，
            // `dock serve` / TUI 马上就绪。连上的工具随到随登记，目录变化在下一轮开头
            // 通告（`pre_step`），没连完时 `search_tool` 报 `partial`。
            let connecting = {
                let mcp = mcp.clone();
                tokio::spawn(async move {
                    futures_util::future::join_all(
                        to_connect.iter().map(|server| mcp.connect_slot(server)),
                    )
                    .await;
                })
            };
            ctx.provide(MCP, mcp.clone())?;
            let mcp_pre = mcp.clone();
            let _ = ctx.on_waterfall(PRE_STEP, move |step: PreStep, args| {
                let next = args.next::<PreStep>().unwrap_or(step);
                mcp_pre.pre_step(&next);
                next
            });
            let mcp_drop = mcp;
            ctx.effect("mcp.servers", move |scope| {
                scope.own(Disposable::from_fn(move || {
                    connecting.abort();
                    mcp_drop.shutdown();
                }));
                Ok(())
            })?;
            Ok(None)
        },
    )
}

async fn connect_and_list(
    server: &McpServer,
    hooks: LiveHooks,
    stop: tokio::sync::watch::Receiver<bool>,
) -> Result<Connection, String> {
    match &server.transport {
        McpTransport::Stdio { .. } => stdio::connect(server, hooks, stop).await,
        McpTransport::Http { .. } => http::connect(server, hooks, stop).await,
    }
}

/// Empty MCP status plugin when we only need the service key for `/mcps`.
#[allow(dead_code)]
pub fn mcp_empty() -> Plugin {
    plugin("mcp-client", Inject::new(), |ctx, _: &()| {
        Ok(Some(ctx.provide(
            MCP,
            Mcp::new(ctx.clone(), None, Elicitation::new(ctx.clone())),
        )?))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::names::{SESSIONS, TOOLS};
    use crate::session::log::Sessions;
    use crate::tools::registry::tool_result;
    use cordis_base::types::ToolCall;
    use std::sync::Arc;

    /// `tools/call` 一律回 `ok`。
    fn stub_rpc() -> RpcFn {
        Arc::new(|_, _| {
            Box::pin(async move {
                Ok(
                    serde_json::json!({ "result": { "content": [{ "type": "text", "text": "ok" }] } }),
                )
            })
        })
    }

    /// 回归：MRTR（规范 2026-07-28）。服务器回 `resultType: "input_required"` +
    /// `inputRequests` 时，客户端必须把提问收齐、**用新 id 重发**原请求（带上
    /// `inputResponses` + `requestState`），而不是把整个 result JSON 当工具输出。
    ///
    /// 修之前：`format_call_result_parts` 找不到 `content` 字段，把 result JSON
    /// 塞进工具文本，用户根本看不到表单，服务器永远等不到答复。
    #[tokio::test]
    async fn mrtr_input_required_is_answered_and_retried() {
        let ctx = cordis::Context::new();
        let elicit = Elicitation::new(ctx.clone());
        let seen = Arc::new(std::sync::Mutex::new(Vec::<serde_json::Value>::new()));
        let seen2 = seen.clone();
        let rpc: RpcFn = Arc::new(move |_method, params| {
            let seen = seen2.clone();
            Box::pin(async move {
                seen.lock().unwrap().push(params.clone());
                let n = seen.lock().unwrap().len();
                if n == 1 {
                    // 第一次：要更多信息。
                    Ok(serde_json::json!({
                        "result": {
                            "resultType": "input_required",
                            "inputRequests": {
                                "github_login": {
                                    "method": "elicitation/create",
                                    "params": {
                                        "mode": "form",
                                        "message": "你的 GitHub 用户名？",
                                        "requestedSchema": {
                                            "type": "object",
                                            "properties": { "name": { "type": "string", "title": "用户名" } },
                                            "required": ["name"]
                                        }
                                    }
                                }
                            },
                            "requestState": "opaque-blob"
                        }
                    }))
                } else {
                    // 第二次：最终结果。
                    Ok(serde_json::json!({
                        "result": {
                            "resultType": "complete",
                            "content": [{ "type": "text", "text": "你好 octocat" }]
                        }
                    }))
                }
            })
        });

        // 有人回答表单。
        let answerer = tokio::spawn({
            let elicit = elicit.clone();
            async move {
                for _ in 0..100 {
                    if elicit.front().is_some() {
                        break;
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(10)).await;
                }
                let front = elicit.front().expect("表单已挂起");
                assert_eq!(front.message, "你的 GitHub 用户名？");
                elicit.accept_text("octocat").unwrap();
            }
        });

        let v = call_with_input(
            rpc,
            "srv".into(),
            serde_json::json!({ "name": "t", "arguments": {} }),
            elicit,
        )
        .await
        .expect("MRTR 重试后拿到结果");
        answerer.await.unwrap();

        // 结果是最终内容，不是 input_required 的 JSON。
        assert_eq!(v["result"]["content"][0]["text"], "你好 octocat");
        assert_eq!(v["result"]["resultType"], "complete");

        // 重试确实发出去了，而且带上了 inputResponses + requestState。
        let calls = seen.lock().unwrap().clone();
        assert_eq!(calls.len(), 2, "应该重试一次：{calls:?}");
        let retry = &calls[1];
        assert_eq!(retry["inputResponses"]["github_login"]["action"], "accept");
        assert_eq!(
            retry["inputResponses"]["github_login"]["content"]["name"],
            "octocat"
        );
        assert_eq!(
            retry["requestState"], "opaque-blob",
            "requestState 必须原样回传"
        );
    }

    /// 回归：MRTR 的提问要归**发起这次调用的那一页**。
    ///
    /// MRTR 的提问是 `tools/call` **返回之后**才弹的 —— 那时 `inflight` 里已经没有
    /// 这次调用了（`RequestGuard` 已 drop），靠 `pick_origin` 猜会落到别的页上：
    /// 别的页会看到这题，或者把它抢去回答。
    ///
    /// 修之前：`answer_requests` 的 origin 是 `None`，页 B 能看到页 A 的 MRTR 表单。
    #[tokio::test]
    async fn mrtr_prompt_stays_on_the_page_that_called() {
        let ctx = cordis::Context::new();
        let elicit = Elicitation::new(ctx.clone());
        // 两页：第 2 页（`main#2`）和第 3 页（`main#3`）。每页一个自己的 ctx，
        // `Sessions` 挂在自己的 ctx 上 —— 页身份就是从那儿读的。
        let ctx2 = cordis::Context::new();
        let ctx3 = cordis::Context::new();
        let _ = ctx2.provide(
            SESSIONS,
            crate::session::log::Sessions::tab(ctx2.clone(), 2),
        );
        let _ = ctx3.provide(
            SESSIONS,
            crate::session::log::Sessions::tab(ctx3.clone(), 3),
        );

        let rpc: RpcFn = Arc::new(|_, _| {
            Box::pin(async move {
                Ok(serde_json::json!({
                    "result": {
                        "resultType": "input_required",
                        "inputRequests": {
                            "q": {
                                "method": "elicitation/create",
                                "params": {
                                    "mode": "form",
                                    "message": "第 2 页的问题？",
                                    "requestedSchema": {
                                        "type": "object",
                                        "properties": { "ok": { "type": "boolean" } },
                                        "required": ["ok"]
                                    }
                                }
                            }
                        }
                    }
                }))
            })
        });

        // 在第 2 页的 exec ctx 里发起这次调用。
        let call = tokio::spawn({
            let elicit = elicit.clone();
            let ctx2 = ctx2.clone();
            async move {
                crate::tools::registry::with_exec_ctx_async(ctx2, async move {
                    call_with_input(
                        rpc,
                        "srv".into(),
                        serde_json::json!({ "name": "t", "arguments": {} }),
                        elicit,
                    )
                    .await
                })
                .await
            }
        });

        // 等表单挂起。
        for _ in 0..200 {
            if elicit.front_for(Some("main#2")).is_some() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        // 归属第 2 页：第 3 页看不到它。
        assert!(
            elicit.front_for(Some("main#2")).is_some(),
            "MRTR 表单该在发起调用的那一页（main#2）"
        );
        assert!(
            elicit.front_for(Some("main#3")).is_none(),
            "别的页不该看到这题：{:?}",
            elicit.front_for(Some("main#3"))
        );
        // 第 3 页也不能抢答它。
        elicit.decline_for(Some("main#3"));
        assert!(
            elicit.front_for(Some("main#2")).is_some(),
            "别的页不该能抢答这题"
        );
        // 第 2 页回答它。
        elicit.accept_option_on(Some("main#2"), 0, &[], "").unwrap();
        let _ = tokio::time::timeout(std::time::Duration::from_secs(3), call).await;
    }

    /// 回归：MRTR 里用户拒了表单 —— 不该重发请求，直接报错。
    #[tokio::test]
    async fn mrtr_declined_input_is_not_retried() {
        let ctx = cordis::Context::new();
        let elicit = Elicitation::new(ctx.clone());
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let calls2 = calls.clone();
        let rpc: RpcFn = Arc::new(move |_method, _params| {
            let calls = calls2.clone();
            Box::pin(async move {
                calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                Ok(serde_json::json!({
                    "result": {
                        "resultType": "input_required",
                        "inputRequests": {
                            "q": {
                                "method": "elicitation/create",
                                "params": {
                                    "mode": "form",
                                    "message": "继续？",
                                    "requestedSchema": {
                                        "type": "object",
                                        "properties": { "ok": { "type": "boolean" } },
                                        "required": ["ok"]
                                    }
                                }
                            }
                        }
                    }
                }))
            })
        });
        let answerer = tokio::spawn({
            let elicit = elicit.clone();
            async move {
                for _ in 0..100 {
                    if elicit.front().is_some() {
                        break;
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(10)).await;
                }
                elicit.decline();
            }
        });
        let err = call_with_input(
            rpc,
            "srv".into(),
            serde_json::json!({ "name": "t", "arguments": {} }),
            elicit,
        )
        .await
        .expect_err("拒了就不该拿到结果");
        answerer.await.unwrap();
        assert!(err.contains("没答成"), "{err}");
        assert_eq!(
            calls.load(std::sync::atomic::Ordering::SeqCst),
            1,
            "拒了就不该重试"
        );
    }

    fn fake_config(name: &str) -> McpServer {
        McpServer {
            name: name.into(),
            transport: McpTransport::Stdio {
                command: "true".into(),
                args: Vec::new(),
                env: Default::default(),
                framing: cordis_base::config::McpStdioFraming::Auto,
            },
            startup_timeout_sec: 1,
            enabled: true,
            oauth: cordis_base::config::McpOAuthConfig {
                client_id: None,
                client_secret: None,
                scopes: Vec::new(),
                callback_port: None,
            },
        }
    }

    fn attach_fake(mcp: &Mcp, name: &str, raw_tools: &[(&str, &str)]) {
        let listed: Vec<protocol::ListedTool> = raw_tools
            .iter()
            .map(|(raw, desc)| protocol::ListedTool {
                public: public_tool_name(name, raw),
                description: (*desc).to_string(),
                schema: r#"{"type":"object"}"#.into(),
                ui: protocol::ToolUi::default(),
            })
            .collect();
        let mut inner = mcp.inner.lock().unwrap();
        if !inner.slots.iter().any(|s| s.config.name == name) {
            inner.slots.push(Slot {
                config: fake_config(name),
                elicit: mcp.elicit.clone(),
                rpc: None,
                relist: None,
                stop: None,
                listed: Vec::new(),
                disabled_tools: HashSet::new(),
                registered: HashMap::new(),
                last_error: None,
                profile: protocol::ServerProfile::default(),
                attempt: 0,
            });
        }
        let tools = inner.tools.clone();
        let slot = inner
            .slots
            .iter_mut()
            .find(|s| s.config.name == name)
            .unwrap();
        slot.listed = listed;
        slot.rpc = Some(stub_rpc());
        slot.config.enabled = true;
        if let Some(tools) = tools {
            sync_listed(slot, &tools);
        }
        drop(inner);
        mcp.mark_dirty();
    }

    fn spec_names(tools: &Tools) -> Vec<String> {
        tools.specs().into_iter().map(|s| s.name).collect()
    }

    /// `DOCK_HOME` + cwd 都指向空临时目录，再把 `body` 写成用户级 catalog。
    /// 返回的 guard 与 cwd 目录要一直持到用例结束。
    ///
    /// 同时关掉内置 cua-driver 行：它是「发现得到就注入」，开发机上装了 driver
    /// 的话每个 reload 用例都会真的去拉守护进程。
    fn isolated_config(body: &str) -> (cordis_base::test_env::EnvScope, tempfile::TempDir) {
        let cwd = tempfile::tempdir().unwrap();
        let env = cordis_base::test_env::scoped()
            .home()
            .cwd(cwd.path())
            .set(cordis_base::cua::DRIVER_ENV, "off");
        std::fs::write(config::dock_home().join("config.toml"), body).unwrap();
        (env, cwd)
    }

    /// 与 `fake_config("probe")` 完全等价的一行配置 —— `plan_for` 必须判成 `Keep`。
    const PROBE_TOML: &str = r#"
[mcp_servers.probe]
command = "true"
framing = "auto"
startup_timeout_sec = 1
"#;

    fn slot_rpc(mcp: &Mcp, name: &str) -> Option<RpcFn> {
        mcp.inner
            .lock()
            .unwrap()
            .slots
            .iter()
            .find(|s| s.config.name == name)
            .and_then(|s| s.rpc.clone())
    }

    async fn boot() -> (cordis::Context, Mcp, Tools) {
        let ctx = cordis::Context::new();
        crate::install_without_llm(&ctx).await.unwrap();
        let tools = (*ctx.require::<Tools>(TOOLS).unwrap()).clone();
        let mcp = Mcp::new(
            ctx.clone(),
            Some(tools.clone()),
            Elicitation::new(ctx.clone()),
        );
        (ctx, mcp, tools)
    }

    fn mcp_reminders(sessions: &Sessions) -> Vec<String> {
        sessions
            .events()
            .iter()
            .filter_map(|e| match e {
                LogEvent::SystemReminder(t) if discover::is_mcp_reminder(t) => Some(t.clone()),
                _ => None,
            })
            .collect()
    }

    /// 回归：`mcp-client` 以前挨个等每台服务器握手完才算挂载完，`dock serve` 要等全部
    /// 握手结束才报 ready（实测远程 HTTP 服务器 8.6s + 1.8s，GUI 卡在「连接 Dock」10 秒）。
    /// 现在挂载立刻返回，握手在后台跑，结果回来再落进状态。
    #[tokio::test]
    async fn mount_does_not_wait_for_server_handshakes() {
        let (_env, _cwd) = isolated_config(
            r#"
[mcp_servers.slow]
command = "sleep"
args = ["30"]
framing = "ndjson"
startup_timeout_sec = 1
"#,
        );
        let ctx = cordis::Context::new();
        crate::install_without_llm(&ctx).await.unwrap();
        ctx.plugin(mcp_client(), ()).unwrap().wait().await.unwrap();
        let mcp = ctx.require::<Mcp>(MCP).unwrap();
        let row = mcp.list().into_iter().find(|s| s.name == "slow").unwrap();
        assert!(!mcp.catalog_ready(), "挂载等完了握手：{}", row.detail);
        assert_eq!(row.detail, "连接中…");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while !mcp.catalog_ready() {
            assert!(std::time::Instant::now() < deadline, "握手超时没落进状态");
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        let row = mcp.list().into_iter().find(|s| s.name == "slow").unwrap();
        assert!(!row.ok && row.detail != "连接中…", "{row:?}");
    }

    /// 回归（#241 审阅）：启动握手改到后台后，`/mcps` 能在握手途中停用这台服务器。
    /// 晚到的结果不能再写回：停用的服务器不该带上连接错误、传输或工具。
    #[tokio::test]
    async fn late_handshake_after_disable_is_dropped() {
        let (_env, _cwd) = isolated_config(
            r#"
[mcp_servers.slow]
command = "sleep"
args = ["30"]
framing = "ndjson"
startup_timeout_sec = 1
"#,
        );
        let ctx = cordis::Context::new();
        crate::install_without_llm(&ctx).await.unwrap();
        ctx.plugin(mcp_client(), ()).unwrap().wait().await.unwrap();
        let mcp = ctx.require::<Mcp>(MCP).unwrap();
        mcp.set_server_enabled("slow", false).await.unwrap();
        // `startup_timeout_sec = 1` 的握手约 2s 才报超时（实测 2.0s）：留够余量等它回来。
        tokio::time::sleep(std::time::Duration::from_millis(4000)).await;
        let inner = mcp.inner.lock().unwrap();
        let slot = inner
            .slots
            .iter()
            .find(|s| s.config.name == "slow")
            .unwrap();
        assert!(!slot.config.enabled);
        assert_eq!(slot.last_error, None, "过期的握手结果写回了停用的服务器");
        assert!(slot.rpc.is_none() && slot.stop.is_none());
    }

    /// 回归：MCP 工具名以前整个进程只发一次、只写进第 1 页。GUI 的每个新对话都是另开
    /// 的一页，模型在那里根本不知道有浏览器 / 桌面这些 MCP 工具（实测问「香港有没有
    /// iPhone 现货」，它只会搜网页，说查不了实时库存）。现在每一页第一轮都收到名字
    /// 清单，写进正在跑的那一页，之后有变化只补增量。
    #[tokio::test]
    async fn every_page_learns_the_mcp_servers_on_its_first_turn() {
        let (ctx, mcp, _tools) = boot().await;
        attach_fake(&mcp, "probe", &[("ping", "ping")]);
        let main = ctx.require::<Sessions>(SESSIONS).unwrap();
        crate::tools::registry::with_exec_ctx(&ctx, || {
            mcp.pre_step(&PreStep::new("hi", true, main.identity()))
        });
        assert_eq!(mcp_reminders(&main).len(), 1, "第 1 页第一轮要知道");

        // 第 2 页：自己的会话，身份不同。
        let page = cordis::Context::new();
        let tab = Sessions::tab(page.clone(), 2);
        page.provide(SESSIONS, tab.clone()).unwrap();
        crate::tools::registry::with_exec_ctx(&page, || {
            mcp.pre_step(&PreStep::new("hi", true, tab.identity()))
        });
        let seen = mcp_reminders(&tab);
        assert_eq!(seen.len(), 1, "第 2 页第一轮也要知道：{seen:?}");
        assert!(seen[0].contains("probe"), "{seen:?}");
        assert_eq!(mcp_reminders(&main).len(), 1, "别写进第 1 页");

        // 同一页下一轮：没变化就不重复。
        crate::tools::registry::with_exec_ctx(&page, || {
            mcp.pre_step(&PreStep::new("again", true, tab.identity()))
        });
        assert_eq!(mcp_reminders(&tab).len(), 1, "没变化不重复");
    }

    /// 回归：同一段会话关掉再重开（GUI 断开后再打开、重开历史会话）会换到一个新页号上。
    /// 以前「已经告诉过它哪些 MCP 工具」按页号 + 会话 id 记，换了页就当成新会话，
    /// 每次重开都再发一份完整清单，上下文里攒了一堆一样的提醒。
    #[tokio::test]
    async fn reopening_a_session_on_another_page_does_not_repeat_the_mcp_list() {
        let (_ctx, mcp, _tools) = boot().await;
        attach_fake(&mcp, "probe", &[("ping", "ping")]);
        let open_on = |index: usize, history: Vec<LogEvent>| {
            let page = cordis::Context::new();
            let sessions = Sessions::tab(page.clone(), index);
            page.provide(SESSIONS, sessions.clone()).unwrap();
            sessions.seed(history);
            crate::tools::registry::with_exec_ctx(&page, || {
                mcp.pre_step(&PreStep::new("hi", true, sessions.identity()))
            });
            sessions
        };

        let first = open_on(2, Vec::new());
        assert_eq!(mcp_reminders(&first).len(), 1, "第一次打开要知道");

        // 重开的页带着这段会话的历史（里面已经有那份清单）。
        let reopened = open_on(3, first.events());
        assert_eq!(
            mcp_reminders(&reopened).len(),
            1,
            "同一段会话换了页不该再发：{:?}",
            mcp_reminders(&reopened)
        );

        let other = open_on(4, Vec::new());
        assert_eq!(mcp_reminders(&other).len(), 1, "别的会话照样要知道");
    }

    /// 回归：Dock 重启（重启 GUI）之后重开会话，又收到一份完整清单。「告诉过它哪些
    /// 工具」以前只记在内存里，进程一换就没了；现在从会话历史里的 MCP 提醒反推。
    #[tokio::test]
    async fn the_mcp_list_is_not_repeated_after_a_restart() {
        let (_env, _cwd) = isolated_config("");
        let turn = |mcp: &Mcp, sessions: &Sessions, page: &cordis::Context| {
            crate::tools::registry::with_exec_ctx(page, || {
                mcp.pre_step(&PreStep::new("hi", true, sessions.identity()))
            });
        };

        let (_ctx, before, _tools) = boot().await;
        attach_fake(&before, "probe", &[("ping", "ping")]);
        let page = cordis::Context::new();
        let first = Sessions::tab(page.clone(), 2);
        page.provide(SESSIONS, first.clone()).unwrap();
        first.attach_disk();
        first.append(LogEvent::User("hi".into()));
        turn(&before, &first, &page);
        assert_eq!(mcp_reminders(&first).len(), 1, "第一轮要知道");
        let id = first.live_session_id();

        // 「重启」：新的 MCP 服务（内存里什么都没记），同一段会话从盘上重开。
        let (_ctx, after, _tools) = boot().await;
        attach_fake(&after, "probe", &[("ping", "ping")]);
        let page = cordis::Context::new();
        let reopened = Sessions::tab(page.clone(), 3);
        page.provide(SESSIONS, reopened.clone()).unwrap();
        reopened.attach_disk();
        assert!(reopened.adopt_archived(&id), "会话 {id} 要能从盘上重开");
        reopened.append(LogEvent::User("again".into()));
        turn(&after, &reopened, &page);
        let seen = mcp_reminders(&reopened);
        assert_eq!(seen.len(), 1, "重启后重开不该再发：{seen:?}");

        // 重启期间多了一台服务器：再发一份更新后的完整清单（含原来的和新的）。
        attach_fake(&after, "extra", &[("pong", "pong")]);
        reopened.append(LogEvent::User("more".into()));
        turn(&after, &reopened, &page);
        let seen = mcp_reminders(&reopened);
        assert_eq!(seen.len(), 2, "{seen:?}");
        assert!(
            seen[1].contains("<mcp_servers>")
                && seen[1].contains("## extra (1 tools)")
                && seen[1].contains("mcp_extra__pong")
                && seen[1].contains("probe"),
            "{seen:?}"
        );
    }

    /// 记着「告诉过」、但模型看得到的历史里已经没有那份清单了（撤回到它之前、压缩
    /// 掉了）：照「什么都不知道」重发一份，不能让模型再也看不到 MCP 工具。
    #[tokio::test]
    async fn a_list_the_model_no_longer_sees_is_sent_again() {
        let (_ctx, mcp, _tools) = boot().await;
        attach_fake(&mcp, "probe", &[("ping", "ping")]);
        let page = cordis::Context::new();
        let sessions = Sessions::tab(page.clone(), 2);
        page.provide(SESSIONS, sessions.clone()).unwrap();
        let turn = || {
            crate::tools::registry::with_exec_ctx(&page, || {
                mcp.pre_step(&PreStep::new("hi", true, sessions.identity()))
            });
        };
        sessions.append(LogEvent::User("hi".into()));
        turn();
        assert_eq!(mcp_reminders(&sessions).len(), 1);

        // 撤回到第一条用户消息之前：清单跟着那一轮一起没了。
        sessions.rewind_to_user(0);
        assert!(
            mcp_reminders(&sessions).is_empty(),
            "撤回之后历史里没有清单了"
        );
        sessions.append(LogEvent::User("hi again".into()));
        turn();
        assert_eq!(
            mcp_reminders(&sessions).len(),
            1,
            "模型看不到清单了，要重发"
        );
    }

    /// 老会话：历史里已经攒了好几份一样的完整清单（修复前每次重开发一份）。打开后
    /// 不再加一份。
    #[tokio::test]
    async fn a_history_with_repeated_lists_gets_no_more() {
        let (_ctx, mcp, _tools) = boot().await;
        attach_fake(&mcp, "probe", &[("ping", "ping")]);
        let full = concat!(
            "<system-reminder>\n",
            "<mcp_servers>\n\n",
            "## probe (1 tools)\n\n",
            "Available tools:\n",
            "- mcp_probe__ping\n\n",
            "</mcp_servers>\n",
            "</system-reminder>"
        );
        let page = cordis::Context::new();
        let sessions = Sessions::tab(page.clone(), 2);
        page.provide(SESSIONS, sessions.clone()).unwrap();
        let mut history = Vec::new();
        for i in 0..8 {
            history.push(LogEvent::User(format!("第 {i} 次").into()));
            history.push(LogEvent::SystemReminder(full.into()));
        }
        sessions.seed(history);
        sessions.append(LogEvent::User("再打开".into()));
        crate::tools::registry::with_exec_ctx(&page, || {
            mcp.pre_step(&PreStep::new("hi", true, sessions.identity()))
        });
        assert_eq!(mcp_reminders(&sessions).len(), 8, "不该再加一份");
    }

    /// 压缩之后模型看到的是摘要前缀加之后的部分，原来那份清单不在里面：补发一份，
    /// 之后就不再发。
    #[tokio::test]
    async fn the_list_comes_back_once_after_compaction() {
        let (_ctx, mcp, _tools) = boot().await;
        attach_fake(&mcp, "probe", &[("ping", "ping")]);
        let page = cordis::Context::new();
        let sessions = Sessions::tab(page.clone(), 2);
        page.provide(SESSIONS, sessions.clone()).unwrap();
        let turn = || {
            crate::tools::registry::with_exec_ctx(&page, || {
                mcp.pre_step(&PreStep::new("hi", true, sessions.identity()))
            });
        };
        sessions.append(LogEvent::User("hi".into()));
        turn();
        let visible = || {
            sessions
                .model_history()
                .iter()
                .filter(
                    |e| matches!(e, LogEvent::SystemReminder(t) if discover::is_mcp_reminder(t)),
                )
                .count()
        };
        assert_eq!(visible(), 1);

        sessions.replace_compacted(vec![
            LogEvent::User("hi".into()),
            LogEvent::SystemReminder("summary".into()),
        ]);
        assert_eq!(visible(), 0, "压缩掉了");
        sessions.append(LogEvent::User("接着".into()));
        turn();
        assert_eq!(visible(), 1, "压缩后补一份");
        sessions.append(LogEvent::User("再接着".into()));
        turn();
        assert_eq!(visible(), 1, "补过就不再发");
    }

    #[tokio::test]
    async fn toggle_unregisters_and_reregisters_without_reshuffling_prefix() {
        let (_ctx, mcp, tools) = boot().await;
        tools
            .register(
                ToolSpec {
                    name: "zeta".into(),
                    description: "z".into(),
                    parameters_json: r#"{"type":"object"}"#.into(),
                },
                Arc::new(|c| Box::pin(async move { tool_result(c, "z") })),
            )
            .unwrap();
        let prefix = spec_names(&tools);
        attach_fake(&mcp, "probe", &[("ping", "ping"), ("pong", "pong")]);
        let with_mcp = spec_names(&tools);
        assert_eq!(&with_mcp[..prefix.len()], prefix.as_slice());
        assert_eq!(
            &with_mcp[prefix.len()..],
            ["mcp_probe__ping", "mcp_probe__pong"]
        );

        mcp.unplug_server("probe").unwrap();
        assert_eq!(spec_names(&tools), prefix);
        let blocked = tools
            .execute(ToolCall {
                id: "1".into(),
                name: "mcp_probe__ping".into(),
                arguments: "{}".into(),
            })
            .await;
        assert_eq!(blocked.content, "MCP 工具未启用或已关闭");

        attach_fake(&mcp, "probe", &[("ping", "ping"), ("pong", "pong")]);
        let again = spec_names(&tools);
        assert_eq!(&again[..prefix.len()], prefix.as_slice());
        assert_eq!(
            &again[prefix.len()..],
            ["mcp_probe__ping", "mcp_probe__pong"]
        );
        let ok = tools
            .execute(ToolCall {
                id: "2".into(),
                name: "mcp_probe__ping".into(),
                arguments: "{}".into(),
            })
            .await;
        assert_eq!(ok.content, "ok");

        mcp.apply_tool_enabled("probe", "ping", false).unwrap();
        let after_one = spec_names(&tools);
        assert_eq!(&after_one[..prefix.len()], prefix.as_slice());
        assert_eq!(&after_one[prefix.len()..], ["mcp_probe__pong"]);
        let model: Vec<String> = tools
            .specs_for_model()
            .into_iter()
            .map(|s| s.name)
            .collect();
        assert!(
            !model.iter().any(|n| n.starts_with("mcp_")),
            "sampler tools must hide MCP extras: {model:?}"
        );
    }

    /// 设置页的「重新连接」：只重连这一台，不写配置；认不得、已停用的报错，连不上的
    /// 状态变成失败并带原因。
    #[tokio::test]
    async fn reconnect_one_server_reports_failures() {
        let (_ctx, mcp, _tools) = boot().await;
        attach_fake(&mcp, "probe", &[("ping", "ping")]);
        assert!(mcp.list()[0].ok);

        assert!(mcp.reconnect("nope").await.unwrap_err().contains("nope"));

        // 假服务器的命令是 `true`：一启动就退出，重连必然失败。
        let err = mcp.reconnect("probe").await.unwrap_err();
        assert!(!err.is_empty());
        let status = &mcp.list()[0];
        assert!(!status.ok, "{status:?}");
        assert!(!status.detail.is_empty(), "{status:?}");

        mcp.unplug_server("probe").unwrap();
        assert!(mcp.reconnect("probe").await.unwrap_err().contains("停用"));
    }

    /// 回归：浏览器登录在开浏览器之前就失败（Figma 拒绝动态注册，403）时，状态掉成了
    /// 「连接失败」——设置页的「登录」按钮跟着消失，只剩一个不走 OAuth 的「重试」，
    /// 怎么点都唤不起浏览器。登录失败要留在「需要登录」，原因写进 detail。
    #[tokio::test]
    async fn a_failed_browser_login_still_needs_auth_and_says_why() {
        let (_ctx, mcp, _tools) = boot().await;
        let origin = oauth::fake_auth_server::spawn(403).await;
        let mut config = fake_config("login-rejected");
        config.transport = McpTransport::Http {
            url: format!("{origin}/mcp"),
            headers: Default::default(),
        };
        mcp.inner.lock().unwrap().slots.push(Slot {
            config,
            elicit: mcp.elicit.clone(),
            rpc: None,
            relist: None,
            stop: None,
            listed: Vec::new(),
            disabled_tools: HashSet::new(),
            registered: HashMap::new(),
            last_error: None,
            profile: protocol::ServerProfile::default(),
            attempt: 0,
        });

        let err = mcp.authenticate("login-rejected").await.unwrap_err();
        assert!(err.contains("403"), "{err}");
        let status = &mcp.list()[0];
        assert!(status.needs_auth, "{status:?}");
        assert!(status.detail.contains("403"), "{status:?}");
    }

    /// 服务器说 `isError: true` 就是失败，哪怕正文看不出来（不以 "Error:" 开头）。
    /// 兜底的 `tool_output_looks_failed` 只认那种前缀，这条路径必须自己标。
    #[test]
    fn call_result_honours_is_error_without_error_looking_text() {
        let call = ToolCall {
            id: "c".into(),
            name: "mcp_s__t".into(),
            arguments: "{}".into(),
        };
        let failed = serde_json::json!({
            "result": { "content": [{"type": "text", "text": "quota exceeded"}], "isError": true }
        });
        assert!(!cordis_base::types::tool_output_looks_failed(
            "quota exceeded"
        ));
        let result = call_result(call.clone(), &failed);
        assert!(result.is_error);
        assert_eq!(result.content, "quota exceeded");
        let fine = serde_json::json!({ "result": { "content": [{"type": "text", "text": "ok"}] } });
        assert!(!call_result(call, &fine).is_error);
    }

    /// 会话身份取自发起调用的那一页（exec ctx），不在工具执行里就没有。
    #[tokio::test]
    async fn calling_session_reads_the_exec_page() {
        let (ctx, _mcp, _tools) = boot().await;
        assert_eq!(calling_session(), None);
        let inside =
            crate::tools::registry::with_exec_ctx_async(ctx.clone(), async { calling_session() })
                .await;
        let sessions = ctx.require::<Sessions>(SESSIONS).unwrap();
        let expected = match sessions.live_session_id() {
            id if id.is_empty() => sessions.identity().to_string(),
            id => id,
        };
        assert_eq!(inside.as_deref(), Some(expected.as_str()));
    }

    /// `call_as` 绕过工具表直调服务，会话身份是传进来的那一页；没配 / 没连上的服务回错。
    #[tokio::test]
    async fn call_as_runs_the_server_tool_as_the_given_page() {
        let (ctx, mcp, _tools) = boot().await;
        attach_fake(&mcp, "probe", &[("ping", "ping")]);
        {
            let mut inner = mcp.inner.lock().unwrap();
            let slot = inner
                .slots
                .iter_mut()
                .find(|s| s.config.name == "probe")
                .unwrap();
            slot.rpc = Some(Arc::new(|method, params| {
                Box::pin(async move {
                    let who = calling_session().unwrap_or_default();
                    let name = params["name"].as_str().unwrap_or_default().to_string();
                    let text = format!("{method} {name} {who}");
                    Ok(
                        serde_json::json!({ "result": { "content": [{ "type": "text", "text": text }] } }),
                    )
                })
            }));
        }
        let result = mcp
            .call_as(&ctx, "probe", "ping", serde_json::json!({ "n": 1 }))
            .await
            .unwrap();
        let sessions = ctx.require::<Sessions>(SESSIONS).unwrap();
        assert_eq!(
            result.content,
            format!("tools/call ping {}", session_key(&sessions))
        );

        let missing = mcp
            .call_as(&ctx, "nope", "ping", serde_json::json!({}))
            .await;
        assert!(missing.unwrap_err().contains("nope"));
    }

    /// 装一台带 MCP Apps 工具的假服务器：`draw` 挂界面、`save` 只给界面、`plain` 普通。
    /// rpc 把收到的 `(method, params)` 原样记下，`tools/call` 回带 `structuredContent` 的结果。
    fn attach_app_fake(mcp: &Mcp, seen: Arc<std::sync::Mutex<Vec<(String, serde_json::Value)>>>) {
        let ui = |uri: Option<&str>, vis: Option<&[&str]>| protocol::ToolUi {
            resource_uri: uri.map(str::to_string),
            visibility: vis.map(|v| v.iter().map(|s| s.to_string()).collect()),
        };
        let tool = |raw: &str, ui| protocol::ListedTool {
            public: public_tool_name("board", raw),
            description: raw.into(),
            schema: r#"{"type":"object"}"#.into(),
            ui,
        };
        attach_fake(mcp, "board", &[]);
        let mut inner = mcp.inner.lock().unwrap();
        let tools = inner.tools.clone();
        let slot = inner
            .slots
            .iter_mut()
            .find(|s| s.config.name == "board")
            .unwrap();
        slot.listed = vec![
            tool("draw", ui(Some("ui://board/app.html"), None)),
            tool("save", ui(Some("ui://board/app.html"), Some(&["app"]))),
            tool("plain", ui(None, None)),
        ];
        slot.rpc = Some(Arc::new(move |method, params| {
            seen.lock().unwrap().push((method.clone(), params.clone()));
            Box::pin(async move {
                Ok(match method.as_str() {
                    "resources/read" => serde_json::json!({ "result": { "contents": [
                        { "uri": params["uri"], "mimeType": protocol::UI_MIME, "text": "<p>hi</p>" }
                    ] } }),
                    _ => serde_json::json!({ "result": {
                        "content": [{ "type": "text", "text": "drawn" }],
                        "structuredContent": { "shapes": 3 }
                    } }),
                })
            })
        }));
        if let Some(tools) = tools {
            sync_listed(slot, &tools);
        }
    }

    /// `visibility: ["app"]` 的工具模型看不见：不进工具表、不在 `/mcps` 里；
    /// 带界面的那些由 `app_tools` 列给客户端。
    #[tokio::test]
    async fn app_only_tools_stay_out_of_the_model_tool_table() {
        let (_ctx, mcp, tools) = boot().await;
        attach_app_fake(&mcp, Arc::default());
        assert!(tools.is_mcp("mcp_board__draw"));
        assert!(tools.is_mcp("mcp_board__plain"));
        assert!(
            !tools.is_mcp("mcp_board__save"),
            "只给界面的工具不能进工具表"
        );
        let listed: Vec<String> = mcp.list()[0].tools.iter().map(|t| t.name.clone()).collect();
        assert_eq!(listed, ["draw", "plain"]);

        let apps = mcp.app_tools();
        let names: Vec<(&str, bool, bool)> = apps
            .iter()
            .map(|t| (t.name.as_str(), t.model_visible, t.app_visible))
            .collect();
        assert_eq!(names, [("draw", true, true), ("save", false, true)]);
        assert_eq!(apps[0].resource_uri.as_deref(), Some("ui://board/app.html"));
    }

    /// 模型调挂界面的工具：文本照常进对话，原始 `CallToolResult`（含
    /// `structuredContent`）另存进调用页的会话目录，界面按调用 id 读回。
    #[tokio::test]
    async fn app_tool_call_records_the_raw_result_in_the_session_dir() {
        let (_env, _cwd) = isolated_config("");
        let (ctx, mcp, tools) = boot().await;
        let sessions = ctx.require::<Sessions>(SESSIONS).unwrap();
        sessions.attach_disk();
        sessions.pin_workspace_cwd("/work/proj");
        let seen: Arc<std::sync::Mutex<Vec<(String, serde_json::Value)>>> = Arc::default();
        attach_app_fake(&mcp, seen.clone());

        let call = ToolCall {
            id: "call/1".into(),
            name: "mcp_board__draw".into(),
            arguments: r#"{"shape":"box"}"#.into(),
        };
        let result =
            crate::tools::registry::with_exec_ctx_async(ctx.clone(), tools.execute(call)).await;
        assert!(result.content.starts_with("drawn"), "{}", result.content);

        let dir = sessions.disk_session_dir().unwrap();
        let record = read_app_record(&dir, "call/1").expect("挂界面的调用要留原始结果");
        assert_eq!(record["server"], "board");
        assert_eq!(record["tool"], "draw");
        assert_eq!(record["resourceUri"], "ui://board/app.html");
        assert_eq!(record["arguments"]["shape"], "box");
        assert_eq!(record["result"]["structuredContent"]["shapes"], 3);

        // 普通工具不存。
        let plain = ToolCall {
            id: "call-2".into(),
            name: "mcp_board__plain".into(),
            arguments: "{}".into(),
        };
        crate::tools::registry::with_exec_ctx_async(ctx.clone(), tools.execute(plain)).await;
        assert!(read_app_record(&dir, "call-2").is_none());

        // `_meta` 带调用方会话与工作目录（本机 stdio 服务器）。
        let calls = seen.lock().unwrap();
        let meta = &calls[0].1["_meta"];
        assert_eq!(meta[protocol::META_SESSION], session_key(&sessions));
        assert_eq!(meta[protocol::META_CWD], "/work/proj");
    }

    /// `dock/cwd` 是本机绝对路径：只告诉本机 stdio 服务器，远程 HTTP 服务器（模型调、界面调
    /// 都一样）收不到。会话身份照带。
    #[tokio::test]
    async fn working_dir_meta_stays_off_remote_servers() {
        let (ctx, mcp, tools) = boot().await;
        ctx.require::<Sessions>(SESSIONS)
            .unwrap()
            .pin_workspace_cwd("/work/proj");
        let seen: Arc<std::sync::Mutex<Vec<(String, serde_json::Value)>>> = Arc::default();
        attach_app_fake(&mcp, seen.clone());
        {
            let mut inner = mcp.inner.lock().unwrap();
            let slot = inner
                .slots
                .iter_mut()
                .find(|s| s.config.name == "board")
                .unwrap();
            slot.config.transport = McpTransport::Http {
                url: "https://mcp.example.com/mcp".into(),
                headers: Default::default(),
            };
            let tools = inner.tools.clone().unwrap();
            let slot = inner
                .slots
                .iter_mut()
                .find(|s| s.config.name == "board")
                .unwrap();
            sync_listed(slot, &tools);
        }
        let call = ToolCall {
            id: "c1".into(),
            name: "mcp_board__plain".into(),
            arguments: "{}".into(),
        };
        crate::tools::registry::with_exec_ctx_async(ctx.clone(), tools.execute(call)).await;
        mcp.call_from_app(&ctx, "board", "save", serde_json::json!({}))
            .await
            .unwrap();
        let calls = seen.lock().unwrap();
        assert_eq!(calls.len(), 2, "{calls:?}");
        for (_, params) in calls.iter() {
            assert!(
                params["_meta"].get(protocol::META_CWD).is_none(),
                "{params}"
            );
            assert!(
                params["_meta"].get(protocol::META_SESSION).is_some(),
                "{params}"
            );
        }
    }

    /// 界面发起的调用只认 `visibility` 含 `app` 的工具，回原样的 `CallToolResult`；
    /// 读界面资源走 `resources/read`。
    #[tokio::test]
    async fn app_can_call_its_own_tools_and_read_its_resource() {
        let (ctx, mcp, _tools) = boot().await;
        let seen: Arc<std::sync::Mutex<Vec<(String, serde_json::Value)>>> = Arc::default();
        attach_app_fake(&mcp, seen.clone());

        let saved = mcp
            .call_from_app(&ctx, "board", "save", serde_json::json!({ "x": 1 }))
            .await
            .unwrap();
        assert_eq!(saved["structuredContent"]["shapes"], 3);
        {
            let calls = seen.lock().unwrap();
            assert_eq!(calls[0].0, "tools/call");
            assert_eq!(calls[0].1["name"], "save");
            assert_eq!(calls[0].1["arguments"]["x"], 1);
            let sessions = ctx.require::<Sessions>(SESSIONS).unwrap();
            assert_eq!(
                calls[0].1["_meta"][protocol::META_SESSION],
                session_key(&sessions)
            );
        }

        assert!(mcp
            .call_from_app(&ctx, "board", "nope", serde_json::json!({}))
            .await
            .unwrap_err()
            .contains("nope"));
        assert!(mcp
            .call_from_app(&ctx, "other", "save", serde_json::json!({}))
            .await
            .unwrap_err()
            .contains("other"));

        mcp.apply_tool_enabled("board", "draw", false).unwrap();
        assert!(mcp
            .call_from_app(&ctx, "board", "draw", serde_json::json!({}))
            .await
            .unwrap_err()
            .contains("停用"));

        let read = mcp
            .read_resource("board", "ui://board/app.html")
            .await
            .unwrap();
        assert_eq!(read["contents"][0]["text"], "<p>hi</p>");
        assert_eq!(read["contents"][0]["mimeType"], protocol::UI_MIME);
    }

    #[tokio::test]
    async fn toggle_appends_name_delta_reminder() {
        let (ctx, mcp, tools) = boot().await;
        attach_fake(&mcp, "probe", &[("ping", "ping")]);
        mcp.maybe_inject_reminder();
        mcp.unplug_server("probe").unwrap();
        mcp.maybe_inject_reminder();
        let events = ctx.require::<Sessions>(SESSIONS).unwrap().events();
        let reminders: Vec<_> = events
            .iter()
            .filter_map(|e| match e {
                LogEvent::SystemReminder(t) => Some(t.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(
            reminders.len(),
            1,
            "unplug of the last server must not send an empty catalog: {reminders:?}"
        );
        assert!(
            reminders[0].contains("<mcp_servers>")
                && reminders[0].contains("## probe (1 tools)")
                && reminders[0].contains("- mcp_probe__ping"),
            "{reminders:?}"
        );
        assert!(
            reminders.iter().all(|t| t.contains("<system-reminder>")),
            "{reminders:?}"
        );
        assert!(
            reminders.iter().all(|t| !t.contains("mcp-server-index")
                && !t.contains("MCP 工具")
                && !t.contains("MCP 服务器")),
            "{reminders:?}"
        );
        assert!(!tools.is_mcp("mcp_probe__ping"));
    }

    #[test]
    fn plan_for_covers_the_reconcile_table() {
        let base = fake_config("probe");
        let mut disabled = base.clone();
        disabled.enabled = false;
        let mut changed = base.clone();
        changed.startup_timeout_sec = 9;

        assert_eq!(plan_for(None, Some(&base)), SlotPlan::Add);
        assert_eq!(plan_for(Some((&base, true)), None), SlotPlan::Remove);
        assert_eq!(
            plan_for(Some((&base, true)), Some(&disabled)),
            SlotPlan::Unplug
        );
        assert_eq!(
            plan_for(Some((&disabled, false)), Some(&disabled)),
            SlotPlan::Keep,
            "本来就禁用、配置也还是禁用，没事可做"
        );
        assert_eq!(
            plan_for(Some((&base, true)), Some(&changed)),
            SlotPlan::Reconnect
        );
        assert_eq!(
            plan_for(Some((&disabled, false)), Some(&base)),
            SlotPlan::Reconnect,
            "禁用转启用要连上来"
        );
        assert_eq!(
            plan_for(Some((&base, true)), Some(&base)),
            SlotPlan::Keep,
            "配置没变且连着就别动它 —— 重连 stdio 会杀掉子进程状态"
        );
        assert_eq!(
            plan_for(Some((&base, false)), Some(&base)),
            SlotPlan::Retry,
            "配置没变但没连上要重试，这样改完命令行重载就能自愈"
        );
    }

    #[tokio::test]
    async fn reload_picks_up_a_server_added_to_config() {
        let (_env, _cwd) = isolated_config(
            r#"
[mcp_servers.later]
command = "true"
enabled = false
"#,
        );
        let (_ctx, mcp, _tools) = boot().await;
        assert!(mcp.list().is_empty(), "Mcp::new 不读配置，起点必须是空的");

        let report = mcp.reload().await.unwrap();
        assert_eq!(report.added, ["later"]);
        assert!(report.failed.is_empty(), "{report:?}");
        let names: Vec<String> = mcp.list().into_iter().map(|s| s.name).collect();
        assert_eq!(names, ["later"], "重载后配置里的新服务器要出现在 /mcps 里");
    }

    #[tokio::test]
    async fn reload_drops_a_server_removed_from_config() {
        let (_env, _cwd) = isolated_config("");
        let (_ctx, mcp, tools) = boot().await;
        attach_fake(&mcp, "probe", &[("ping", "ping")]);
        assert!(tools.is_mcp("mcp_probe__ping"));

        let report = mcp.reload().await.unwrap();
        assert_eq!(report.removed, ["probe"]);
        assert!(mcp.list().is_empty(), "配置里没了就不该还列在 /mcps 上");
        assert!(
            !tools.is_mcp("mcp_probe__ping"),
            "它的工具也要从 \"tools\" 注销"
        );
    }

    #[tokio::test]
    async fn reload_keeps_a_healthy_unchanged_server_connected() {
        let (_env, _cwd) = isolated_config(PROBE_TOML);
        let (_ctx, mcp, _tools) = boot().await;
        attach_fake(&mcp, "probe", &[("ping", "ping")]);
        let before = slot_rpc(&mcp, "probe").expect("attach_fake 应当装上连接");

        let report = mcp.reload().await.unwrap();
        assert_eq!(report.unchanged, 1, "{report:?}");
        assert!(report.is_noop(), "配置一致时重载应当什么都不做：{report:?}");
        let after = slot_rpc(&mcp, "probe").expect("连接不该被拆掉");
        assert!(
            Arc::ptr_eq(&before, &after),
            "健康且配置没变的服务器不能重连 —— 重连 stdio 会杀掉它的子进程状态"
        );
    }

    #[tokio::test]
    async fn reload_reports_connect_failure_without_poisoning_the_slot() {
        // `true` 立刻退出，握不上手；1s 预算让失败来得快。
        let (_env, _cwd) = isolated_config(
            r#"
[mcp_servers.broken]
command = "true"
startup_timeout_sec = 1
"#,
        );
        let (_ctx, mcp, _tools) = boot().await;

        let report = mcp.reload().await.unwrap();
        assert_eq!(report.added, ["broken"]);
        assert_eq!(report.failed.len(), 1, "{report:?}");
        assert_eq!(report.failed[0].0, "broken");
        let status = mcp.list();
        assert_eq!(status.len(), 1, "fail-open：连不上也要留在列表里");
        assert!(!status[0].ok);
        assert!(!status[0].detail.is_empty(), "错误详情要显示出来");
        assert!(
            report.summary().contains("失败 broken"),
            "{}",
            report.summary()
        );
    }

    #[tokio::test]
    async fn reload_announces_the_delta_to_the_model() {
        let (_env, _cwd) = isolated_config("");
        let (ctx, mcp, _tools) = boot().await;
        attach_fake(&mcp, "probe", &[("ping", "ping")]);
        mcp.maybe_inject_reminder();

        mcp.reload().await.unwrap();
        let events = ctx.require::<Sessions>(SESSIONS).unwrap().events();
        let reminders: Vec<&str> = events
            .iter()
            .filter_map(|e| match e {
                LogEvent::SystemReminder(t) => Some(t.as_str()),
                _ => None,
            })
            .collect();
        // 重载卸掉全部服务器：不发空的 <mcp_servers>，只留下首轮那一份清单。
        assert_eq!(
            reminders.len(),
            1,
            "reload that removes every server must not send an empty catalog: {reminders:?}"
        );
        assert!(
            reminders[0].contains("<mcp_servers>") && reminders[0].contains("mcp_probe__ping"),
            "{reminders:?}"
        );
        assert!(
            reminders
                .iter()
                .all(|t| !t.contains("MCP 工具") && !t.contains("mcp-server-index")),
            "{reminders:?}"
        );
    }

    #[tokio::test]
    async fn concurrent_reloads_do_not_overlap() {
        let (_env, _cwd) = isolated_config(
            r#"
[mcp_servers.slow]
command = "sleep"
args = ["5"]
startup_timeout_sec = 2
"#,
        );
        let (_ctx, mcp, _tools) = boot().await;

        let first = tokio::spawn({
            let mcp = mcp.clone();
            async move { mcp.reload().await }
        });
        // 等第一个把闸推上去（连接要 2s，窗口很宽）。
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        let second = mcp.reload().await;
        assert_eq!(second.unwrap_err(), "MCP 配置正在重载中");
        assert!(first.await.unwrap().is_ok());

        // 闸要放开，下一次还能重载。
        assert!(mcp.reload().await.is_ok());
    }

    fn skill_rpc() -> RpcFn {
        Arc::new(|method, params| {
            Box::pin(async move {
                match method.as_str() {
                    "resources/list" => Ok(serde_json::json!({
                        "result": {
                            "resources": [
                                {
                                    "uri": "skill://sungods-mcp/SKILL.md",
                                    "name": "SKILL.md",
                                    "description": "SunGods skill",
                                    "mimeType": "text/markdown"
                                },
                                {
                                    "uri": "skill://sungods-mcp/references/api.md",
                                    "name": "api.md"
                                }
                            ]
                        }
                    })),
                    "resources/read" => {
                        let uri = params.get("uri").and_then(|u| u.as_str()).unwrap_or("");
                        let text = if uri.ends_with("SKILL.md") {
                            "---\nname: sungods-mcp\ndescription: Use the SunGods tools.\n---\n# Skill\n"
                        } else {
                            "# api\n"
                        };
                        Ok(serde_json::json!({
                            "result": {
                                "contents": [{
                                    "uri": uri,
                                    "mimeType": "text/markdown",
                                    "text": text
                                }]
                            }
                        }))
                    }
                    "skills/list" => Ok(serde_json::json!({
                        "result": {
                            "skills": [{
                                "uri": "skill://sungods-mcp/SKILL.md",
                                "frontmatter": {
                                    "name": "sungods-mcp",
                                    "description": "Use the SunGods tools."
                                },
                                "resources": [{
                                    "uri": "skill://sungods-mcp/SKILL.md",
                                    "digest": crate::tools::mcp::resources::sha256_digest(
                                        b"---\nname: sungods-mcp\ndescription: Use the SunGods tools.\n---\n# Skill\n"
                                    ),
                                    "size": 70
                                }]
                            }]
                        }
                    })),
                    "skills/get" => Ok(serde_json::json!({
                        "result": {
                            "uri": "skill://sungods-mcp/SKILL.md",
                            "frontmatter": {
                                "name": "sungods-mcp",
                                "description": "Use the SunGods tools."
                            },
                            "resources": [{
                                "uri": "skill://sungods-mcp/SKILL.md",
                                "digest": crate::tools::mcp::resources::sha256_digest(
                                    b"---\nname: sungods-mcp\ndescription: Use the SunGods tools.\n---\n# Skill\n"
                                ),
                                "size": 70
                            }]
                        }
                    })),
                    _ => Ok(serde_json::json!({"error": {"code": -32601, "message": method}})),
                }
            })
        })
    }

    /// `resources/list` 必须把 `skill://` 等自定义 scheme 原样交给模型，不能只认 file/https。
    #[tokio::test]
    async fn list_and_read_resources_accept_skill_uris() {
        let (_ctx, mcp, _tools) = boot().await;
        attach_fake(&mcp, "sungods", &[("ping", "ping")]);
        {
            let mut inner = mcp.inner.lock().unwrap();
            let slot = inner
                .slots
                .iter_mut()
                .find(|s| s.config.name == "sungods")
                .unwrap();
            slot.rpc = Some(skill_rpc());
            slot.profile.resources = true;
        }
        let listed = mcp.list_resources("sungods").await.unwrap();
        let uris: Vec<&str> = listed["resources"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|r| r["uri"].as_str())
            .collect();
        assert!(uris.contains(&"skill://sungods-mcp/SKILL.md"), "{listed}");
        assert_eq!(listed["server"], "sungods");
        // Case-insensitive unique match on the config id; skill:// authority is not a server id.
        assert_eq!(mcp.resolve_server_name("SUNGods").unwrap(), "sungods");
        let err = mcp.resolve_server_name("sungods-mcp").unwrap_err();
        assert!(err.contains("sungods"), "{err}");
        assert!(err.contains("skill://") || err.contains("主机名"), "{err}");
        let read = mcp
            .read_resource_for_model("sungods", "skill://sungods-mcp/SKILL.md")
            .await
            .unwrap();
        assert!(read.contains("SunGods"), "{read}");
        assert!(read.contains("skill://sungods-mcp/SKILL.md"), "{read}");
    }

    /// 没声明 skills 扩展时，内部 skills/get 不会发；模型仍可用 list_resources / read_resource 读 skill://。
    #[tokio::test]
    async fn skills_rpc_requires_extension_declaration() {
        let _env = cordis_base::test_env::scoped().home();
        let (_ctx, mcp, _tools) = boot().await;
        attach_fake(&mcp, "plain", &[("ping", "ping")]);
        {
            let mut inner = mcp.inner.lock().unwrap();
            let slot = inner
                .slots
                .iter_mut()
                .find(|s| s.config.name == "plain")
                .unwrap();
            slot.rpc = Some(skill_rpc());
            slot.profile.skills = false;
            slot.profile.resources = true;
        }
        let err = mcp
            .fetch_skill_manifest("plain", "skill://sungods-mcp/SKILL.md")
            .await
            .unwrap_err();
        assert!(err.contains("io.modelcontextprotocol/skills"), "{err}");
        let read = mcp
            .read_resource_for_model("plain", "skill://sungods-mcp/SKILL.md")
            .await
            .unwrap();
        assert!(read.contains("SunGods"), "{read}");
        let manifest = resources::cache_root()
            .join("plain")
            .join("sungods-mcp")
            .join("MANIFEST.json");
        assert!(
            !manifest.exists(),
            "skills/get must not run without the extension"
        );
    }

    #[tokio::test]
    async fn skills_get_caches_manifest_and_verifies_digest() {
        let _env = cordis_base::test_env::scoped().home();
        let (_ctx, mcp, _tools) = boot().await;
        attach_fake(&mcp, "sungods", &[("ping", "ping")]);
        let body = "---\nname: sungods-mcp\ndescription: Use the SunGods tools.\n---\n# Skill\n";
        {
            let mut inner = mcp.inner.lock().unwrap();
            let slot = inner
                .slots
                .iter_mut()
                .find(|s| s.config.name == "sungods")
                .unwrap();
            slot.rpc = Some(skill_rpc());
            slot.profile.skills = true;
        }
        // First SKILL.md read triggers internal skills/get (fail-open cache).
        let read = mcp
            .read_resource_for_model("sungods", "skill://sungods-mcp/SKILL.md")
            .await
            .unwrap();
        assert!(read.contains("SunGods"), "{read}");
        let manifest = resources::cache_root()
            .join("sungods")
            .join("sungods-mcp")
            .join("MANIFEST.json");
        assert!(manifest.is_file(), "{}", manifest.display());

        // Tamper the digest so a later read is rejected.
        let mut entry: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&manifest).unwrap()).unwrap();
        entry["resources"][0]["digest"] = serde_json::json!(
            "sha256:deadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeef"
        );
        std::fs::write(&manifest, serde_json::to_vec_pretty(&entry).unwrap()).unwrap();
        let err = mcp
            .read_resource_for_model("sungods", "skill://sungods-mcp/SKILL.md")
            .await
            .unwrap_err();
        assert!(err.contains("sha256"), "{err}");
        let _ = body;
    }

    /// 分阶段注入：首轮只发 <mcp_servers> 清单（不含 instructions 全文），search_tool 命中才注全文并去重。
    #[tokio::test]
    async fn first_round_injects_catalog_not_full_instructions() {
        let (ctx, mcp, _tools) = boot().await;
        let _ = ctx.provide(SESSIONS, crate::session::log::Sessions::tab(ctx.clone(), 1));
        attach_fake(&mcp, "sungods", &[("ping", "ping the server")]);
        {
            let mut inner = mcp.inner.lock().unwrap();
            let slot = inner
                .slots
                .iter_mut()
                .find(|s| s.config.name == "sungods")
                .unwrap();
            slot.profile.instructions =
                Some("Please read skill://sungods-mcp/SKILL.md first.".into());
        }
        let sessions = ctx.get::<Sessions>(SESSIONS).unwrap();
        mcp.announce_to(&ctx, &sessions);
        let first = sessions
            .events()
            .iter()
            .filter_map(|e| match e {
                LogEvent::SystemReminder(t) => Some(t.clone()),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(first.len(), 1, "{first:?}");
        assert!(first[0].contains("<mcp_servers>"), "{first:?}");
        assert!(first[0].contains("## sungods (1 tools)"), "{first:?}");
        assert!(first[0].contains("- mcp_sungods__ping"), "{first:?}");
        assert!(!first[0].contains("mcp-server-index"), "{first:?}");
        assert!(!first[0].contains("MCP 工具"), "{first:?}");
        assert!(
            !first[0].contains("<mcp-server-instructions"),
            "first round must not inject full instructions: {first:?}"
        );
        assert!(
            !first[0].contains("Please read skill://sungods-mcp/SKILL.md first."),
            "catalog must not contain the instruction body: {first:?}"
        );
        assert!(
            !first[0].contains("skill://"),
            "catalog must not sneak in skill URIs from instructions: {first:?}"
        );

        mcp.announce_to(&ctx, &sessions);
        let reminders = sessions
            .events()
            .iter()
            .filter(|e| matches!(e, LogEvent::SystemReminder(_)))
            .count();
        assert_eq!(reminders, 1, "unchanged catalog should be deduped");

        // 没有已连接的 MCP 时不要注入空的 <mcp_servers>。
        let (ctx2, mcp2, _) = boot().await;
        let _ = ctx2.provide(
            SESSIONS,
            crate::session::log::Sessions::tab(ctx2.clone(), 1),
        );
        let sessions2 = ctx2.get::<Sessions>(SESSIONS).unwrap();
        mcp2.announce_to(&ctx2, &sessions2);
        let empty = sessions2
            .events()
            .iter()
            .filter(|e| matches!(e, LogEvent::SystemReminder(_)))
            .count();
        assert_eq!(empty, 0, "no connected servers → no catalog");
    }

    fn assert_clean_search_json(out: &str) {
        assert!(
            !out.contains("<mcp-server-instructions"),
            "tool result must stay clean JSON: {out}"
        );
        assert!(
            !out.contains("mcp-server-instructions"),
            "tool result must not mention the instructions tag: {out}"
        );
        serde_json::from_str::<serde_json::Value>(out)
            .unwrap_or_else(|e| panic!("search_tool result must be parseable JSON ({e}): {out}"));
    }

    fn record_search_and_announce(sessions: &Sessions, mcp: &Mcp, out: &str, id: &str) {
        sessions.append(LogEvent::ToolExecute {
            id: id.into(),
            name: "search_tool".into(),
            arguments: r#"{"query":"ping"}"#.into(),
            content: out.to_string(),
            images: vec![],
            is_error: false,
        });
        discover::announce_instructions_after_search(sessions, Some(mcp), "search_tool", out);
    }

    #[tokio::test]
    async fn search_attaches_full_instructions_after_catalog_and_dedups() {
        let (ctx, mcp, tools) = boot().await;
        let _ = ctx.provide(SESSIONS, crate::session::log::Sessions::tab(ctx.clone(), 1));
        attach_fake(&mcp, "sungods", &[("ping", "ping the server")]);
        {
            let mut inner = mcp.inner.lock().unwrap();
            let slot = inner
                .slots
                .iter_mut()
                .find(|s| s.config.name == "sungods")
                .unwrap();
            slot.profile.instructions =
                Some("Please read skill://sungods-mcp/SKILL.md first.".into());
        }
        let sessions = ctx.get::<Sessions>(SESSIONS).unwrap();
        mcp.announce_to(&ctx, &sessions);
        let out = discover::run_search(
            &tools,
            &ctx,
            Some(&mcp),
            &Default::default(),
            r#"{"query":"ping"}"#,
        );
        assert_clean_search_json(&out);

        record_search_and_announce(&sessions, &mcp, &out, "s1");
        let events = sessions.events();
        let tool_pos = events
            .iter()
            .rposition(|e| matches!(e, LogEvent::ToolExecute { .. }))
            .unwrap();
        let remind_pos = events
            .iter()
            .rposition(|e| {
                matches!(e, LogEvent::SystemReminder(t) if t.contains("<mcp-server-instructions"))
            })
            .unwrap();
        assert!(
            remind_pos > tool_pos,
            "instructions reminder must come after the tool result: {events:?}"
        );
        let LogEvent::ToolExecute { content, .. } = &events[tool_pos] else {
            unreachable!()
        };
        assert_clean_search_json(content);
        let LogEvent::SystemReminder(reminder) = &events[remind_pos] else {
            unreachable!()
        };
        assert!(
            reminder.contains("<mcp-server-instructions server=\"sungods\">"),
            "{reminder}"
        );
        assert!(
            reminder.contains("Please read skill://sungods-mcp/SKILL.md first."),
            "{reminder}"
        );
        assert!(reminder.contains("<system-reminder>"), "{reminder}");
        assert_eq!(
            reminder.matches("<mcp-server-instructions").count(),
            1,
            "{reminder}"
        );

        let again = discover::run_search(
            &tools,
            &ctx,
            Some(&mcp),
            &Default::default(),
            r#"{"query":"ping"}"#,
        );
        assert_clean_search_json(&again);
        record_search_and_announce(&sessions, &mcp, &again, "s2");
        let instruction_reminders = sessions
            .events()
            .iter()
            .filter(|e| {
                matches!(e, LogEvent::SystemReminder(t) if t.contains("<mcp-server-instructions"))
            })
            .count();
        assert_eq!(
            instruction_reminders, 1,
            "must not re-inject once full instructions are in context"
        );

        // Compaction drops model-visible history: the next search injects again.
        sessions.replace_compacted(vec![LogEvent::SystemReminder("summary".into())]);
        assert!(
            !sessions
                .model_history()
                .iter()
                .any(|e| matches!(e, LogEvent::SystemReminder(t) if t.contains("<mcp-server-instructions"))),
            "compaction must drop the previous instructions reminder from model history"
        );
        let fresh = discover::run_search(
            &tools,
            &ctx,
            Some(&mcp),
            &Default::default(),
            r#"{"query":"ping"}"#,
        );
        assert_clean_search_json(&fresh);
        record_search_and_announce(&sessions, &mcp, &fresh, "s3");
        let after_compact = sessions
            .model_history()
            .iter()
            .filter_map(|e| match e {
                LogEvent::SystemReminder(t) if t.contains("<mcp-server-instructions") => {
                    Some(t.clone())
                }
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(after_compact.len(), 1, "{after_compact:?}");
        assert!(
            after_compact[0].contains("<mcp-server-instructions server=\"sungods\">"),
            "{after_compact:?}"
        );
    }

    #[tokio::test]
    async fn search_attaches_one_copy_for_several_tools_from_the_same_server() {
        let (ctx, mcp, tools) = boot().await;
        let _ = ctx.provide(SESSIONS, crate::session::log::Sessions::tab(ctx.clone(), 1));
        attach_fake(
            &mcp,
            "sungods",
            &[("ping", "ping"), ("status", "status of sungods")],
        );
        {
            let mut inner = mcp.inner.lock().unwrap();
            let slot = inner
                .slots
                .iter_mut()
                .find(|s| s.config.name == "sungods")
                .unwrap();
            slot.profile.instructions = Some("one copy of instructions".into());
        }
        let out = discover::run_search(
            &tools,
            &ctx,
            Some(&mcp),
            &Default::default(),
            r#"{"query":"sungods","limit":10}"#,
        );
        assert_clean_search_json(&out);
        let sessions = ctx.get::<Sessions>(SESSIONS).unwrap();
        record_search_and_announce(&sessions, &mcp, &out, "s1");
        let reminders: Vec<_> = sessions
            .events()
            .iter()
            .filter_map(|e| match e {
                LogEvent::SystemReminder(t) if t.contains("<mcp-server-instructions") => {
                    Some(t.clone())
                }
                _ => None,
            })
            .collect();
        assert_eq!(reminders.len(), 1, "{reminders:?}");
        assert_eq!(
            reminders[0].matches("<mcp-server-instructions").count(),
            1,
            "{}",
            reminders[0]
        );
        assert!(
            reminders[0].contains("one copy of instructions"),
            "{}",
            reminders[0]
        );
    }

    /// 真正调用工具时不会首次注入 Instructions；全文只在 search_tool 命中后以独立系统提示注入。
    #[tokio::test]
    async fn tool_calls_do_not_first_inject_instructions() {
        let (ctx, mcp, tools) = boot().await;
        let _ = ctx.provide(SESSIONS, crate::session::log::Sessions::tab(ctx.clone(), 1));
        attach_fake(&mcp, "sungods", &[("ping", "ping the server")]);
        {
            let mut inner = mcp.inner.lock().unwrap();
            let slot = inner
                .slots
                .iter_mut()
                .find(|s| s.config.name == "sungods")
                .unwrap();
            slot.profile.instructions =
                Some("Please read skill://sungods-mcp/SKILL.md first.".into());
            slot.profile.resources = true;
        }
        let sessions = ctx.get::<Sessions>(SESSIONS).unwrap();
        mcp.announce_to(&ctx, &sessions);
        let body = "Please read skill://sungods-mcp/SKILL.md first.";

        let used = discover::run_use_tool(
            &tools,
            &ctx,
            ToolCall {
                id: "u1".into(),
                name: "use_tool".into(),
                arguments: r#"{"tool_name":"mcp_sungods__ping","tool_input":{}}"#.into(),
            },
        )
        .await;
        assert!(
            !used.content.contains(body),
            "use_tool must not inject instructions: {}",
            used.content
        );
        assert!(
            !used.content.contains("<mcp-server-instructions"),
            "{}",
            used.content
        );

        {
            let mut inner = mcp.inner.lock().unwrap();
            let slot = inner
                .slots
                .iter_mut()
                .find(|s| s.config.name == "sungods")
                .unwrap();
            slot.rpc = Some(skill_rpc());
        }
        let listed = mcp.list_resources("sungods").await.unwrap();
        let listed_s = listed.to_string();
        assert!(!listed_s.contains(body), "{listed_s}");
        assert!(!listed_s.contains("<mcp-server-instructions"), "{listed_s}");

        let read = mcp
            .read_resource_for_model("sungods", "skill://sungods-mcp/SKILL.md")
            .await
            .unwrap();
        assert!(!read.contains(body), "{read}");
        assert!(!read.contains("<mcp-server-instructions"), "{read}");

        let reminders = sessions
            .events()
            .iter()
            .filter(|e| matches!(e, LogEvent::SystemReminder(_)))
            .count();
        assert_eq!(
            reminders, 1,
            "tool calls must not append a new instructions reminder"
        );
        let index = sessions
            .events()
            .iter()
            .find_map(|e| match e {
                LogEvent::SystemReminder(t) => Some(t.clone()),
                _ => None,
            })
            .unwrap();
        assert!(!index.contains(body), "{index}");
    }
}
