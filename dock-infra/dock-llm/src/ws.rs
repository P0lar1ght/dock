//! OpenAI Responses API WebSocket v2 长连接与增量传输（借鉴 Codex `responses_websocket.rs` & `client.rs`）。
//!
//! 特性：
//! - 仅在模型配置 `use_websocket = true`（或 `DOCK_RESPONSES_WS=1`）且当前协议为 `Responses` 时尝试；
//! - 会话级（`session_id` / `identity`）连接复用：除 `input` 外参数一致、且当前 `input` 为上次发送前缀 +
//!   上轮模型输出项的严格扩展时，自动发送携带 `previous_response_id` 的增量请求；
//! - 握手失败、TLS 失败或首包前连接异常时，自动对该会话降级为常规 HTTP SSE（`FallbackToHttp`）。

use std::collections::{BTreeMap, HashMap};
use std::pin::Pin;
use std::sync::{Arc, LazyLock, Mutex};
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

use dock_base::config::AuthScheme;
use dock_base::llm_error::{classify_error_text, LlmFailureKind, SampleTelemetry};
use dock_base::stream_acc::StreamDelta;
use dock_base::types::LlmOutput;
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::TcpStream;
use tokio_rustls::client::TlsStream;
use tokio_rustls::rustls::pki_types::ServerName;
use tokio_rustls::TlsConnector;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::HeaderValue;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::WebSocketStream;
use tokio_util::sync::CancellationToken;

use super::{cut_short, is_content_delta, responses, LLM_USER_AGENT};

const RESPONSES_WS_BETA_HEADER: &str = "responses_websockets=2026-02-06";
const WS_CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

pub(crate) enum WsStream {
    Plain(TcpStream),
    Tls(Box<TlsStream<TcpStream>>),
}

impl AsyncRead for WsStream {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        match self.get_mut() {
            Self::Plain(s) => Pin::new(s).poll_read(cx, buf),
            Self::Tls(s) => Pin::new(s).poll_read(cx, buf),
        }
    }
}

impl AsyncWrite for WsStream {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        match self.get_mut() {
            Self::Plain(s) => Pin::new(s).poll_write(cx, buf),
            Self::Tls(s) => Pin::new(s).poll_write(cx, buf),
        }
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        match self.get_mut() {
            Self::Plain(s) => Pin::new(s).poll_flush(cx),
            Self::Tls(s) => Pin::new(s).poll_flush(cx),
        }
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        match self.get_mut() {
            Self::Plain(s) => Pin::new(s).poll_shutdown(cx),
            Self::Tls(s) => Pin::new(s).poll_shutdown(cx),
        }
    }
}

type WsConn = WebSocketStream<WsStream>;

struct CachedWsSession {
    conn: Option<WsConn>,
    ws_url: String,
    last_body: Option<Value>,
    last_response_id: Option<String>,
    last_output_items: Vec<Value>,
    disabled: bool,
    last_used: std::time::Instant,
}

static WS_SESSIONS: LazyLock<Mutex<HashMap<String, CachedWsSession>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// 缓存的会话连接闲置多久就丢掉（连同整份上一次请求体）。会话关掉不会来清它，长跑的
/// `dock serve` 里不收就是一直攒着的长连接和请求体。
const WS_IDLE_EVICT: Duration = Duration::from_secs(600);

fn evict_idle(map: &mut HashMap<String, CachedWsSession>) {
    map.retain(|_, entry| entry.last_used.elapsed() < WS_IDLE_EVICT);
}

/// 配了代理（`HTTPS_PROXY` / `ALL_PROXY`）就不走 WebSocket：这条路是直连的，会绕开代理
/// （出口审计、公司网关）。HTTP 那条由 reqwest 照代理走。只认环境变量；测试进程
/// （`DOCK_TEST_NO_PROXY=1`，见 `dock_base::http`）不走代理，也就不看。
fn proxy_configured() -> bool {
    if std::env::var_os(dock_base::http::TEST_NO_PROXY_ENV).is_some_and(|v| v == "1") {
        return false;
    }
    ["HTTPS_PROXY", "https_proxy", "ALL_PROXY", "all_proxy"]
        .iter()
        .any(|k| std::env::var(k).is_ok_and(|v| !v.trim().is_empty()))
}

