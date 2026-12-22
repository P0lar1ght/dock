//! Named `"gateway"` implementation. Pairing + transcript live here; HTTP
//! handlers live-look spine services off `Context`.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};

use cordis::Context;
use dock_spine::{
    Ask, ChildLogEvent, Mcp, PageCompaction, PageLogEvent, PageRetry, PageToolInput,
    PageToolOutput, Permissions, Sessions, SubagentChanged, Subagents, ASK, ASK_EVENT, MCP,
    MCP_ELICIT_EVENT, PERMISSIONS, PERMISSION_EVENT, ROOT_IDENTITY, SESSIONS, SESSION_CHILD_EVENT,
    SESSION_COMPACTION, SESSION_PAGE_EVENT, SESSION_RETRY, SESSION_TOOL_INPUT, SESSION_TOOL_OUTPUT,
    SUBAGENTS, SUBAGENT_CHANGED, WORKFLOW_CHANGED,
};
use dock_spine::{
    CompanionStatus, GatewayPort, GatewayRef, PairingBinding, PairingError, PairingPrompt,
};

use crate::image_store::ImageInputStore;
use crate::pairing::{IssuedTicket, PairingStatus, PairingStore};
use crate::protocol::LIVE_THREAD_ID;
use crate::transcript::{ProjectedEvent, Transcript};

struct ListenSlot {
    listening: bool,
    local_addr: SocketAddr,
    companion: CompanionStatus,
    shutdown_tx: Option<tokio::sync::watch::Sender<bool>>,
}

pub struct GatewayInner {
    pub ctx: Context,
    pub pairing: Mutex<PairingStore>,
    /// 每页一份投影，按分页身份（`main` / `main#N`）存，懒建。
    transcripts: Mutex<HashMap<String, Transcript>>,
    /// 每个子代理一份投影，按 agent id 存，它第一次说话时建。
    children: Mutex<HashMap<String, Transcript>>,
    /// 各页投影共用的推送通道；事件上带页身份，`ws.rs` 按订阅过滤。
    events_tx: tokio::sync::broadcast::Sender<ProjectedEvent>,
    /// 连接级推送（不属于哪个线程、不用订阅），整帧 JSON-RPC 通知。现在只有
    /// `schedule/changed`。
    notices_tx: tokio::sync::broadcast::Sender<serde_json::Value>,
    pub images: Mutex<ImageInputStore>,
    preferred: SocketAddr,
    listen: Mutex<ListenSlot>,
    /// 开页（`thread/open` 与按需开页）一次一个：同一个会话同时来两个请求时，
    /// 第二个等第一个开完直接用那一页，不会开出两页。
    opening: tokio::sync::Mutex<()>,
    /// 远程模式（`dock serve --remote`）：只认设备令牌，不开配对 HTTP，端口不顺延。
    remote: bool,
    /// `thread/start` 开出来、还没说过话的页：分页身份 → 从什么时候起没有连接订阅它
    /// （`None` = 有人订阅着）。开出来那一刻就开始算。见 `GatewayHandle::reap_drafts`。
    drafts: Mutex<HashMap<String, Option<std::time::Instant>>>,
    /// 每页有几条连接订阅着（分页身份 → 条数），`thread/subscribe` / 退订 / 断线时增减。
    watchers: Mutex<HashMap<String, usize>>,
    /// 空页没人订阅多久再收：默认 [`DRAFT_GRACE`]；集成测试用环境变量
    /// `DOCK_GATEWAY_DRAFT_GRACE_MS` 调短（不是给用户的配置）。
    draft_grace: std::time::Duration,
}

/// 没人订阅的空页留多久再收：客户端断线重连（睡眠、换网）会重新订阅，期间不收。
pub const DRAFT_GRACE: std::time::Duration = std::time::Duration::from_secs(600);
/// 多久看一次。
const DRAFT_SWEEP: std::time::Duration = std::time::Duration::from_secs(60);

#[derive(Clone)]
pub struct GatewayHandle {
    inner: Arc<GatewayInner>,
    /// 线程级处理（`slash/execute` 等）作用在哪一页；`None` 是第 1 页（根）。
    /// 见 [`Self::scoped`]。
    scope: Option<crate::threads::Page>,
}

impl GatewayHandle {
    pub fn idle(ctx: Context, preferred: SocketAddr) -> Self {
        Self::build(ctx, preferred, false)
    }

    /// 远程模式的网关：仍只绑回环（TLS 与对外暴露交给反向代理 / Tailscale），
    /// 鉴权只认设备令牌（[`crate::devices`]），不挂配对与 ticket 的 HTTP 路由。
    pub fn idle_remote(ctx: Context, preferred: SocketAddr) -> Self {
        Self::build(ctx, preferred, true)
    }

