//! JSON-RPC WebSocket at `/api/ws`.

use std::sync::Arc;

use axum::extract::ws::CloseFrame;
use axum::extract::ws::{Message, WebSocket};
use axum::extract::{State, WebSocketUpgrade};
use axum::http::HeaderMap;
use axum::response::Response;
use dock_spine::{McpAppViews, MCP_APP_VIEWS};
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use tokio::sync::{mpsc, oneshot, watch, Mutex};

use crate::devices::{self, Device};
use crate::handle::GatewayHandle;
use crate::handlers::browser_view::{self, BrowserViews};
use crate::handlers::desktop_view::{self, DesktopViews};
use crate::http::AppState;
use crate::pairing::IssuedTicket;
use crate::protocol::{self, RpcError};
use crate::rpc;

pub async fn upgrade(
    ws: WebSocketUpgrade,
    headers: HeaderMap,
    State(state): State<AppState>,
) -> Response {
    let origin = headers
        .get(axum::http::header::ORIGIN)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();
    ws.on_upgrade(move |socket| handle_socket(socket, state.gateway, origin))
}

/// 发往这条连接的一条消息。画面帧带「写出去了」的回执：写完才让 Chrome 发下一帧，
/// 慢客户端不会在这里攒出一长串帧（见 [`browser_view`]）。
pub(crate) enum Outgoing {
    Text(String),
    Frame {
        text: String,
        written: oneshot::Sender<()>,
    },
    /// 服务端主动断开（设备被撤销、鉴权失败太多次）。
    Close {
        code: u16,
        reason: &'static str,
    },
}

/// 同一条连接鉴权失败这么多次就断开（反向代理那头再做全局限速）。
const MAX_FAILED_AUTH: u32 = 5;
/// 连着的设备多久复查一次有没有被撤销。
const DEVICE_RECHECK: std::time::Duration = std::time::Duration::from_secs(2);
/// 断开原因的 WebSocket 关闭码（4000–4999 留给应用）。
const CLOSE_REVOKED: u16 = 4401;
const CLOSE_TOO_MANY_ATTEMPTS: u16 = 4429;

/// 这条连接凭什么进来的。
enum Auth {
    /// 本机配对 / `dock serve` 父进程给的一次性 ticket，绑 Origin。
    Ticket(IssuedTicket),
    /// 设备令牌（远程客户端），不绑 Origin。
    Device(Device),
}

impl Auth {
    fn application(&self) -> String {
        match self {
            Self::Ticket(t) => t.application.clone(),
            Self::Device(d) => format!("device:{}", d.name),
        }
    }

    fn origin(&self, connection_origin: &str) -> String {
        match self {
            Self::Ticket(t) => t.origin.clone(),
            Self::Device(_) => connection_origin.to_string(),
        }
    }

    /// 设置页方法只认受信连接：`dock serve` 交给父进程的 ticket，和设备令牌。
    /// 设备令牌本来就能跑命令、读写工作区，让它改设置不多给能力；远程 GUI 的设置页
    /// 改的就是远端这台 Dock。配对来的网页仍然不受信。
    fn trusted(&self) -> bool {
        match self {
            Self::Ticket(t) => t.trusted,
            Self::Device(_) => true,
        }
    }
}