pub(crate) enum WsOutcome {
    Done(LlmOutput, SampleTelemetry),
    Cancelled(LlmOutput),
    FallbackToHttp,
}

/// 将 `https://.../v1` + `responses` 转为 `wss://.../v1/responses`。
pub(crate) fn responses_ws_url(api_base: &str) -> Option<String> {
    let trimmed = api_base.trim().trim_end_matches('/');
    let base_ws = if let Some(rest) = trimmed.strip_prefix("https://") {
        format!("wss://{rest}")
    } else if let Some(rest) = trimmed.strip_prefix("http://") {
        format!("ws://{rest}")
    } else if trimmed.starts_with("wss://") || trimmed.starts_with("ws://") {
        trimmed.to_string()
    } else {
        return None;
    };
    Some(format!("{base_ws}/responses"))
}

/// 检查当前 `body` 是否适合对同一 WS 连接发增量 `response.create`。
pub(crate) fn build_ws_create_frame(
    previous_body: Option<&Value>,
    previous_response_id: Option<&str>,
    previous_output_items: &[Value],
    current_body: &Value,
) -> (Value, bool) {
    if let (Some(prev_body), Some(prev_id)) = (previous_body, previous_response_id) {
        if non_input_fields_match(prev_body, current_body) {
            if let (Some(prev_input), Some(curr_input)) = (
                prev_body.get("input").and_then(Value::as_array),
                current_body.get("input").and_then(Value::as_array),
            ) {
                let baseline_len = prev_input.len().saturating_add(previous_output_items.len());
                if curr_input.len() > baseline_len {
                    let prefix_matches = prev_input
                        .iter()
                        .chain(previous_output_items.iter())
                        .zip(curr_input.iter())
                        .all(|(a, b)| a == b);
                    if prefix_matches {
                        let mut frame = current_body.clone();
                        if let Some(obj) = frame.as_object_mut() {
                            obj.insert("type".into(), json!("response.create"));
                            obj.insert("previous_response_id".into(), json!(prev_id));
                            obj.insert(
                                "input".into(),
                                Value::Array(curr_input[baseline_len..].to_vec()),
                            );
                            obj.remove("stream");
                        }
                        return (frame, true);
                    }
                }
            }
        }
    }
    let mut frame = current_body.clone();
    if let Some(obj) = frame.as_object_mut() {
        obj.insert("type".into(), json!("response.create"));
        obj.remove("stream");
    }
    (frame, false)
}

fn non_input_fields_match(a: &Value, b: &Value) -> bool {
    const KEYS: &[&str] = &[
        "model",
        "instructions",
        "tools",
        "tool_choice",
        "parallel_tool_calls",
        "reasoning",
        "store",
        "include",
        "prompt_cache_key",
        "max_output_tokens",
    ];
    KEYS.iter().all(|k| a.get(*k) == b.get(*k))
}

#[derive(Default)]
struct TakenWsSession {
    conn: Option<WsConn>,
    last_body: Option<Value>,
    last_response_id: Option<String>,
    last_output_items: Vec<Value>,
}

fn take_session(session_key: &str, ws_url: &str) -> Result<TakenWsSession, ()> {
    let mut map = WS_SESSIONS.lock().unwrap();
    let Some(entry) = map.get_mut(session_key) else {
        return Ok(TakenWsSession::default());
    };
    if entry.disabled || entry.ws_url != ws_url {
        if entry.ws_url != ws_url {
            map.remove(session_key);
            return Ok(TakenWsSession::default());
        }
        return Err(());
    }
    Ok(TakenWsSession {
        conn: entry.conn.take(),
        last_body: entry.last_body.clone(),
        last_response_id: entry.last_response_id.clone(),
        last_output_items: entry.last_output_items.clone(),
    })
}