    fn build(ctx: Context, preferred: SocketAddr, remote: bool) -> Self {
        let inner = Arc::new(GatewayInner {
            pairing: Mutex::new(PairingStore::new(ctx.clone())),
            transcripts: Mutex::new(HashMap::new()),
            children: Mutex::new(HashMap::new()),
            events_tx: Transcript::channel(),
            notices_tx: tokio::sync::broadcast::channel(64).0,
            images: Mutex::new(ImageInputStore::new()),
            drafts: Mutex::new(HashMap::new()),
            watchers: Mutex::new(HashMap::new()),
            draft_grace: std::env::var("DOCK_GATEWAY_DRAFT_GRACE_MS")
                .ok()
                .and_then(|v| v.parse().ok())
                .map_or(DRAFT_GRACE, std::time::Duration::from_millis),
            preferred,
            listen: Mutex::new(ListenSlot {
                listening: false,
                local_addr: preferred,
                companion: CompanionStatus::Stopped,
                shutdown_tx: None,
            }),
            opening: tokio::sync::Mutex::new(()),
            remote,
            ctx: ctx.clone(),
        });
        listen_events(&inner);
        Self { inner, scope: None }
    }

    /// 开页锁，见 `GatewayInner::opening`。
    pub async fn lock_opening(&self) -> tokio::sync::MutexGuard<'_, ()> {
        self.inner.opening.lock().await
    }

    fn slot(&self) -> std::sync::MutexGuard<'_, ListenSlot> {
        self.inner.listen.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn companion_status(&self) -> CompanionStatus {
        self.slot().companion.clone()
    }

    pub fn listen_addr(&self) -> SocketAddr {
        self.slot().local_addr
    }

    pub fn is_listening(&self) -> bool {
        self.slot().listening
    }

    pub fn is_remote(&self) -> bool {
        self.inner.remote
    }

    pub fn start_listen(&self) -> Result<SocketAddr, PairingError> {
        let mut g = self.slot();
        if g.listening {
            return Ok(g.local_addr);
        }
        let preferred = self.inner.preferred;
        // 远程模式前面挂着反向代理，端口得是配好的那个：占用了就报错，不顺延。
        let bound = if self.inner.remote {
            crate::bind::listen_exact(&preferred.to_string())
        } else {
            crate::bind::listen(&preferred.to_string())
        };
        let (listener, actual) = match bound {
            Ok(ok) => ok,
            Err(msg) => {
                g.companion = CompanionStatus::Failed {
                    addr: preferred,
                    error: msg.clone(),
                };
                return Err(PairingError::new("bind_failed", msg));
            }
        };
        if preferred.port() != 0 && actual.port() != preferred.port() {
            eprintln!("dock gateway: {} 已被占用，改绑 {}", preferred, actual);
        }
        let companion = if self.inner.remote {
            // 反向代理连的是配好的那个地址，不另开 [::1]。
            crate::bind::CompanionListener::stopped()
        } else {
            crate::bind::companion_listener(actual)
        };
        if let CompanionStatus::Failed { addr, error } = &companion.status {
            eprintln!(
                "dock gateway: 未能监听 {addr}（{error}）。本机 IPv6 / localhost 可能连不上。"
            );
        }
        let (shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);
        g.listening = true;
        g.local_addr = actual;
        g.companion = companion.status.clone();
        g.shutdown_tx = Some(shutdown_tx);
        drop(g);

        let app = crate::http::router(self.clone());
        self.spawn_draft_reaper(shutdown_rx.clone());
        crate::http::spawn_listener(listener, app.clone(), shutdown_rx.clone());
        if let Some(v6) = companion.listener {
            crate::http::spawn_listener(v6, app, shutdown_rx);
        }
        Ok(actual)
    }

    pub fn stop_listen(&self) -> Result<(), PairingError> {
        let mut g = self.slot();
        let tx = g.shutdown_tx.take();
        g.listening = false;
        g.companion = CompanionStatus::Stopped;
        g.local_addr = self.inner.preferred;
        drop(g);
        if let Some(tx) = tx {
            let _ = tx.send(true);
        }
        Ok(())
    }

    // ---- 没人要的空页 ----
    //
    // 客户端开新对话页时常先 `thread/start` 预开一页（GUI 的输入框要按这一页的模型、审批画），
    // 没说话就由它自己 `thread/close`。客户端没来得及关（重载、关窗、崩溃、切网关时关错了台），
    // 这页就一直开着、谁也不认领，列表里冒出一排「新对话」。网关自己兜底：`thread/start` 开的页
    // 一直没说话、又没有连接订阅它超过 [`DRAFT_GRACE`]，就关掉（空会话不落盘，日常聊天的
    // 空目录一起收）。说过一句就不再管；别处开的页（终端、分叉、子代理转来的）不管。

    /// 记下 `thread/start` 开的这一页（见上）。从现在起算：开了一直没人订阅，宽限一到就收，
    /// 不等下一次扫描才开始计时。
    pub(crate) fn mark_draft(&self, identity: &str) {
        self.inner
            .drafts
            .lock()
            .unwrap()
            .insert(identity.to_string(), Some(std::time::Instant::now()));
    }

    /// 一条连接订阅了这一页。
    pub(crate) fn watch(&self, identity: &str) {
        *self
            .inner
            .watchers
            .lock()
            .unwrap()
            .entry(identity.to_string())
            .or_default() += 1;
    }

    /// 一条连接不再订阅这一页（退订或断线）。
    pub(crate) fn unwatch(&self, identity: &str) {
        let mut watchers = self.inner.watchers.lock().unwrap();
        if let Some(n) = watchers.get_mut(identity) {
            *n = n.saturating_sub(1);
            if *n == 0 {
                watchers.remove(identity);
            }
        }
    }

    fn watched(&self, identity: &str) -> bool {
        self.inner.watchers.lock().unwrap().contains_key(identity)
    }

    /// 收一遍没人要的空页：没人订阅满 `grace` 的关掉，回关掉的会话 id。
    async fn reap_drafts(&self, grace: std::time::Duration) -> Vec<String> {
        let now = std::time::Instant::now();
        let candidates: Vec<String> = self.inner.drafts.lock().unwrap().keys().cloned().collect();
        let mut closed = Vec::new();
        for identity in candidates {
            let forget = || {
                self.inner.drafts.lock().unwrap().remove(&identity);
            };
            let Some(page) = crate::threads::page_by_identity(self, &identity) else {
                forget();
                continue;
            };
            let spoke = page.is_root()
                || page.sessions().map_or(true, |s| {
                    s.events()
                        .iter()
                        .any(|e| matches!(e, dock_base::types::LogEvent::User(_)))
                });
            if spoke {
                forget();
                continue;
            }
            let since = {
                let mut drafts = self.inner.drafts.lock().unwrap();
                let slot = drafts.entry(identity.clone()).or_insert(None);
                if self.watched(&identity) {
                    *slot = None;
                    continue;
                }
                *slot.get_or_insert(now)
            };
            if now.duration_since(since) < grace {
                continue;
            }
            // 关成了才从表里拿掉：关失败（分页服务一时不在之类）下一轮再试。
            let id = page.session_id();
            if crate::handlers::thread::close_page(self, page)
                .await
                .is_ok()
            {
                forget();
                closed.push(id);
            }
        }
        closed
    }

    fn spawn_draft_reaper(&self, mut shutdown: tokio::sync::watch::Receiver<bool>) {
        let gateway = self.clone();
        let grace = self.inner.draft_grace;
        let sweep = DRAFT_SWEEP
            .min(grace)
            .max(std::time::Duration::from_millis(10));
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(sweep);
            loop {
                tokio::select! {
                    _ = tick.tick() => {
                        for id in gateway.reap_drafts(grace).await {
                            eprintln!("dock gateway: 关掉没人要的空会话 {id}");
                        }
                    }
                    _ = shutdown.changed() => break,
                }
            }
        });
    }

    /// 这个句柄作用的那一页的 ctx（没 [`scoped`](Self::scoped) 就是根 / 第 1 页）。
    /// 全局服务（MCP、工具表……）从哪一页查都落回根。
    pub fn ctx(&self) -> &Context {
        self.scope
            .as_ref()
            .map_or(&self.inner.ctx, |page| &page.ctx)
    }

    /// 同一个网关，但 `ctx()` / 投影都指向 `page`。线程级的处理（斜杠命令一大串
    /// 函数都读 `gateway.ctx()`）在入口解析出页之后换成它，不用逐层传页。
    pub fn scoped(&self, page: crate::threads::Page) -> Self {
        Self {
            inner: self.inner.clone(),
            scope: Some(page),
        }
    }

    /// 这个句柄作用的那一页的分页身份。
    pub fn page_identity(&self) -> &str {
        self.scope
            .as_ref()
            .map_or(ROOT_IDENTITY, |page| page.identity.as_str())
    }

    pub fn inner(&self) -> Arc<GatewayInner> {
        self.inner.clone()
    }

    pub fn as_ref_service(&self) -> GatewayRef {
        GatewayRef::new(Arc::new(self.clone()) as Arc<dyn GatewayPort>)
    }

    pub fn request_pairing(
        &self,
        application: &str,
        origin: &str,
    ) -> Result<(String, u64), PairingError> {
        self.inner
            .pairing
            .lock()
            .unwrap()
            .request(application, origin)
    }

    pub fn poll_pairing(
        &self,
        id: &str,
        origin: &str,
    ) -> Result<(PairingStatus, u64), PairingError> {
        self.inner.pairing.lock().unwrap().poll(id, origin)
    }

    pub fn exchange_pairing(&self, id: &str, origin: &str) -> Result<IssuedTicket, PairingError> {
        self.inner.pairing.lock().unwrap().exchange(id, origin)
    }

    pub fn issue_ticket(
        &self,
        application: &str,
        origin: &str,
    ) -> Result<IssuedTicket, PairingError> {
        self.inner
            .pairing
            .lock()
            .unwrap()
            .issue_for_binding(application, origin)
    }

    /// 见 [`crate::pairing::PairingStore::issue_trusted`]：只给 `dock serve` 的
    /// stdout 控制通道用。
    pub fn issue_trusted_ticket(
        &self,
        application: &str,
        origin: &str,
    ) -> Result<IssuedTicket, PairingError> {
        self.inner
            .pairing
            .lock()
            .unwrap()
            .issue_trusted(application, origin)
    }

    pub fn authenticate(&self, ticket: &str, origin: &str) -> Result<IssuedTicket, PairingError> {
        self.inner
            .pairing
            .lock()
            .unwrap()
            .authenticate(ticket, origin)
    }

    /// `page` 那一页的投影里 `since_seq` 之后的事件。
    pub fn history_since(&self, page: &str, since_seq: u64) -> Vec<ProjectedEvent> {
        self.with_transcript(page, |t| t.history_since(since_seq))
    }

    pub fn latest_seq(&self, page: &str) -> u64 {
        self.with_transcript(page, |t| t.latest_seq())
    }

    /// 见 [`Transcript::next_turn_id`]。
    pub fn next_turn_id(&self, page: &str, ahead: u64) -> String {
        self.with_transcript(page, |t| t.next_turn_id(ahead))
    }

    /// 所有页的投影事件（带页身份）。
    pub fn subscribe_transcript(&self) -> tokio::sync::broadcast::Receiver<ProjectedEvent> {
        self.inner.events_tx.subscribe()
    }

    /// 功能插件经方法表推连接级通知用的出口（`GatewayMethods::notify`）。
    pub(crate) fn notices_sender(&self) -> tokio::sync::broadcast::Sender<serde_json::Value> {
        self.inner.notices_tx.clone()
    }

    /// 连接级推送，见 `GatewayInner::notices_tx`。
    pub fn subscribe_notices(&self) -> tokio::sync::broadcast::Receiver<serde_json::Value> {
        self.inner.notices_tx.subscribe()
    }

    /// 这个句柄那一页的投影按它当前的会话重建（`thread/start` / `restore` 之后）。
    pub fn reset_transcript(&self) {
        let page = match &self.scope {
            Some(page) => Some(page.clone()),
            None => crate::threads::page_by_identity(self, ROOT_IDENTITY),
        };
        if let Some(page) = page {
            self.reset_page(&page);
        }
    }

    /// 按这一页当前的会话重建它的投影，`threadId` 跟着换成它现在的会话 id。
    pub fn reset_page(&self, page: &crate::threads::Page) {
        let thread_id = page.thread_id();
        let sessions = page.ctx.get::<Sessions>(SESSIONS);
        self.with_transcript(&page.identity, |t| {
            t.set_thread_id(thread_id);
            if let Some(sessions) = sessions {
                t.reset_from_sessions(&sessions);
            }
        });
    }

    /// 新开的一页从空投影开始（不按它现有的历史重放）：侧边聊天带着主线的快照
    /// 起步，那是给模型的参考，客户端只看分叉之后的对话。
    pub fn begin_page(&self, page: &crate::threads::Page) {
        let thread_id = page.thread_id();
        self.with_transcript(&page.identity, |t| t.set_thread_id(thread_id));
    }

    /// 关页后丢掉它的投影，连同它派出的子代理的投影。
    pub fn drop_page(&self, identity: &str) {
        self.inner.transcripts.lock().unwrap().remove(identity);
        self.inner
            .children
            .lock()
            .unwrap()
            .retain(|_, t| t.page() != identity);
    }

    /// 子代理 `agent_id` 的投影事件（`subagent/history`）。网关没见它说过话（比如
    /// 网关之后才挂上）就按它现在的会话回放一份。
    pub fn child_history(&self, agent_id: &str) -> Vec<ProjectedEvent> {
        if let Some(t) = self.inner.children.lock().unwrap().get(agent_id) {
            return t.history_since(0);
        }
        let events = self
            .inner
            .ctx
            .get::<Subagents>(SUBAGENTS)
            .map(|sub| sub.events(agent_id))
            .unwrap_or_default();
        let (tx, _) = tokio::sync::broadcast::channel(1);
        let mut t = Transcript::for_child("", "", agent_id, tx);
        t.replay(&events, &[]);
        t.history_since(0)
    }

    /// 这一页 `turn_id` 那一轮是第几条用户消息（`thread/rewind` 用）。
    pub fn user_ordinal(&self, page: &str, turn_id: &str) -> Option<usize> {
        self.with_transcript(page, |t| t.user_ordinal(turn_id))
    }

    pub fn turn_id_at(&self, page: &str, ordinal: usize) -> Option<String> {
        self.with_transcript(page, |t| t.turn_id_at(ordinal))
    }

    fn with_transcript<R>(&self, page: &str, f: impl FnOnce(&mut Transcript) -> R) -> R {
        with_transcript(&self.inner, page, None, f)
    }

    pub fn put_image(
        &self,
        id: String,
        mime: String,
        width: u32,
        height: u32,
        digest: String,
        data: Vec<u8>,
    ) -> Result<crate::image_store::StoredImage, crate::protocol::RpcError> {
        self.inner
            .images
            .lock()
            .unwrap()
            .put(id, mime, width, height, digest, data)
    }

    pub fn take_image(
        &self,
        id: &str,
        digest: &str,
    ) -> Result<crate::image_store::StoredImage, crate::protocol::RpcError> {
        self.inner.images.lock().unwrap().take(id, digest)
    }
}