/// 改配置的方法（能写 MCP 启动命令 = 能在本机跑程序）挡掉配对来的网页。
fn settings_gate(
    auth: Option<&Auth>,
    gateway: &GatewayHandle,
    method: &str,
    params: &Value,
) -> Result<(), RpcError> {
    // 桌面操作是核心方法，登记不进方法表，策略要在这里单独认。
    // `open` / `close` 仍给配对页只读画面；列窗口、钉住、点击按键只认受信连接。
    let desktop_control = matches!(
        method,
        protocol::DESKTOP_VIEW_WINDOWS | protocol::DESKTOP_VIEW_PIN | protocol::DESKTOP_VIEW_INPUT
    );
    // 工作流目录带整段脚本，`cwd` 能填任意绝对路径（读那个项目的 `.dock/workflows`）：
    // 和 `fs/read` 的绝对路径一样，配对来的网页不给。
    let workflow_catalog = method == protocol::WORKFLOW_CATALOG;
    // `fs/read` 的绝对路径和 `~` 能读到工作区外任意进程打得开的文件：配对来的网页只看工作区。
    // `fs/read` 是插件方法，这里只拦，不分派（别写成 `method == …`：那是核心方法分支的写法）。
    let outside_read = matches!(method, protocol::FS_READ)
        && params.get("path").and_then(Value::as_str).is_some_and(|p| {
            let p = p.trim();
            p.starts_with('~') || std::path::Path::new(p).is_absolute()
        });
    // 定时任务设成「始终允许」：落盘、跨重启，之后每一轮都在没人看着时放宽权限门
    // （同 `subagent/approval/set` 的 `auto`）。配对来的网页只能选询问 / 智能授权。
    let unattended_allow = matches!(
        method,
        protocol::SCHEDULE_CREATE | protocol::SCHEDULE_UPDATE
    ) && params.get("approval").and_then(Value::as_str) == Some("auto");
    if (desktop_control
        || workflow_catalog
        || outside_read
        || unattended_allow
        || crate::methods::policy_of(gateway, method).trusted_only)
        && !auth.is_some_and(Auth::trusted)
    {
        return Err(RpcError::app(
            "forbidden",
            "这个操作只对桌面 GUI 和设备令牌开放",
        ));
    }
    Ok(())
}

pub(crate) type OutTx = mpsc::UnboundedSender<Outgoing>;