fn save_session(
    session_key: &str,
    ws_url: String,
    conn: WsConn,
    last_body: Value,
    last_response_id: Option<String>,
    last_output_items: Vec<Value>,
) {
    let mut map = WS_SESSIONS.lock().unwrap();
    evict_idle(&mut map);
    map.insert(
        session_key.to_string(),
        CachedWsSession {
            conn: Some(conn),
            ws_url,
            last_body: Some(last_body),
            last_response_id,
            last_output_items,
            disabled: false,
            last_used: std::time::Instant::now(),
        },
    );
}

fn mark_session_disabled(session_key: &str, ws_url: &str) {
    let mut map = WS_SESSIONS.lock().unwrap();
    evict_idle(&mut map);
    map.insert(
        session_key.to_string(),
        CachedWsSession {
            conn: None,
            ws_url: ws_url.to_string(),
            last_body: None,
            last_response_id: None,
            last_output_items: Vec::new(),
            disabled: true,
            last_used: std::time::Instant::now(),
        },
    );
}

fn drop_cached_connection(session_key: &str) {
    let mut map = WS_SESSIONS.lock().unwrap();
    if let Some(entry) = map.get_mut(session_key) {
        entry.conn = None;
        entry.last_body = None;
        entry.last_response_id = None;
        entry.last_output_items.clear();
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn try_sample_websocket(
    session_key: &str,
    api_base: &str,
    wire_model: &str,
    auth: AuthScheme,
    api_key: &str,
    routing_headers: &[(String, String)],
    extra_headers: &BTreeMap<String, String>,
    body: &Value,
    idle_timeout: Option<Duration>,
    cancel: Option<&CancellationToken>,
    request_build_ms: u64,
    on_delta: &mut (dyn FnMut(StreamDelta) + Send),
) -> WsOutcome {
    if proxy_configured() {
        return WsOutcome::FallbackToHttp;
    }
    let Some(ws_url) = responses_ws_url(api_base) else {
        return WsOutcome::FallbackToHttp;
    };
    let Ok(TakenWsSession {
        conn: cached_conn,
        last_body: prev_body,
        last_response_id: prev_id,
        last_output_items: prev_items,
    }) = take_session(session_key, &ws_url)
    else {
        return WsOutcome::FallbackToHttp;
    };

    let (mut conn, reused) = match cached_conn {
        Some(c) => (c, true),
        None => {
            let connect_fut = connect_ws(&ws_url, auth, api_key, routing_headers, extra_headers);
            let res = if let Some(cancel) = cancel {
                tokio::select! {
                    biased;
                    _ = cancel.cancelled() => return WsOutcome::Cancelled(LlmOutput::default()),
                    r = tokio::time::timeout(WS_CONNECT_TIMEOUT, connect_fut) => r,
                }
            } else {
                tokio::time::timeout(WS_CONNECT_TIMEOUT, connect_fut).await
            };
            match res {
                Ok(Ok(c)) => (c, false),
                Ok(Err(err)) => {
                    tracing::warn!(url = ws_url.as_str(), error = %err, "Responses WebSocket 连接失败，降级 HTTP SSE");
                    mark_session_disabled(session_key, &ws_url);
                    return WsOutcome::FallbackToHttp;
                }
                Err(_) => {
                    tracing::warn!(
                        url = ws_url.as_str(),
                        "Responses WebSocket 握手超时，降级 HTTP SSE"
                    );
                    mark_session_disabled(session_key, &ws_url);
                    return WsOutcome::FallbackToHttp;
                }
            }
        }
    };

    let (frame, incremental) = if reused {
        build_ws_create_frame(prev_body.as_ref(), prev_id.as_deref(), &prev_items, body)
    } else {
        build_ws_create_frame(None, None, &[], body)
    };
    let send_started = Instant::now();
    if let Err(err) = conn.send(Message::Text(frame.to_string().into())).await {
        drop_cached_connection(session_key);
        if reused {
            tracing::debug!(error = %err, "复用 WS 连接发送失败，尝试重连或降级 HTTP");
        } else {
            mark_session_disabled(session_key, &ws_url);
        }
        return WsOutcome::FallbackToHttp;
    }

    let mut acc = responses::Acc::new(wire_model);
    let mut emitted_output = false;
    let mut ttft_ms: Option<u64> = None;
    let mut completed_id: Option<String> = None;
    let mut completed_items: Vec<Value> = Vec::new();
    let mut keep_alive = false;

    loop {
        let next_msg = next_ws_frame(&mut conn, idle_timeout, cancel).await;
        match next_msg {
            WsPoll::Cancelled => {
                drop_cached_connection(session_key);
                return WsOutcome::Cancelled(cut_short(acc.finish()));
            }
            WsPoll::IdleTimedOut => {
                drop_cached_connection(session_key);
                if !emitted_output {
                    return WsOutcome::FallbackToHttp;
                }
                let secs = idle_timeout.map(|d| d.as_secs()).unwrap_or(0);
                let mut out = cut_short(acc.finish());
                if out.error.is_none() {
                    out.error = Some(format!(
                        "llm stream failed: WebSocket 流空闲超时（超过 {secs}s 未收到新数据）"
                    ));
                    out.failure_kind = Some(LlmFailureKind::Timeout);
                }
                return WsOutcome::Done(
                    out,
                    SampleTelemetry {
                        model: wire_model.to_string(),
                        transport: "ws/v2",
                        request_build_ms,
                        response_headers_ms: 0,
                        ttft_ms,
                        retries: 0,
                        compressed: false,
                        rate_limit: None,
                    },
                );
            }
            WsPoll::ClosedOrErr(reason) => {
                drop_cached_connection(session_key);
                if !emitted_output {
                    tracing::warn!(reason = reason.as_str(), "WS 首包前关闭，降级 HTTP SSE");
                    return WsOutcome::FallbackToHttp;
                }
                let mut out = cut_short(acc.finish());
                if out.error.is_none() {
                    out.error = Some(format!("llm stream failed: {reason}"));
                    out.failure_kind = Some(LlmFailureKind::Transport);
                }
                return WsOutcome::Done(
                    out,
                    SampleTelemetry {
                        model: wire_model.to_string(),
                        transport: "ws/v2",
                        request_build_ms,
                        response_headers_ms: 0,
                        ttft_ms,
                        retries: 0,
                        compressed: false,
                        rate_limit: None,
                    },
                );
            }
            WsPoll::Text(txt) => {
                let Ok(v) = serde_json::from_str::<Value>(&txt) else {
                    continue;
                };
                let kind = v["type"].as_str().unwrap_or("");
                for delta in acc.ingest_parsed(&v) {
                    if is_content_delta(&delta) {
                        emitted_output = true;
                        if ttft_ms.is_none() {
                            ttft_ms = Some(send_started.elapsed().as_millis() as u64);
                        }
                    }
                    on_delta(delta);
                }
                match kind {
                    "response.completed" | "response.incomplete" | "response.done" => {
                        completed_id = v["response"]["id"].as_str().map(str::to_string);
                        if let Some(arr) = v["response"]["output"].as_array() {
                            completed_items = arr.clone();
                        }
                        keep_alive = true;
                        break;
                    }
                    "response.failed" | "error" => {
                        break;
                    }
                    _ => {}
                }
            }
        }
    }

    let mut out = acc.finish();
    if let Some(ref err_msg) = out.error {
        if !emitted_output
            && (err_msg.contains("previous_response_id") || err_msg.contains("websocket"))
        {
            drop_cached_connection(session_key);
            return WsOutcome::FallbackToHttp;
        }
        out.failure_kind = Some(classify_error_text(err_msg));
    } else if keep_alive {
        save_session(
            session_key,
            ws_url,
            conn,
            body.clone(),
            completed_id,
            completed_items,
        );
    }

    let telemetry = SampleTelemetry {
        model: wire_model.to_string(),
        transport: if incremental { "ws/v2+inc" } else { "ws/v2" },
        request_build_ms,
        response_headers_ms: 0,
        ttft_ms,
        retries: 0,
        compressed: false,
        rate_limit: None,
    };
    WsOutcome::Done(out, telemetry)
}

async fn connect_ws(
    ws_url: &str,
    auth: AuthScheme,
    api_key: &str,
    routing_headers: &[(String, String)],
    extra_headers: &BTreeMap<String, String>,
) -> Result<WsConn, String> {
    let url = reqwest::Url::parse(ws_url).map_err(|e| format!("无效 WS URL: {e}"))?;
    let host = url.host_str().ok_or("WS URL 缺少 host")?.to_string();
    let is_tls = url.scheme() == "wss";
    let port = url.port_or_known_default().ok_or("WS URL 缺少端口")?;

    let tcp = TcpStream::connect((host.as_str(), port))
        .await
        .map_err(|e| format!("WS TCP 连接失败: {e}"))?;
    let _ = tcp.set_nodelay(true);
    let stream = if is_tls {
        let name = ServerName::try_from(host).map_err(|e| format!("WS 主机名不对: {e}"))?;
        let tls = TlsConnector::from(Arc::new(dock_base::tls::client_config()))
            .connect(name, tcp)
            .await
            .map_err(|e| format!("WS TLS 握手失败: {e}"))?;
        WsStream::Tls(Box::new(tls))
    } else {
        WsStream::Plain(tcp)
    };

    let mut req = ws_url
        .into_client_request()
        .map_err(|e| format!("构造 WS 握手请求失败: {e}"))?;
    let headers = req.headers_mut();
    if let Ok(ua) = HeaderValue::from_str(LLM_USER_AGENT) {
        headers.insert("user-agent", ua);
    }
    headers.insert(
        "openai-beta",
        HeaderValue::from_static(RESPONSES_WS_BETA_HEADER),
    );
    if !api_key.is_empty() {
        match auth {
            AuthScheme::Bearer => {
                if let Ok(val) = HeaderValue::from_str(&format!("Bearer {api_key}")) {
                    headers.insert("authorization", val);
                }
            }
            AuthScheme::XApiKey => {
                if let Ok(val) = HeaderValue::from_str(api_key) {
                    headers.insert("x-api-key", val);
                }
            }
        }
    }
    for (k, v) in routing_headers {
        if let (Ok(name), Ok(val)) = (
            tokio_tungstenite::tungstenite::http::header::HeaderName::from_bytes(k.as_bytes()),
            HeaderValue::from_str(v),
        ) {
            headers.insert(name, val);
        }
    }
    for (k, v) in extra_headers {
        if let (Ok(name), Ok(val)) = (
            tokio_tungstenite::tungstenite::http::header::HeaderName::from_bytes(k.as_bytes()),
            HeaderValue::from_str(v),
        ) {
            headers.insert(name, val);
        }
    }

    let (ws_stream, _) = tokio_tungstenite::client_async(req, stream)
        .await
        .map_err(|e| format!("WS 握手失败: {e}"))?;
    Ok(ws_stream)
}

enum WsPoll {
    Text(String),
    Cancelled,
    IdleTimedOut,
    ClosedOrErr(String),
}

async fn next_ws_frame(
    conn: &mut WsConn,
    idle_timeout: Option<Duration>,
    cancel: Option<&CancellationToken>,
) -> WsPoll {
    loop {
        let next = match (cancel, idle_timeout) {
            (Some(cancel), Some(idle)) => tokio::select! {
                biased;
                _ = cancel.cancelled() => return WsPoll::Cancelled,
                res = tokio::time::timeout(idle, conn.next()) => match res {
                    Ok(item) => item,
                    Err(_) => return WsPoll::IdleTimedOut,
                }
            },
            (Some(cancel), None) => tokio::select! {
                biased;
                _ = cancel.cancelled() => return WsPoll::Cancelled,
                item = conn.next() => item,
            },
            (None, Some(idle)) => match tokio::time::timeout(idle, conn.next()).await {
                Ok(item) => item,
                Err(_) => return WsPoll::IdleTimedOut,
            },
            (None, None) => conn.next().await,
        };
        match next {
            None => return WsPoll::ClosedOrErr("WebSocket 连接已关闭".into()),
            Some(Err(e)) => return WsPoll::ClosedOrErr(format!("WebSocket 读取失败: {e}")),
            Some(Ok(Message::Text(txt))) => return WsPoll::Text(txt.to_string()),
            Some(Ok(Message::Binary(bin))) => {
                if let Ok(txt) = String::from_utf8(bin.to_vec()) {
                    return WsPoll::Text(txt);
                }
            }
            Some(Ok(Message::Close(_))) => {
                return WsPoll::ClosedOrErr("WebSocket 对端主动关闭".into());
            }
            Some(Ok(Message::Ping(_) | Message::Pong(_) | Message::Frame(_))) => continue,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 回归：wss 以前在 macOS 上最高 TLS 1.2。对着只开 1.3 的服务器要谈到证书那一步
    /// （自签的、系统不信，照样拒绝），而不是卡在协议版本上。
    #[tokio::test(flavor = "multi_thread")]
    async fn wss_speaks_tls13_and_checks_the_certificate() {
        use tokio_rustls::rustls::{
            crypto::ring,
            pki_types::{PrivateKeyDer, PrivatePkcs8KeyDer},
            version::TLS13,
            ServerConfig,
        };
        let cert = rcgen::generate_simple_self_signed(vec!["localhost".to_string()]).unwrap();
        let key = PrivatePkcs8KeyDer::from(cert.signing_key.serialize_der());
        let config = ServerConfig::builder_with_provider(Arc::new(ring::default_provider()))
            .with_protocol_versions(&[&TLS13])
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(vec![cert.cert.der().clone()], PrivateKeyDer::Pkcs8(key))
            .unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            let (tcp, _) = listener.accept().await.unwrap();
            let _ = tokio_rustls::TlsAcceptor::from(Arc::new(config))
                .accept(tcp)
                .await;
        });
        let err = connect_ws(
            &format!("wss://localhost:{port}/v1/responses"),
            AuthScheme::Bearer,
            "sk-1",
            &[],
            &BTreeMap::new(),
        )
        .await
        .err()
        .expect("自签证书不能放行");
        assert!(err.contains("certificate"), "{err}");
        assert!(!err.contains("protocol version"), "{err}");
    }

    #[test]
    fn builds_incremental_frame_when_prefix_and_model_match() {
        let prev = json!({
            "model": "gpt-5",
            "instructions": "sys",
            "input": [{"type": "message", "role": "user", "content": "hi"}]
        });
        let prev_output = vec![
            json!({"type": "message", "role": "assistant", "content": [{"type":"output_text","text":"hello"}]}),
        ];
        let curr = json!({
            "model": "gpt-5",
            "instructions": "sys",
            "input": [
                {"type": "message", "role": "user", "content": "hi"},
                {"type": "message", "role": "assistant", "content": [{"type":"output_text","text":"hello"}]},
                {"type": "message", "role": "user", "content": "next"}
            ]
        });
        let (frame, inc) = build_ws_create_frame(Some(&prev), Some("resp_1"), &prev_output, &curr);
        assert!(inc);
        assert_eq!(frame["type"], "response.create");
        assert_eq!(frame["previous_response_id"], "resp_1");
        assert_eq!(frame["input"].as_array().unwrap().len(), 1);
        assert_eq!(frame["input"][0]["content"], "next");
    }

    #[test]
    fn falls_back_to_full_frame_when_instructions_change() {
        let prev = json!({
            "model": "gpt-5",
            "instructions": "sys v1",
            "input": [{"role": "user", "content": "hi"}]
        });
        let curr = json!({
            "model": "gpt-5",
            "instructions": "sys v2",
            "input": [{"role": "user", "content": "hi"}, {"role": "user", "content": "next"}]
        });
        let (frame, inc) = build_ws_create_frame(Some(&prev), Some("resp_1"), &[], &curr);
        assert!(!inc);
        assert!(frame.get("previous_response_id").is_none());
        assert_eq!(frame["input"].as_array().unwrap().len(), 2);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn ws_reuses_connection_and_sends_incremental_second_turn() {
        use tokio::net::TcpListener;
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let received = std::sync::Arc::new(Mutex::new(Vec::<Value>::new()));
        let received_bg = received.clone();

        let server = tokio::spawn(async move {
            let (tcp, _) = listener.accept().await.unwrap();
            let mut ws = tokio_tungstenite::accept_async(tcp).await.unwrap();
            // 第 1 帧全量 -> 回 resp_1
            if let Some(Ok(Message::Text(txt))) = ws.next().await {
                let v: Value = serde_json::from_str(&txt).unwrap();
                received_bg.lock().unwrap().push(v);
                let _ = ws
                    .send(Message::Text(
                        json!({"type": "response.output_text.delta", "delta": "ans1"})
                            .to_string()
                            .into(),
                    ))
                    .await;
                let _ = ws
                    .send(Message::Text(
                        json!({
                            "type": "response.completed",
                            "response": {
                                "id": "resp_1",
                                "output": [{"type": "message", "role": "assistant", "content": [{"type": "output_text", "text": "ans1"}]}]
                            }
                        })
                        .to_string()
                        .into(),
                    ))
                    .await;
            }
            // 第 2 帧应当在同一个 WS 连接上只发增量
            if let Some(Ok(Message::Text(txt))) = ws.next().await {
                let v: Value = serde_json::from_str(&txt).unwrap();
                received_bg.lock().unwrap().push(v);
                let _ = ws
                    .send(Message::Text(
                        json!({"type": "response.output_text.delta", "delta": "ans2"})
                            .to_string()
                            .into(),
                    ))
                    .await;
                let _ = ws
                    .send(Message::Text(
                        json!({
                            "type": "response.completed",
                            "response": {"id": "resp_2", "output": []}
                        })
                        .to_string()
                        .into(),
                    ))
                    .await;
            }
        });

        let api_base = format!("http://{addr}/v1");
        let extra = BTreeMap::new();
        let body1 = json!({
            "model": "gpt-5",
            "instructions": "sys",
            "input": [{"role": "user", "content": "q1"}]
        });
        let r1 = try_sample_websocket(
            "ws-test-sess",
            &api_base,
            "gpt-5",
            AuthScheme::Bearer,
            "sk-1",
            &[],
            &extra,
            &body1,
            Some(Duration::from_secs(5)),
            None,
            1,
            &mut |_| {},
        )
        .await;
        let WsOutcome::Done(out1, tel1) = r1 else {
            panic!("first ws turn failed");
        };
        assert_eq!(out1.text, "ans1");
        assert_eq!(tel1.transport, "ws/v2");

        let body2 = json!({
            "model": "gpt-5",
            "instructions": "sys",
            "input": [
                {"role": "user", "content": "q1"},
                {"type": "message", "role": "assistant", "content": [{"type": "output_text", "text": "ans1"}]},
                {"role": "user", "content": "q2"}
            ]
        });
        let r2 = try_sample_websocket(
            "ws-test-sess",
            &api_base,
            "gpt-5",
            AuthScheme::Bearer,
            "sk-1",
            &[],
            &extra,
            &body2,
            Some(Duration::from_secs(5)),
            None,
            1,
            &mut |_| {},
        )
        .await;
        server.abort();
        let WsOutcome::Done(out2, tel2) = r2 else {
            panic!("second ws turn failed");
        };
        assert_eq!(out2.text, "ans2");
        assert_eq!(tel2.transport, "ws/v2+inc");

        let frames = received.lock().unwrap();
        assert_eq!(frames.len(), 2);
        assert!(frames[0].get("previous_response_id").is_none());
        assert_eq!(frames[1]["previous_response_id"], "resp_1");
        assert_eq!(frames[1]["input"].as_array().unwrap().len(), 1);
        assert_eq!(frames[1]["input"][0]["content"], "q2");
    }
}