impl GatewayPort for GatewayHandle {
    fn pairing_front(&self) -> Option<PairingPrompt> {
        self.inner.pairing.lock().unwrap().front()
    }

    fn pairing_pending(&self) -> Vec<PairingPrompt> {
        self.inner.pairing.lock().unwrap().pending()
    }

    fn pairing_bindings(&self) -> Vec<PairingBinding> {
        self.inner.pairing.lock().unwrap().bindings()
    }

    fn pairing_confirm(&self, id: &str) -> Result<(), PairingError> {
        self.inner.pairing.lock().unwrap().confirm(id)
    }

    fn pairing_deny(&self, id: &str) -> Result<(), PairingError> {
        self.inner.pairing.lock().unwrap().deny(id)
    }

    fn pairing_revoke(&self, origin: &str) -> Result<(), PairingError> {
        self.inner.pairing.lock().unwrap().revoke(origin)
    }

    fn local_addr(&self) -> SocketAddr {
        GatewayHandle::listen_addr(self)
    }

    fn companion_status(&self) -> CompanionStatus {
        GatewayHandle::companion_status(self)
    }

    fn is_listening(&self) -> bool {
        GatewayHandle::is_listening(self)
    }

    fn start_listen(&self) -> Result<SocketAddr, PairingError> {
        GatewayHandle::start_listen(self)
    }