struct Conn {
    gateway: GatewayHandle,
    origin: String,
    auth: Option<Auth>,
    failed_auth: u32,
    /// 置上就断开这条连接（`handle_socket` 盯着它）。
    kick: watch::Sender<Option<(u16, &'static str)>>,
    initialized: bool,
    connection_lease_id: Option<String>,
    /// 分页身份 → 这条连接订阅时用的 `threadId`。
    subscribed: crate::handlers::thread::Subscriptions,
}

impl Drop for Conn {
    /// 连接没了：它订阅的页少一个看的人（没人要的空页兜底按这个算，见 `reap_drafts`）。
    fn drop(&mut self) {
        for identity in self.subscribed.keys() {
            self.gateway.unwatch(identity);
        }
    }
}

async fn handle_socket(socket: WebSocket, gateway: GatewayHandle, origin: String) {
    let (mut sink, mut stream) = socket.split();
    let (out_tx, mut out_rx) = mpsc::unbounded_channel::<Outgoing>();
    // 连接级：断开时随它一起丢掉，推送任务全部中止。
    let views = Arc::new(BrowserViews::default());
    let desktops = Arc::new(DesktopViews::default());
    let (kick, mut kicked) = watch::channel(None);
    let conn = Arc::new(Mutex::new(Conn {
        gateway: gateway.clone(),
        origin,
        auth: None,
        failed_auth: 0,
        kick,
        initialized: false,
        connection_lease_id: None,
        subscribed: Default::default(),
    }));

    let writer = tokio::spawn(async move {
        while let Some(msg) = out_rx.recv().await {
            let (text, written) = match msg {
                Outgoing::Text(text) => (text, None),
                Outgoing::Frame { text, written } => (text, Some(written)),
                Outgoing::Close { code, reason } => {
                    let frame = CloseFrame {
                        code,
                        reason: reason.into(),
                    };
                    let _ = sink.send(Message::Close(Some(frame))).await;
                    break;
                }
            };
            if sink.send(Message::Text(text.into())).await.is_err() {
                break;
            }
            if let Some(written) = written {
                let _ = written.send(());
            }
        }
    });

    let mut events_rx = gateway.subscribe_transcript();
    let mut notices_rx = gateway.subscribe_notices();
    let fanout = {
        let conn = conn.clone();
        let out_tx = out_tx.clone();
        tokio::spawn(async move {
            loop {
                let received = tokio::select! {
                    event = events_rx.recv() => event,
                    notice = notices_rx.recv() => {
                        // 连接级推送：初始化过就发，不看订阅。只推受信连接的，配对网页收不到。
                        match notice {
                            Ok(mut notice) => {
                                let trusted_only = notice
                                    .as_object_mut()
                                    .and_then(|o| o.remove(crate::methods::TRUSTED_ONLY_MARK))
                                    .is_some();
                                let send = {
                                    let c = conn.lock().await;
                                    c.initialized
                                        && (!trusted_only || c.auth.as_ref().is_some_and(Auth::trusted))
                                };
                                if send {
                                    let _ = out_tx.send(Outgoing::Text(notice.to_string()));
                                }
                            }
                            Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                            Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                        }
                        continue;
                    }
                };
                match received {
                    Ok(event) => {
                        // 按页匹配订阅，推送时用这条连接订阅时的 `threadId`。
                        let alias = {
                            let c = conn.lock().await;
                            c.initialized
                                .then(|| c.subscribed.get(&event.page).cloned())
                                .flatten()
                        };
                        if let Some(alias) = alias {
                            let _ = out_tx
                                .send(Outgoing::Text(event.as_notification_as(&alias).to_string()));
                        }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                }
            }
        })
    };

    loop {
        let msg = tokio::select! {
            msg = stream.next() => msg,
            _ = kicked.changed() => {
                if let Some((code, reason)) = *kicked.borrow() {
                    let _ = out_tx.send(Outgoing::Close { code, reason });
                }
                break;
            }
        };
        let Some(Ok(msg)) = msg else {
            break;
        };
        let Message::Text(text) = msg else {
            continue;
        };
        // 要调模型的方法、挂浏览器画面另起任务：不能占着连接锁等好几秒。
        if let Some(job) = detached(&conn, &gateway, &views, &desktops, &out_tx, &text).await {
            let out_tx = out_tx.clone();
            tokio::spawn(async move {
                let _ = out_tx.send(Outgoing::Text(job.await));
            });
            continue;
        }
        let reply = dispatch_text(&conn, &text).await;
        if let Some(reply) = reply {
            if out_tx.send(Outgoing::Text(reply)).is_err() {
                break;
            }
        }
    }
    fanout.abort();
    // 这条连接报上来的 MCP App 界面工具一并收回（在等它回结果的调用马上报错）。
    if let Some(lease) = conn.lock().await.connection_lease_id.clone() {
        if let Some(views) = gateway.ctx().get::<McpAppViews>(MCP_APP_VIEWS) {
            views.drop_lease(&lease);
        }
    }
    drop(views);
    drop(desktops);
    drop(out_tx);
    let _ = writer.await;
}

/// [`rpc::is_detached`] 与 `browser/view/*` 的请求：锁里只查鉴权、拿网关句柄，放锁后
/// 再跑。不是这类请求（或没法解析）回 `None`，照常走 [`dispatch_text`]。
async fn detached(
    conn: &Arc<Mutex<Conn>>,
    gateway: &GatewayHandle,
    views: &Arc<BrowserViews>,
    desktops: &Arc<DesktopViews>,
    out: &OutTx,
    text: &str,
) -> Option<impl std::future::Future<Output = String>> {
    let value: Value = serde_json::from_str(text).ok()?;
    let method = value.get("method").and_then(Value::as_str)?.to_string();
    let viewing = browser_view::is_browser_view(&method);
    let desktop = desktop_view::is_desktop_view(&method);
    // 连接上的网关句柄建连后不变，这里不用为了它去拿连接锁。
    if !viewing && !desktop && !rpc::is_detached(gateway, &method) {
        return None;
    }
    let views = views.clone();
    let desktops = desktops.clone();
    let out = out.clone();
    let id = value.get("id").cloned();
    let params = value.get("params").cloned().unwrap_or(json!({}));
    // 先后要在这里定：下面的 future 各自开任务，开跑的先后不保证。
    let order = if viewing {
        views.order(&method, &params)
    } else {
        browser_view::Order::None
    };
    let desktop_order = if desktop {
        desktops.order(&method, &params)
    } else {
        desktop_view::DesktopOrder::None
    };
    let ready = {
        let c = conn.lock().await;
        if c.auth.is_none() {
            Err(RpcError::app(
                "unauthenticated",
                "connection/authenticate is required",
            ))
        } else if !c.initialized {
            Err(RpcError::app(
                "not_initialized",
                "initialize is required after authenticate",
            ))
        } else {
            settings_gate(c.auth.as_ref(), &c.gateway, &method, &params).map(|()| c.gateway.clone())
        }
    };
    Some(async move {
        let result = match ready {
            Ok(gateway) if viewing => {
                browser_view::dispatch(&gateway, &views, &out, &method, params, order).await
            }
            Ok(gateway) if desktop => {
                desktop_view::dispatch(&gateway, &desktops, &out, &method, params, desktop_order)
                    .await
            }
            Ok(gateway) => rpc::dispatch_detached(gateway, &method, params).await,
            Err(e) => Err(e),
        };
        match result {
            Ok(result) => json!({ "id": id.unwrap_or(Value::Null), "result": result }).to_string(),
            Err(err) => rpc_error_frame(id, err),
        }
    })
}

async fn dispatch_text(conn: &Arc<Mutex<Conn>>, text: &str) -> Option<String> {
    let value: Value = serde_json::from_str(text).ok()?;
    let id = value.get("id").cloned();
    let method = value.get("method").and_then(Value::as_str).unwrap_or("");
    let params = value.get("params").cloned().unwrap_or(json!({}));
    if method.is_empty() {
        return Some(rpc_error_frame(
            id,
            RpcError::invalid_params("method is required"),
        ));
    }
    let result = {
        let mut c = conn.lock().await;
        dispatch_locked(&mut c, method, params).await
    };
    match result {
        Ok(result) => id.map(|id| json!({ "id": id, "result": result }).to_string()),
        Err(err) => Some(rpc_error_frame(id, err)),
    }
}

/// 绑在这条连接上的插件方法（如界面工具：断开时收回）：`connectionLeaseId` 由网关按连接填，
/// 不信客户端给的。方法体还是插件的，这里只改参数；它们不能登记成 detached——那条路拿不到连接。
const CONNECTION_BOUND: &[&str] = &[protocol::MCP_APP_VIEW_EXPOSE];

async fn dispatch_locked(
    conn: &mut Conn,
    method: &str,
    mut params: Value,
) -> Result<Value, RpcError> {
    if method == protocol::CONNECTION_AUTHENTICATE {
        return authenticate(conn, &params);
    }
    if conn.auth.is_none() {
        return Err(RpcError::app(
            "unauthenticated",
            "connection/authenticate is required",
        ));
    }
    if method == protocol::INITIALIZE {
        let auth = conn.auth.as_ref().unwrap();
        let (application, origin) = (auth.application(), auth.origin(&conn.origin));
        conn.initialized = true;
        let lease = uuid::Uuid::new_v4().to_string();
        conn.connection_lease_id = Some(lease.clone());
        return Ok(json!({
            "ok": true,
            "serverInfo": {
                "name": protocol::SERVER_NAME,
                "version": protocol::SERVER_VERSION
            },
            "protocolVersion": protocol::PROTOCOL_VERSION,
            "capabilities": protocol::capabilities_object(),
            "connection": {
                "application": application,
                "origin": origin,
                "defaultWorkspaceId": protocol::DEFAULT_WORKSPACE_ID,
                "connectionLeaseId": lease,
                "listen": conn.gateway.listen_addr().to_string(),
                "companion": companion_json(&conn.gateway.companion_status())
            }
        }));
    }
    if method == protocol::IMAGE_INPUTS_SYNC {
        let lease = conn.connection_lease_id.clone().ok_or_else(|| {
            RpcError::app(
                "not_initialized",
                "initialize is required after authenticate",
            )
        })?;
        return Ok(json!({
            "connectionLeaseId": lease,
            "limitsVersion": protocol::IMAGE_INPUTS_LIMITS_VERSION
        }));
    }
    if !conn.initialized {
        return Err(RpcError::app(
            "not_initialized",
            "initialize is required after authenticate",
        ));
    }
    settings_gate(conn.auth.as_ref(), &conn.gateway, method, &params)?;
    if CONNECTION_BOUND.contains(&method) {
        if let Some(obj) = params.as_object_mut() {
            match &conn.connection_lease_id {
                Some(lease) => obj.insert("connectionLeaseId".into(), json!(lease)),
                None => obj.remove("connectionLeaseId"),
            };
        }
    }
    rpc::dispatch(conn.gateway.clone(), method, params, &mut conn.subscribed).await
}

/// `connection/authenticate { token }`（设备令牌）或 `{ ticket }`（本机配对 / `dock serve`）。
/// 远程网关只认前者。失败太多次断开连接。
fn authenticate(conn: &mut Conn, params: &Value) -> Result<Value, RpcError> {
    let token = params.get("token").and_then(Value::as_str);
    let result = match token {
        Some(token) => devices::verify(token)
            .map(Auth::Device)
            .ok_or_else(|| RpcError::app("unauthenticated", "设备令牌无效或已撤销")),
        None if conn.gateway.is_remote() => Err(RpcError::app(
            "unauthenticated",
            "远程网关只认设备令牌：connection/authenticate { token }",
        )),
        None => {
            let ticket = params.get("ticket").and_then(Value::as_str).unwrap_or("");
            conn.gateway
                .authenticate(ticket, &conn.origin)
                .map(Auth::Ticket)
                .map_err(|e| RpcError::app(e.code, e.message))
        }
    };
    match result {
        Ok(auth) => {
            if let Auth::Device(device) = &auth {
                if conn.gateway.is_remote() {
                    eprintln!("dock gateway: 设备「{}」已连接", device.name);
                }
                watch_device(device.id.clone(), conn.kick.clone());
            }
            conn.auth = Some(auth);
            conn.failed_auth = 0;
            Ok(json!({ "ok": true }))
        }
        Err(err) => {
            conn.failed_auth += 1;
            if conn.failed_auth >= MAX_FAILED_AUTH {
                let _ = conn
                    .kick
                    .send(Some((CLOSE_TOO_MANY_ATTEMPTS, "too many failed attempts")));
            }
            Err(err)
        }
    }
}

/// 设备被撤销就断开它的连接。连接没了（watch 的接收端丢了）任务自己结束。
fn watch_device(id: String, kick: watch::Sender<Option<(u16, &'static str)>>) {
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(DEVICE_RECHECK).await;
            if kick.is_closed() {
                return;
            }
            if !devices::is_active(&id) {
                let _ = kick.send(Some((CLOSE_REVOKED, "device revoked")));
                return;
            }
        }
    });
}

fn rpc_error_frame(id: Option<Value>, err: RpcError) -> String {
    json!({
        "id": id.unwrap_or(Value::Null),
        "error": err.into_value()
    })
    .to_string()
}

fn companion_json(status: &dock_spine::CompanionStatus) -> Value {
    match status {
        dock_spine::CompanionStatus::Stopped => json!({
            "status": "stopped",
            "listening": false
        }),
        dock_spine::CompanionStatus::Listening(addr) => json!({
            "status": "listening",
            "address": addr.to_string()
        }),
        dock_spine::CompanionStatus::Failed { addr, error } => json!({
            "status": "failed",
            "address": addr.to_string(),
            "error": error
        }),
    }
}