    fn stop_listen(&self) -> Result<(), PairingError> {
        GatewayHandle::stop_listen(self)
    }
}

/// 取（没有就建）`page` 的投影。新建时 `threadId` 用 `thread_id`；没给就按页
/// 身份猜：第 1 页 `live`，其它页先用身份占位，`reset_page` 会换成会话 id。
fn with_transcript<R>(
    inner: &GatewayInner,
    page: &str,
    thread_id: Option<String>,
    f: impl FnOnce(&mut Transcript) -> R,
) -> R {
    let mut all = inner.transcripts.lock().unwrap();
    let t = all.entry(page.to_string()).or_insert_with(|| {
        let id = thread_id.unwrap_or_else(|| {
            if page == ROOT_IDENTITY {
                LIVE_THREAD_ID.to_string()
            } else {
                page.to_string()
            }
        });
        Transcript::for_page(page, id, inner.events_tx.clone())
    });
    f(t)
}

/// 所有开着的页（第 1 页在前）。监听器里用：拿不到 `GatewayHandle`，只有 inner。
fn pages(inner: &Arc<GatewayInner>) -> Vec<crate::threads::Page> {
    crate::threads::open_pages(&GatewayHandle {
        inner: inner.clone(),
        scope: None,
    })
}

fn listen_events(inner: &Arc<GatewayInner>) {
    // 会话事件按页投影：`session/event` 不分 realm、不带页身份，订带身份的那条。
    let for_session = inner.clone();
    let _ = inner
        .ctx
        .on(SESSION_PAGE_EVENT, move |tagged: &PageLogEvent| {
            let page = pages(&for_session)
                .into_iter()
                .find(|p| p.identity == *tagged.page);
            let event = &*tagged.event;
            let thread_id = page.as_ref().map(|p| p.thread_id());
            with_transcript(&for_session, &tagged.page, thread_id, |t| {
                t.ingest_page_event(event.clone(), tagged.preamble)
            });
        });
    listen_subagents(inner);
    listen_workflows(inner);
    listen_jobs(inner);
    listen_turn_changes(inner);
    listen_turn_cards(inner);
    // 某一页的实时日志被整份换掉（终端 `/new` / 恢复会话，或网关自己的
    // `thread/start`）：按它现在的会话重建投影，`threadId` 也跟着换。
    let for_reset = inner.clone();
    let _ = inner
        .ctx
        .on(dock_spine::SESSION_RESET, move |identity: &String| {
            let handle = GatewayHandle {
                inner: for_reset.clone(),
                scope: None,
            };
            if let Some(page) = crate::threads::page_by_identity(&handle, identity) {
                handle.reset_page(&page);
            }
        });
    // 后台开出来的页（定时任务到点开的会话）：照 `thread/open` 的样子纳入投影——按会话
    // 回放历史、装上这个项目的永久插件。不然订阅时只看得到开页之后的事件。
    let for_opened = inner.clone();
    let _ = inner
        .ctx
        .on(dock_spine::TABS_PAGE_OPENED, move |identity: &String| {
            let handle = GatewayHandle {
                inner: for_opened.clone(),
                scope: None,
            };
            let Some(page) = crate::threads::page_by_identity(&handle, identity) else {
                return;
            };
            handle.reset_page(&page);
            crate::handlers::settings::boot_project_plugins(
                &handle,
                page.ctx.clone(),
                dock_spine::session_cwd(&page.ctx),
            );
        });
    // 一页关掉了（终端 `/tab close`、定时任务驱动收闲页、网关自己的 `thread/close`）：丢掉
    // 它的投影，告诉各端这个线程关了——不然界面以为它还开着，往里发消息会报「没开」。
    let for_closed = inner.clone();
    let _ = inner.ctx.on(
        dock_spine::TABS_PAGE_CLOSED,
        move |closed: &dock_spine::PageClosed| {
            let handle = GatewayHandle {
                inner: for_closed.clone(),
                scope: None,
            };
            handle.drop_page(&closed.identity);
            if !closed.session.is_empty() {
                let _ = for_closed.notices_tx.send(serde_json::json!({
                    "method": crate::protocol::THREAD_CLOSED,
                    "params": { "threadId": closed.session },
                }));
            }
        },
    );
    // 压缩进展只推不记，同样按页路由。
    let for_compaction = inner.clone();
    let _ = inner
        .ctx
        .on(SESSION_COMPACTION, move |tagged: &PageCompaction| {
            let thread_id = pages(&for_compaction)
                .into_iter()
                .find(|p| p.identity == *tagged.page)
                .map(|p| p.thread_id());
            with_transcript(&for_compaction, &tagged.page, thread_id, |t| {
                t.compaction(&tagged.progress)
            });
        });
    // 工具参数流式片段同理：只推不记，按页路由。
    let for_tool_input = inner.clone();
    let _ = inner
        .ctx
        .on(SESSION_TOOL_INPUT, move |input: &PageToolInput| {
            let thread_id = pages(&for_tool_input)
                .into_iter()
                .find(|p| p.identity == *input.page)
                .map(|p| p.thread_id());
            with_transcript(&for_tool_input, &input.page, thread_id, |t| {
                t.tool_input(input)
            });
        });
    // 前台命令跑着时的输出片段：只推不记，按页路由。
    let for_tool_output = inner.clone();
    let _ = inner
        .ctx
        .on(SESSION_TOOL_OUTPUT, move |output: &PageToolOutput| {
            let thread_id = pages(&for_tool_output)
                .into_iter()
                .find(|p| p.identity == *output.page)
                .map(|p| p.thread_id());
            with_transcript(&for_tool_output, &output.page, thread_id, |t| {
                t.tool_output(output)
            });
        });
    // 采样重试 / 自愈状态同样只推不记，按页实时更新 GUI 的等待提示。
    let for_retry = inner.clone();
    let _ = inner.ctx.on(SESSION_RETRY, move |retry: &PageRetry| {
        let thread_id = pages(&for_retry)
            .into_iter()
            .find(|p| p.identity == *retry.page)
            .map(|p| p.thread_id());
        with_transcript(&for_retry, &retry.page, thread_id, |t| {
            t.retry_status(retry.status.as_deref())
        });
    });
    // 队列事件载荷是 `()`，也不知道是哪一页的：挨页对账，序号没变的页不动。
    let for_perm = inner.clone();
    let _ = inner.ctx.on(PERMISSION_EVENT, move |_: &()| {
        for page in pages(&for_perm) {
            let Some(perms) = page.ctx.get::<Permissions>(PERMISSIONS) else {
                continue;
            };
            let front = perms.front_seq().zip(perms.front());
            with_transcript(&for_perm, &page.identity, Some(page.thread_id()), |t| {
                t.sync_permission(front, perms.last_resolve())
            });
        }
    });
    let for_ask = inner.clone();
    let _ = inner.ctx.on(ASK_EVENT, move |_: &()| {
        for page in pages(&for_ask) {
            let Some(ask) = page.ctx.get::<Ask>(ASK) else {
                continue;
            };
            with_transcript(&for_ask, &page.identity, Some(page.thread_id()), |t| {
                t.sync_interaction(ask.front_seq(), &ask)
            });
        }
    });
    let for_elicit = inner.clone();
    let _ = inner.ctx.on(MCP_ELICIT_EVENT, move |_: &()| {
        let Some(mcp) = for_elicit.ctx.get::<Mcp>(MCP) else {
            return;
        };
        let elicitation = mcp.elicitation();
        for page in pages(&for_elicit) {
            let who = Some(page.identity.as_str());
            let front = elicitation
                .front_seq_for(who)
                .zip(elicitation.front_for(who));
            with_transcript(&for_elicit, &page.identity, Some(page.thread_id()), |t| {
                t.sync_elicit(front)
            });
        }
    });
}

/// 子代理：它的对话事件投到它自己的 [`Transcript::for_child`]，状态变化推成父页上的
/// `subagent/updated`。都挂在启动它的那一页；那一页关了就不推。
fn listen_subagents(inner: &Arc<GatewayInner>) {
    let for_events = inner.clone();
    let _ = inner
        .ctx
        .on(SESSION_CHILD_EVENT, move |tagged: &ChildLogEvent| {
            let Some(sub) = for_events.ctx.get::<Subagents>(SUBAGENTS) else {
                return;
            };
            // 跟着换走的会话脱离了：这一页现在是别的会话，不投。
            let Some(snap) = sub
                .snapshot(&tagged.child)
                .filter(|s| !sub.is_detached(&s.id))
            else {
                return;
            };
            let Some(page) = pages(&for_events)
                .into_iter()
                .find(|p| p.identity == snap.parent)
            else {
                return;
            };
            let mut children = for_events.children.lock().unwrap();
            let t = children.entry(snap.id.clone()).or_insert_with(|| {
                let mut t = Transcript::for_child(
                    page.identity.clone(),
                    page.thread_id(),
                    snap.id.clone(),
                    for_events.events_tx.clone(),
                );
                // 续跑（`resume_from`）的孩子先灌了旧对话、没发事件：这条之前的都补上。
                let events = sub.events(&snap.id);
                if let Some(earlier) = events.len().checked_sub(1) {
                    t.replay(&events[..earlier], &[]);
                }
                t
            });
            t.set_thread_id(page.thread_id());
            t.ingest_log_with((*tagged.event).clone());
        });
    let for_changes = inner.clone();
    let _ = inner
        .ctx
        .on(SUBAGENT_CHANGED, move |changed: &SubagentChanged| {
            let Some(sub) = for_changes.ctx.get::<Subagents>(SUBAGENTS) else {
                return;
            };
            let Some(snap) = sub
                .snapshot(&changed.id)
                .filter(|s| !sub.is_detached(&s.id))
            else {
                return;
            };
            let Some(page) = pages(&for_changes)
                .into_iter()
                .find(|p| p.identity == snap.parent)
            else {
                return;
            };
            let events = sub.events(&snap.id);
            if !snap.running() {
                let mut children = for_changes.children.lock().unwrap();
                if let Some(t) = children.get_mut(&snap.id) {
                    t.close_child_turn(&crate::subagents::turn_status(&snap, &events));
                }
                // 收掉的子代理不会再说话：投影丢掉，之后的 `subagent/history` 按它的会话回放。
                if snap.done {
                    children.remove(&snap.id);
                }
            }
            let role = crate::subagents::role_label(&page.ctx, &snap.subagent_type);
            let agent = crate::subagents::with_approval(
                crate::subagents::info(&snap, &events, role),
                Some(&page.ctx),
            );
            with_transcript(&for_changes, &page.identity, Some(page.thread_id()), |t| {
                t.subagent_updated(agent)
            });
        });
}

/// 一轮文件改动的变化推成那一页上的 `turn/changes/updated`；那一页关了就不推。
fn listen_turn_changes(inner: &Arc<GatewayInner>) {
    let for_changes = inner.clone();
    let _ = inner.ctx.on(
        dock_spine::TURN_CHANGES_CHANGED,
        move |changed: &dock_spine::TurnChangesChanged| {
            let Some(page) = pages(&for_changes)
                .into_iter()
                .find(|p| p.identity == *changed.page)
            else {
                return;
            };
            let Some(service) = page
                .ctx
                .get::<dock_spine::TurnChanges>(dock_spine::TURN_CHANGES)
            else {
                return;
            };
            let summary = service.summary(&page.ctx, changed.ordinal);
            with_transcript(&for_changes, &page.identity, Some(page.thread_id()), |t| {
                if let Some(turn_id) = t.turn_id_at(changed.ordinal) {
                    let changes =
                        crate::handlers::turn_changes::changes_json(&turn_id, summary.as_ref());
                    t.turn_changes_updated(&turn_id, changes);
                }
            });
        },
    );
}

/// 插件卡片的变化推成那一页上的 `turn/cards/updated`；那一页关了就不推。
fn listen_turn_cards(inner: &Arc<GatewayInner>) {
    let for_cards = inner.clone();
    let _ = inner.ctx.on(
        dock_spine::TURN_CARDS_CHANGED,
        move |changed: &dock_spine::TurnCardsChanged| {
            let Some(page) = pages(&for_cards)
                .into_iter()
                .find(|p| p.identity == *changed.page)
            else {
                return;
            };
            let Some(service) = for_cards
                .ctx
                .get::<dock_spine::TurnCards>(dock_spine::TURN_CARDS)
            else {
                return;
            };
            let cards = service.at(&page.identity, changed.ordinal);
            with_transcript(&for_cards, &page.identity, Some(page.thread_id()), |t| {
                if let Some(turn_id) = t.turn_id_at(changed.ordinal) {
                    let cards = crate::handlers::turn_cards::cards_json(&cards);
                    t.turn_cards_updated(&turn_id, cards);
                }
            });
        },
    );
}

/// 后台任务的变化推成它归的那一页上的 `job/updated`（子代理起的归派它的那一页）；
/// 那一页关了就不推。
fn listen_jobs(inner: &Arc<GatewayInner>) {
    let for_changes = inner.clone();
    let _ = inner.ctx.on(
        dock_spine::JOB_CHANGED,
        move |changed: &dock_spine::JobChanged| {
            let Some(info) = for_changes
                .ctx
                .get::<dock_spine::Jobs>(dock_spine::JOBS)
                .and_then(|jobs| jobs.info(&changed.id))
            else {
                return;
            };
            let Some(owner) = crate::jobs::page_of(&for_changes.ctx, &info) else {
                return;
            };
            let Some(page) = pages(&for_changes)
                .into_iter()
                .find(|p| p.identity == owner)
            else {
                return;
            };
            let job = crate::jobs::info(&info);
            with_transcript(&for_changes, &page.identity, Some(page.thread_id()), |t| {
                t.job_updated(job)
            });
        },
    );
}

/// 工作流 run 的变化推成起它那一页上的 `workflow/updated`；那一页关了就不推。
fn listen_workflows(inner: &Arc<GatewayInner>) {
    let for_changes = inner.clone();
    let _ = inner.ctx.on(
        WORKFLOW_CHANGED,
        move |changed: &dock_spine::WorkflowChanged| {
            let Some(run) = crate::workflows::run(&for_changes.ctx, &changed.run_id) else {
                return;
            };
            let Some(page) = pages(&for_changes)
                .into_iter()
                .find(|p| p.identity == run.page)
            else {
                return;
            };
            let info = crate::workflows::info(&run);
            with_transcript(&for_changes, &page.identity, Some(page.thread_id()), |t| {
                t.workflow_updated(info)
            });
        },
    );
}
