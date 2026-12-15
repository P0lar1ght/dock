//! Dock 的模型网关：把一次采样请求按 `[model.<id>]` 的协议发出去，把流式回包解析回
//! [`StreamDelta`]。三条 wire：Responses（默认）、chat/completions、Anthropic Messages；
//! 订阅通道（`auth = "..."`）向 `dock-auth` 的 [`AuthManager`] 要 token、按通道策略改写
//! 请求体。**不含插件**：spine 的 `llm/http.rs` 把它接成 `"llm"` 的 HTTP 采样器，经
//! [`SampleHost`] 给出这一页的会话信息与取消信号。
//!
//! 另有 [`catalog`]（models.dev 目录）与 [`probe`]（试连上游、列模型）。

mod cache_debug;
pub mod catalog;
mod circuit_breaker;
mod compression;
mod messages;
pub mod prewarm;
pub mod probe;
mod responses;
mod retry;
pub mod systemone;
mod tool_images;
mod ws;

use std::time::{Duration, Instant};

use futures_util::StreamExt;
use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;

use dock_auth::AuthManager;
use dock_base::auth::{AuthError, WirePolicy};
use dock_base::chat_chunk::ChatCompletionChunk;
use dock_base::config::{self, ApiBackend, AuthScheme};
use dock_base::llm_error::{
    classify_error_text, classify_http_failure, parse_rate_limit_headers, parse_retry_after,
    LlmFailureKind, RateLimitHint, SampleRetryNotice, SampleTelemetry,
};
use dock_base::stream_acc::{take_sse_data, ChatStreamAcc, StreamDelta};
use dock_base::types::{
    LlmOutput, LogEvent, PromptRequest, ToolCall, UserImage, INTERRUPTED_TOOL_RESULT,
};

/// HTTP `User-Agent` for LLM calls. Gateways that key the App column off UA
/// see `dock/<version>` instead of `reqwest/0.12`.
const LLM_USER_AGENT: &str = concat!("dock/", env!("CARGO_PKG_VERSION"));

/// 一次采样的配置：模型、运行时开关、全局兜底地址 / 密钥、鉴权服务。宿主每次现查现填。
#[derive(Clone, Default)]
pub struct SampleConfig {
    /// 这次用的模型 id（委派点名的、这一页的，或兜底的）。
    pub model: String,
    /// 这一页的运行时开关；没有设置时 `None`（按模型目录的默认）。
    pub runtime: Option<Runtime>,
    /// 这次委派点名的强度 / 输出上限。
    pub over: Option<Override>,
    /// `[model.<id>]` 没写自己的地址时用的全局地址与密钥。
    pub fallback_base: String,
    pub fallback_key: String,
    /// 订阅通道要的鉴权服务；没挂就 `None`（走订阅通道的模型会报没挂上）。
    pub auth: Option<AuthManager>,
}

/// 这一页的运行时开关（`"settings"`）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Runtime {
    pub thinking: bool,
    /// 运行时强度（`/model` 或设置里选的）；空 = 没选。
    pub effort: String,
    /// 当前协议（`/protocol`），已对着目录校过。
    pub backend: ApiBackend,
}

/// 这次委派点名的采样覆写（workflow 脚本的 `agent(effort:, max_output_tokens:)`，
/// 或错误恢复链的 `strip_images`）。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Override {
    pub effort: Option<String>,
    pub max_output_tokens: Option<u32>,
    /// 错误恢复时强制剥离图片（413 / 图片解析错误降级重试）。
    pub strip_images: bool,
}

/// 采样向宿主要的东西：这是**谁的**会话（图片、会话 id、身份）、怎么取消、上游给的
/// 粘性路由令牌存在哪（只活一轮）。都有缺省：什么都不接的宿主照样能发请求。
pub trait SampleHost: Send + Sync {
    /// 这次请求的模型的上下文窗口（发请求前告诉宿主，顶栏 / 自动压缩用）。
    fn set_window(&self, _window: u64) {}
    /// 用户消息里的图片（按用户消息的先后）。
    fn user_images(&self) -> Vec<Vec<UserImage>> {
        Vec::new()
    }
    /// 订阅通道的会话 id（会话头、`prompt_cache_key`）；还没落盘的会话是空串。
    fn upstream_session_id(&self) -> String {
        String::new()
    }
    /// 日志里的会话身份（`DOCK_CACHE_DEBUG` 按它分开比前缀）。
    fn identity(&self) -> String {
        "?".into()
    }
    /// 这一轮的取消信号（Stop）。
    fn cancel(&self) -> Option<CancellationToken> {
        None
    }
    /// 这一轮里 `key` 那一家给过的粘性路由令牌。
    fn routing_token(&self, _key: &str) -> Option<String> {
        None
    }
    /// 记下这一轮上游给的粘性路由令牌（一轮里只认第一次给的）。
    fn remember_routing_token(&self, _key: &str, _value: &str) {}
    /// 记录本次采样的传输与延迟遥测指标。
    fn record_telemetry(&self, _telemetry: SampleTelemetry) {}
    /// 汇报本次采样触发的重试或自愈等待状态（仅用于 UI 状态提示）。
    fn on_retry(&self, _notice: &SampleRetryNotice) {}
    /// 这次请求走订阅通道用的账号。失败后轮换要冷却的是它，不是失败处理时的活动账号
    /// （并发的另一页可能已经换过了）。
    fn note_account(&self, _provider: &str, _account_id: &str) {}
}

/// 什么也不接的宿主。
pub struct NoHost;

impl SampleHost for NoHost {}

/// 一次请求的模型侧参数。能力与默认值来自 `[model.<id>]`，运行时开关（思考
/// 开 / 关、当前强度）来自 `"settings"`。
///
/// 缺省一律是**不发这个字段**，让上游用自己的默认：harness 替所有模型猜一个
/// 值（"medium"、16384、按名字判断能不能读图）正是不同模型报错的来源。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum Reasoning {
    /// `reasoning = false`：这个模型没有推理档，一个相关字段都不发。发
    /// `effort: "none"` 对它同样是未知字段，照样 400。
    Unsupported,
    /// 支持推理，但用户关了思考：显式告诉上游别想。
    Off,
    /// 开着。`effort` 为空 = 不指定强度，用上游默认。
    #[default]
    On,
}

#[derive(Debug, Clone, Default)]
pub struct WireParams {
    pub reasoning: Reasoning,
    /// 只在 [`Reasoning::On`] 时有意义；空 = 不发。
    pub effort: String,
    /// None = 不发（Messages 后端另有必填兜底）。
    pub max_output_tokens: Option<u32>,
    /// false = 图片不进请求体。
    pub images: bool,
}

impl WireParams {
    pub fn resolve(
        choice: Option<&config::ModelChoice>,
        settings: Option<&Runtime>,
        over: Option<&Override>,
    ) -> Self {
        let thinking = settings.is_none_or(|s| s.thinking);
        let reasoning = if !choice.is_none_or(config::ModelChoice::supports_reasoning) {
            Reasoning::Unsupported
        } else if thinking {
            Reasoning::On
        } else {
            Reasoning::Off
        };
        // 这次委派点名的强度最优先（workflow 脚本的 `agent(effort:)`），其次是
        // 运行时强度（用户在 /model 或设置里选过），最后才是该模型的默认。
        let effort = match reasoning {
            Reasoning::On => over
                .and_then(|o| o.effort.clone())
                .filter(|e| !e.is_empty())
                .or_else(|| settings.map(|s| s.effort.clone()).filter(|e| !e.is_empty()))
                .or_else(|| choice.map(config::ModelChoice::default_effort))
                .unwrap_or_default(),
            _ => String::new(),
        };
        let images = if over.is_some_and(|o| o.strip_images) {
            false
        } else {
            choice.is_none_or(config::ModelChoice::accepts_images)
        };
        Self {
            reasoning,
            effort,
            max_output_tokens: over
                .and_then(|o| o.max_output_tokens)
                .or_else(|| choice.and_then(|c| c.max_output_tokens)),
            images,
        }
    }
}

/// 进程级共用的 LLM HTTP client。
///
/// `reqwest::Client` 持有连接池，**每次请求新建一个等于每次都重做 DNS + TCP +
/// TLS 握手**（reqwest 文档明确反对这么用）。对着本来就不稳的 provider，这会
/// 实打实抬高传输失败率——旧实现正是在 `sample_http` 里 per-request 建的。
///
/// 只设 `connect_timeout`，**不设整体 `timeout`**：响应是 SSE 长流，一个全局
/// 超时会把正常的长回答拦腰砍断。
fn llm_client() -> &'static reqwest::Client {
    static CLIENT: std::sync::OnceLock<reqwest::Client> = std::sync::OnceLock::new();
    CLIENT.get_or_init(|| {
        client_builder()
            .user_agent(LLM_USER_AGENT)
            .connect_timeout(std::time::Duration::from_secs(20))
            .pool_idle_timeout(std::time::Duration::from_secs(90))
            .build()
            .expect("dock user-agent is a valid header value")
    })
}

/// HTTP/1.1 专用兜底连接池（借鉴 Grok-build `force_http1`）：
/// 当主连接池遭遇 HTTP/2 GOAWAY / 连接重置等连接池中毒问题时切换使用。
fn llm_http1_client() -> &'static reqwest::Client {
    static CLIENT: std::sync::OnceLock<reqwest::Client> = std::sync::OnceLock::new();
    CLIENT.get_or_init(|| {
        client_builder()
            .user_agent(LLM_USER_AGENT)
            .http1_only()
            .connect_timeout(std::time::Duration::from_secs(20))
            .pool_idle_timeout(std::time::Duration::from_secs(90))
            .build()
            .expect("dock user-agent is a valid header value")
    })
}

/// [`dock_base::http::client_builder`]；`test-util`（依赖方的测试）与本 crate 单测不走代理：
/// 它们只连本机假服务。
fn client_builder() -> reqwest::ClientBuilder {
    let builder = dock_base::http::client_builder();
    if cfg!(any(test, feature = "test-util")) {
        builder.no_proxy()
    } else {
        builder
    }
}

/// 传输层错误值不值得重试。
///
/// builder 错误是我们自己把请求拼错了，重试多少次都一样；其余（连接、TLS、
/// 超时、连接被重置）都是请求没到服务器或没被受理，重试安全。
fn is_retryable_transport(e: &reqwest::Error) -> bool {
    !e.is_builder()
}

/// 把 reqwest 错误摊成一句有信息量的话。
///
/// `reqwest::Error` 的 `Display` 只印 `error sending request for url (…)`，
/// **真正的原因在 `source()` 链里**（`connection reset by peer`、`dns error`、
/// `certificate verify failed`…）。不走这条链，报错就永远只有那句没信息量的
/// 壳——这正是「provider 报错看不出原因」的由来，不是上游没给。
fn transport_detail(e: &reqwest::Error) -> String {
    let kind = if e.is_timeout() {
        "超时"
    } else if e.is_connect() {
        "连接失败"
    } else if e.is_body() {
        "请求体"
    } else if e.is_decode() {
        "解码"
    } else {
        "传输"
    };
    format!("[{kind}] {}", error_chain(e))
}

/// 把一个错误的 `source()` 链摊成 `外层 ← 内层 ← 根因`。
///
/// 独立出来是为了可测：用真的 `reqwest::Error` 造一条带 source 的链很难。
fn error_chain(e: &(dyn std::error::Error + 'static)) -> String {
    let mut chain = vec![e.to_string()];
    let mut src = e.source();
    while let Some(s) = src {
        let text = s.to_string();
        // 链上常有重复措辞，重复的不再堆。
        if !chain.iter().any(|p| p == &text) {
            chain.push(text);
        }
        src = s.source();
    }
    chain.join(" ← ")
}

/// bytes_stream 传输失败并入 [`LlmOutput`]：只写 `error`，绝不填 `text`。
///
/// 抽成纯函数是为了可测——造一条活的 HTTP `bytes_stream` Err 在单测里太重。
fn merge_stream_transport_error(
    mut out: LlmOutput,
    detail: String,
    kind: LlmFailureKind,
) -> LlmOutput {
    if out.error.is_none() {
        out.error = Some(format!("llm stream failed: {detail}"));
        out.failure_kind = Some(kind);
    }
    out
}

/// 各家用的 request-id 头名不一样，挨个试。
fn response_request_id(headers: &reqwest::header::HeaderMap) -> Option<String> {
    ["request-id", "x-request-id", "cf-ray", "x-amzn-requestid"]
        .iter()
        .find_map(|name| {
            headers
                .get(*name)
                .and_then(|v| v.to_str().ok())
                .filter(|s| !s.is_empty())
                .map(|s| s.to_string())
        })
}

/// 模型的上下文窗口；目录里没写（或模型不在目录里）当 128K。
pub fn model_window(choice: Option<&config::ModelChoice>) -> u64 {
    choice.and_then(|m| m.context_window).unwrap_or(128_000)
}

/// 发一次采样请求。`host` 是**这次采样的**会话（子代理是它自己的），见 [`SampleHost`]。
pub async fn sample(
    cfg: &SampleConfig,
    host: &dyn SampleHost,
    request: PromptRequest,
    mut on_delta: Box<dyn FnMut(StreamDelta) + Send + '_>,
) -> LlmOutput {
    let model = cfg.model.clone();
    let choice = config::lookup_model(&model);
    if choice.as_ref().is_some_and(|c| c.decision) {
        return LlmOutput {
            error: Some(format!(
                "「{model}」是决策模型（SystemOne），只给智能授权用，不能拿来对话：换一个对话模型。"
            )),
            ..LlmOutput::default()
        };
    }
    let settings = cfg.runtime.as_ref();
    let params = WireParams::resolve(choice.as_ref(), settings, cfg.over.as_ref());
    // 协议是运行时状态（`/protocol`），不是模型的固定属性：一个端点可以同时开
    // /responses 与 /chat/completions。settings 会对着目录校一遍再给出来。
    let backend = settings.map(|s| s.backend).unwrap_or_else(|| {
        choice
            .as_ref()
            .map(config::ModelChoice::default_backend)
            .unwrap_or_default()
    });
    let mut auth = choice
        .as_ref()
        .map(|m| m.resolved_auth(backend))
        .unwrap_or_else(|| AuthScheme::default_for(backend));
    let wire = choice
        .as_ref()
        .map(|m| m.wire_model_for(backend).to_string())
        .unwrap_or_else(|| model.clone());
    let (mut api_base, mut api_key) =
        resolve_endpoint(&model, backend, &cfg.fallback_base, &cfg.fallback_key);
    // 订阅通道（模型条目写了 `auth = "..."`）：密钥向 Auth Manager 要，请求体
    // 按那条通道的策略改写。**没写 auth 的模型走老路径，一行都不碰。**
    let mut wire_policy: Option<WirePolicy> = None;
    // 订阅通道那一份留着：401 时要拿 lease 去问 provider「换一份还是放弃」。
    let mut subscription: Option<Subscription> = None;
    if let Some(choice) = choice.as_ref() {
        if let Some(provider_id) = choice.auth_provider() {
            match resolve_subscription(cfg.auth.as_ref(), choice, provider_id).await {
                Ok(resolved) => {
                    api_base = resolved.api_base.clone().unwrap_or(api_base);
                    api_key = resolved.bearer.clone();
                    // 订阅通道的 token 走 `Authorization: Bearer`，不跟模型自己
                    // 声明的 `auth_scheme` 走。
                    auth = AuthScheme::Bearer;
                    wire_policy = Some(resolved.policy);
                    host.note_account(provider_id, &resolved.lease.account.client_id);
                    subscription = Some(resolved);
                }
                Err((message, failure_kind)) => {
                    return LlmOutput {
                        error: Some(message),
                        failure_kind,
                        ..LlmOutput::default()
                    }
                }
            }
        }
    }
    // 没有地址就别发：拼出来的是相对路径，reqwest 只会报「relative URL without a
    // base」。最常见的原因是模型名写错（目录里查不到，又没有全局地址）。
    if api_base.trim().is_empty() {
        return LlmOutput {
            error: Some(missing_endpoint_error(&model, choice.is_some(), backend)),
            ..LlmOutput::default()
        };
    }
    host.set_window(model_window(choice.as_ref()));
    let prompt_est = estimate_prompt_tokens(&request);
    on_delta(StreamDelta::Usage {
        tokens: dock_base::usage::TokenUsage {
            prompt_tokens: prompt_est,
            ..dock_base::usage::TokenUsage::default()
        },
        official: false,
        model: wire.clone(),
        cost_usd_ticks: None,
    });
    let build_started = Instant::now();
    let url = format!("{}/{}", api_base.trim_end_matches('/'), backend.path());
    let resilience = config::lookup_resilience(&model);
    // 按 端点 + 模型 分开熔断：同一家的某个模型过载（529 / 503）不该把这家所有模型都挡住，
    // 不然切到同一家的备用模型也是 `CircuitOpen`，备用名单形同虚设。
    let breaker = resilience
        .circuit_breaker
        .then(|| circuit_breaker::breaker_for_endpoint(&url, &wire))
        .flatten();
    if let Some(ref cb) = breaker {
        if let Err(open) = cb.check() {
            return LlmOutput {
                error: Some(format!(
                    "上游端点连续故障已触发熔断保护，请约 {} 秒后再试或切换模型。",
                    open.retry_after.as_secs().max(1)
                )),
                failure_kind: Some(LlmFailureKind::CircuitOpen),
                ..LlmOutput::default()
            };
        }
    }
    let user_images = host.user_images();
    let mut body = match backend {
        ApiBackend::ChatCompletions => chat_body(&wire, &request, &user_images, &params),
        ApiBackend::Responses => {
            responses::body(&wire, &request, &user_images, &params, wire_policy.as_ref())
        }
        ApiBackend::Messages => {
            // Anthropic 的前缀缓存只在显式断点处写，缺省开；自建代理不认
            // `cache_control` 时 `[model.<id>].prompt_cache = false` 关掉。
            let prompt_cache = choice
                .as_ref()
                .map(config::ModelChoice::prompt_cache_enabled)
                .unwrap_or(true);
            messages::body(&wire, &request, &user_images, &params, prompt_cache)
        }
    };
    // 订阅通道的会话路由（会话头 + 这一轮的粘性路由令牌），见 [`SessionRouting`]。
    let mut routing = SessionRouting::default();
    // 订阅通道的请求体约束（`store: false`、system 走 `instructions`、去掉
    // 上游不收的字段……）。只对 responses 生效——那几条 wire 的字段名不一样。
    if let Some(policy) = wire_policy.as_ref() {
        if backend != ApiBackend::Responses {
            return LlmOutput {
                error: Some(format!(
                    "订阅通道只支持 responses 协议，当前协议是 {}：用 /protocol 切回去。",
                    backend.name()
                )),
                failure_kind: Some(LlmFailureKind::InvalidRequest),
                ..LlmOutput::default()
            };
        }
        responses::apply_policy(&mut body, &request, policy);
        let session_id = host.upstream_session_id();
        responses::apply_cache_key(&mut body, policy, &session_id);
        if let Some(sub) = subscription.as_ref() {
            routing = SessionRouting::new(policy, &session_id, sub, &wire);
        }
    }
    // 上游以前明确说过不收的字段（400 `…_unsupported_capability` 的 `error.param`）：
    // 一开始就不发，免得每轮都先撞一次 400。
    if let Some(sub) = subscription.as_ref() {
        if let Some(manager) = cfg.auth.as_ref() {
            for param in manager.unsupported_params(&sub.provider_id, &wire) {
                responses::remove_param(&mut body, &param);
            }
        }
    }
    // `DOCK_CACHE_DEBUG` 没设时是空转；设了就把这次请求的前缀与同一会话上一次
    // 的逐条比一遍，写进日志。子代理与主会话交替发请求，所以按身份分开比。
    cache_debug::record_request(&host.identity(), backend.path(), &wire, &body);
    cache_debug::note_routing(&routing.describe(host));
    let request_build_ms = build_started.elapsed().as_millis() as u64;
    let cancel = host.cancel();
    let max_retries = resilience.max_retries;
    let idle_timeout = resilience.stream_idle_timeout;
    let record_breaker = |out: &LlmOutput| {
        if let Some(ref cb) = breaker {
            record_breaker_outcome(cb, out);
        }
    };

    if backend == ApiBackend::Responses && resilience.use_websocket {
        let ws_session_key = format!("{}:{}", host.identity(), url);
        let routing_headers = routing.header_pairs(host);
        match ws::try_sample_websocket(
            &ws_session_key,
            &api_base,
            &wire,
            auth,
            &api_key,
            &routing_headers,
            &resilience.extra_headers,
            &body,
            idle_timeout,
            cancel.as_ref(),
            request_build_ms,
            &mut *on_delta,
        )
        .await
        {
            ws::WsOutcome::Done(out, telemetry) => {
                host.record_telemetry(telemetry);
                record_breaker(&out);
                return out;
            }
            ws::WsOutcome::Cancelled(out) => return out,
            ws::WsOutcome::FallbackToHttp => {}
        }
    }

    let mut prepared = compression::prepare_body(resilience.request_compression, &body).await;
    let mut transient_attempt = 0u32;
    let mut use_http1 = false;
    let mut auth_retried = false;
    let mut stripped = 0u32;

    let final_outcome = loop {
        let client = if use_http1 {
            llm_http1_client()
        } else {
            llm_client()
        };
        let send_started = Instant::now();
        let mut send = client
            .post(&url)
            .header(reqwest::header::ACCEPT, "text/event-stream")
            .header(reqwest::header::CONTENT_TYPE, "application/json");
        if prepared.compressed {
            send = send.header(reqwest::header::CONTENT_ENCODING, "gzip");
        }
        send = send.body(prepared.bytes.clone());
        send = apply_auth(send, auth, &api_key);
        send = routing.apply(send, host);
        for (name, value) in &resilience.extra_headers {
            send = send.header(name.as_str(), value.as_str());
        }
        if backend == ApiBackend::Messages {
            send = send.header("anthropic-version", "2023-06-01");
        }
        let send_fut = send.send();
        let got = if let Some(ref cancel) = cancel {
            tokio::select! {
                biased;
                // 空输出，不是 `"cancelled"` 这类占位文本：`finish_llm` 会把
                // 非空文本填进本轮那条助手记录，于是历史里留下一句模型从没说过
                // 的话，`seal_incomplete_tool_calls` 也不再把空槽位弹掉，
                // 连带 cancel-rewind（Stop 后把提示词还回输入框）一起失效。
                _ = cancel.cancelled() => break AttemptOutcome::Cancelled(LlmOutput::default()),
                response = send_fut => response,
            }
        } else {
            send_fut.await
        };
        let headers_ms = send_started.elapsed().as_millis() as u64;

        let step = match got {
            Err(e) => {
                if is_retryable_transport(&e) && transient_attempt < max_retries {
                    let wait = if transient_attempt == 0 && !use_http1 {
                        retry::jitter_backoff(retry::HTTP1_REBUILD_BACKOFF)
                    } else {
                        retry::retry_delay(transient_attempt + 1, None)
                    };
                    tracing::warn!(
                        model = wire.as_str(),
                        attempt = transient_attempt + 1,
                        wait_ms = wait.as_millis() as u64,
                        detail = %transport_detail(&e),
                        "LLM 请求传输失败，准备切换 HTTP/1.1 并退避重试"
                    );
                    AttemptOutcome::Retry {
                        wait,
                        switch_http1: true,
                        counts_transient: true,
                        reprepare_body: false,
                        reason: "连接异常，切换 HTTP/1.1 重试".into(),
                    }
                } else {
                    let attempts = transient_attempt + 1;
                    let kind = if e.is_timeout() {
                        LlmFailureKind::Timeout
                    } else {
                        LlmFailureKind::Transport
                    };
                    AttemptOutcome::Done(
                        LlmOutput {
                            error: Some(format!(
                                "LLM 请求失败（已尝试 {attempts} 次）：{}",
                                transport_detail(&e)
                            )),
                            failure_kind: Some(kind),
                            ..LlmOutput::default()
                        },
                        None,
                    )
                }
            }
            // 401 / 403（订阅通道）：先问 provider 是否换一份 token 重试一次。
            Ok(r)
                if matches!(r.status().as_u16(), 401 | 403)
                    && !auth_retried
                    && subscription.is_some() =>
            {
                auth_retried = true;
                let status = r.status();
                let headers = r.headers().clone();
                let request_id = response_request_id(&headers);
                let text = r.text().await.unwrap_or_default();
                let provider = subscription
                    .as_ref()
                    .and_then(|sub| cfg.auth.as_ref().and_then(|m| m.provider(&sub.provider_id)));
                let give_up = |provider_ref: Option<
                    &std::sync::Arc<dyn dock_base::auth::AuthProvider>,
                >| {
                    let classified =
                        provider_ref.and_then(|p| p.classify(status.as_u16(), text.as_bytes()));
                    let kind =
                        merge_failure_kind(status.as_u16(), &headers, &text, classified.as_ref());
                    http_error_output(status, request_id.clone(), &text, classified, kind)
                };
                if let (Some(sub), Some(provider)) = (subscription.as_mut(), provider.as_ref()) {
                    if !provider.token_rejected(status.as_u16(), text.as_bytes()) {
                        AttemptOutcome::Done(give_up(Some(provider)), None)
                    } else {
                        match provider.on_unauthorized(&sub.lease).await {
                            Ok(dock_base::auth::Retry::WithLease(fresh)) => {
                                api_key = fresh.bearer.clone();
                                sub.bearer = fresh.bearer.clone();
                                sub.lease = fresh;
                                AttemptOutcome::Retry {
                                    wait: Duration::ZERO,
                                    switch_http1: false,
                                    counts_transient: false,
                                    reprepare_body: false,
                                    reason: "凭据失效，刷新令牌后重试".into(),
                                }
                            }
                            Ok(dock_base::auth::Retry::GiveUp) => {
                                AttemptOutcome::Done(give_up(Some(provider)), None)
                            }
                            Err(e) => AttemptOutcome::Done(
                                LlmOutput {
                                    error: Some(e.message()),
                                    failure_kind: Some(LlmFailureKind::Auth),
                                    ..LlmOutput::default()
                                },
                                None,
                            ),
                        }
                    }
                } else {
                    AttemptOutcome::Done(give_up(provider.as_ref()), None)
                }
            }
            // 订阅通道 400：尝试按 error.param 剥离上游不收字段后重发。
            Ok(r)
                if r.status().as_u16() == 400
                    && stripped < MAX_STRIP_RETRIES
                    && subscription.is_some() =>
            {
                let status = r.status();
                let headers = r.headers().clone();
                let request_id = response_request_id(&headers);
                let text = r.text().await.unwrap_or_default();
                let sub = subscription.as_ref().expect("guarded above");
                let manager = cfg.auth.as_ref();
                let classified = manager
                    .as_ref()
                    .and_then(|m| m.classify(&sub.provider_id, 400, text.as_bytes()));
                if let Some(AuthError::Unsupported { param: Some(param) }) = &classified {
                    if responses::remove_param(&mut body, param) {
                        stripped += 1;
                        tracing::info!(param = param.as_str(), "订阅通道不收这个字段，去掉后重发");
                        if !param.contains('[') {
                            if let Some(m) = manager {
                                m.remember_unsupported(&sub.provider_id, &wire, param);
                            }
                        }
                        AttemptOutcome::Retry {
                            wait: Duration::ZERO,
                            switch_http1: false,
                            counts_transient: false,
                            reprepare_body: true,
                            reason: format!("上游拒收字段 {param}，剥除后重试"),
                        }
                    } else {
                        let kind = merge_failure_kind(400, &headers, &text, classified.as_ref());
                        AttemptOutcome::Done(
                            http_error_output(status, request_id, &text, classified, kind),
                            None,
                        )
                    }
                } else {
                    let kind = merge_failure_kind(400, &headers, &text, classified.as_ref());
                    AttemptOutcome::Done(
                        http_error_output(status, request_id, &text, classified, kind),
                        None,
                    )
                }
            }
            // 其它非 2xx：精确分类；仅当属于瞬态限流 / 5xx / 408 且仍有预算时重试。
            Ok(r) if !r.status().is_success() => {
                let status = r.status();
                let headers = r.headers().clone();
                let request_id = response_request_id(&headers);
                let text = r.text().await.unwrap_or_default();
                let classified = subscription.as_ref().and_then(|sub| {
                    cfg.auth.as_ref().and_then(|m| {
                        m.classify(&sub.provider_id, status.as_u16(), text.as_bytes())
                    })
                });
                let kind =
                    merge_failure_kind(status.as_u16(), &headers, &text, classified.as_ref());
                let hint = parse_rate_limit_headers(&headers, &text);
                if hint.remaining_requests.is_some()
                    || hint.remaining_tokens.is_some()
                    || hint.retry_after.is_some()
                {
                    tracing::debug!(
                        status = status.as_u16(),
                        remaining_requests = ?hint.remaining_requests,
                        remaining_tokens = ?hint.remaining_tokens,
                        retry_after_ms = ?hint.retry_after.map(|d| d.as_millis() as u64),
                        "收到上游限流响应头"
                    );
                }
                let retry_after = kind
                    .retry_after()
                    .or_else(|| parse_retry_after(&headers, &text));
                // 上游要等太久（几分钟到几小时）就不在这里干等：报出去让轮换账号 / 备用模型
                // 接手，或者让人知道要等多久。不提前重试，也不截短上游要求的时间。
                let wait_too_long = retry_after.is_some_and(|d| d > retry::MAX_HONORED_RETRY_AFTER);
                if kind.is_retryable_by_gateway()
                    && transient_attempt < max_retries
                    && !wait_too_long
                {
                    let wait = retry::retry_delay(transient_attempt + 1, retry_after);
                    tracing::warn!(
                        model = wire.as_str(),
                        status = status.as_u16(),
                        ?kind,
                        attempt = transient_attempt + 1,
                        wait_ms = wait.as_millis() as u64,
                        "LLM 请求遇到可恢复状态码，退避重试"
                    );
                    let reason = match kind {
                        LlmFailureKind::RateLimit { .. } => "上游限流（429），退避重试".into(),
                        LlmFailureKind::Timeout => "请求超时，退避重试".into(),
                        _ => format!("上游暂不可用（HTTP {}），退避重试", status.as_u16()),
                    };
                    AttemptOutcome::Retry {
                        wait,
                        switch_http1: false,
                        counts_transient: true,
                        reprepare_body: false,
                        reason,
                    }
                } else {
                    let telemetry = has_rate_limit(&hint).then(|| SampleTelemetry {
                        model: wire.clone(),
                        transport: if use_http1 { "http/1.1" } else { "http/2" },
                        request_build_ms,
                        response_headers_ms: headers_ms,
                        ttft_ms: None,
                        retries: transient_attempt,
                        compressed: prepared.compressed,
                        rate_limit: Some(hint),
                    });
                    AttemptOutcome::Done(
                        http_error_output(status, request_id, &text, classified, kind),
                        telemetry,
                    )
                }
            }
            // 2xx 响应：区分 JSON 一次性回包 vs SSE 长流。
            Ok(response) => {
                routing.remember(response.headers(), host);
                let rate_hint = parse_rate_limit_headers(response.headers(), "");
                if rate_hint.remaining_requests.is_some() || rate_hint.remaining_tokens.is_some() {
                    tracing::debug!(
                        model = wire.as_str(),
                        remaining_requests = ?rate_hint.remaining_requests,
                        remaining_tokens = ?rate_hint.remaining_tokens,
                        "上游配额头快照"
                    );
                }
                let content_type = response
                    .headers()
                    .get(reqwest::header::CONTENT_TYPE)
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("")
                    .to_ascii_lowercase();
                if !content_type.contains("event-stream") && content_type.contains("json") {
                    match response.text().await {
                        Ok(text) => {
                            let mut output = parse_json_body(backend, &text);
                            if is_empty_output(&output) && transient_attempt < max_retries {
                                let wait = retry::retry_delay(transient_attempt + 1, None);
                                tracing::warn!(
                                    model = wire.as_str(),
                                    attempt = transient_attempt + 1,
                                    "JSON 响应为空，退避重试"
                                );
                                AttemptOutcome::Retry {
                                    wait,
                                    switch_http1: false,
                                    counts_transient: true,
                                    reprepare_body: false,
                                    reason: "响应内容为空，退避重试".into(),
                                }
                            } else {
                                if !output.reasoning.is_empty() {
                                    on_delta(StreamDelta::Reasoning(output.reasoning.clone()));
                                }
                                if !output.text.is_empty() {
                                    on_delta(StreamDelta::Text(output.text.clone()));
                                }
                                if let Some(err) = output.error.as_deref() {
                                    output.failure_kind = Some(classify_error_text(err));
                                }
                                let telemetry = SampleTelemetry {
                                    model: wire.clone(),
                                    transport: if use_http1 { "http/1.1" } else { "http/2" },
                                    request_build_ms,
                                    response_headers_ms: headers_ms,
                                    ttft_ms: Some(send_started.elapsed().as_millis() as u64),
                                    retries: transient_attempt,
                                    compressed: prepared.compressed,
                                    rate_limit: has_rate_limit(&rate_hint).then_some(rate_hint),
                                };
                                AttemptOutcome::Done(output, Some(telemetry))
                            }
                        }
                        Err(e) => {
                            if is_retryable_transport(&e) && transient_attempt < max_retries {
                                let wait = retry::retry_delay(transient_attempt + 1, None);
                                AttemptOutcome::Retry {
                                    wait,
                                    switch_http1: true,
                                    counts_transient: true,
                                    reprepare_body: false,
                                    reason: "响应读取中断，退避重试".into(),
                                }
                            } else {
                                AttemptOutcome::Done(
                                    LlmOutput {
                                        error: Some(format!(
                                            "LLM 响应体读取失败：{}",
                                            transport_detail(&e)
                                        )),
                                        failure_kind: Some(LlmFailureKind::Transport),
                                        ..LlmOutput::default()
                                    },
                                    None,
                                )
                            }
                        }
                    }
                } else {
                    read_sse_attempt(
                        response,
                        backend,
                        &wire,
                        idle_timeout,
                        cancel.as_ref(),
                        send_started,
                        request_build_ms,
                        headers_ms,
                        if use_http1 { "http/1.1" } else { "http/2" },
                        prepared.compressed,
                        has_rate_limit(&rate_hint).then_some(rate_hint),
                        transient_attempt,
                        max_retries,
                        &mut *on_delta,
                    )
                    .await
                }
            }
        };

        match step {
            AttemptOutcome::Done(out, telemetry) => break AttemptOutcome::Done(out, telemetry),
            AttemptOutcome::Cancelled(out) => break AttemptOutcome::Cancelled(out),
            AttemptOutcome::Retry {
                wait,
                switch_http1,
                counts_transient,
                reprepare_body,
                reason,
            } => {
                if counts_transient {
                    transient_attempt += 1;
                }
                if switch_http1 {
                    use_http1 = true;
                }
                if reprepare_body {
                    prepared =
                        compression::prepare_body(resilience.request_compression, &body).await;
                }
                host.on_retry(&SampleRetryNotice {
                    model: wire.clone(),
                    attempt: if counts_transient {
                        transient_attempt
                    } else {
                        0
                    },
                    max_attempts: max_retries,
                    wait_ms: u64::try_from(wait.as_millis()).unwrap_or(u64::MAX),
                    reason,
                });
                if !retry::sleep_or_cancel(wait, cancel.as_ref()).await {
                    break AttemptOutcome::Cancelled(LlmOutput::default());
                }
            }
        }
    };

    match final_outcome {
        AttemptOutcome::Cancelled(out) => out,
        AttemptOutcome::Done(out, telemetry) => {
            if let Some(t) = telemetry {
                host.record_telemetry(t);
            }
            record_breaker(&out);
            out
        }
        AttemptOutcome::Retry { .. } => unreachable!(),
    }
}

/// 一次请求的结局记进熔断器。
fn record_breaker_outcome(cb: &circuit_breaker::CircuitBreaker, out: &LlmOutput) {
    match out.failure_kind {
        _ if out.error.is_none() => cb.record(true),
        Some(kind) if kind.counts_for_circuit_breaker() => cb.record(false),
        // 上游回了话（4xx、429、配额、上下文超长……）：端点是通的。记成成功——
        // 半开态的探测要靠这一下放回槽位、恢复 Closed，不然要白等一个冷却窗口。
        Some(_) => cb.record(true),
        // 没分类的（取消之类）：什么都不记。
        None => {}
    }
}

/// 读取一次 SSE 2xx 响应流；支持 `idle_timeout`、取消截断、TTFT 打点，以及在
/// 尚未吐出任何有效输出前的安全重试。
#[allow(clippy::too_many_arguments)]
async fn read_sse_attempt(
    response: reqwest::Response,
    backend: ApiBackend,
    wire: &str,
    idle_timeout: Option<Duration>,
    cancel: Option<&CancellationToken>,
    send_started: Instant,
    request_build_ms: u64,
    headers_ms: u64,
    transport: &'static str,
    compressed: bool,
    rate_limit: Option<RateLimitHint>,
    transient_attempt: u32,
    max_retries: u32,
    on_delta: &mut (dyn FnMut(StreamDelta) + Send),
) -> AttemptOutcome {
    let mut acc = WireAcc::new(backend, wire);
    let mut buf = Vec::new();
    let mut first = true;
    let mut emitted_output = false;
    let mut ttft_ms: Option<u64> = None;
    let mut stream = response.bytes_stream();
    const UTF8_BOM: &[u8] = &[0xEF, 0xBB, 0xBF];

    loop {
        let next_chunk = next_stream_chunk(&mut stream, idle_timeout, cancel).await;
        let chunk = match next_chunk {
            StreamPoll::Cancelled => return AttemptOutcome::Cancelled(cut_short(acc.finish())),
            StreamPoll::IdleTimedOut => {
                let secs = idle_timeout.map(|d| d.as_secs()).unwrap_or(0);
                if !emitted_output && transient_attempt < max_retries {
                    let wait = retry::retry_delay(transient_attempt + 1, None);
                    tracing::warn!(
                        model = wire,
                        idle_secs = secs,
                        attempt = transient_attempt + 1,
                        "SSE 首包空闲超时，准备退避重试"
                    );
                    return AttemptOutcome::Retry {
                        wait,
                        switch_http1: false,
                        counts_transient: true,
                        reprepare_body: false,
                        reason: "SSE 首包空闲超时，退避重试".into(),
                    };
                }
                return AttemptOutcome::Done(
                    merge_stream_transport_error(
                        cut_short(acc.finish()),
                        format!("流空闲超时（超过 {secs}s 未收到新数据）"),
                        LlmFailureKind::Timeout,
                    ),
                    Some(SampleTelemetry {
                        model: wire.to_string(),
                        transport,
                        request_build_ms,
                        response_headers_ms: headers_ms,
                        ttft_ms,
                        retries: transient_attempt,
                        compressed,
                        rate_limit,
                    }),
                );
            }
            StreamPoll::Item(None) => break,
            StreamPoll::Item(Some(Ok(b))) => b,
            StreamPoll::Item(Some(Err(e))) => {
                if !emitted_output && is_retryable_transport(&e) && transient_attempt < max_retries
                {
                    let wait = if transient_attempt == 0 {
                        retry::jitter_backoff(retry::HTTP1_REBUILD_BACKOFF)
                    } else {
                        retry::retry_delay(transient_attempt + 1, None)
                    };
                    tracing::warn!(
                        model = wire,
                        attempt = transient_attempt + 1,
                        detail = %transport_detail(&e),
                        "SSE 首包前传输中断，准备切换 HTTP/1.1 并退避重试"
                    );
                    return AttemptOutcome::Retry {
                        wait,
                        switch_http1: true,
                        counts_transient: true,
                        reprepare_body: false,
                        reason: "SSE 首包前中断，切换 HTTP/1.1 重试".into(),
                    };
                }
                // 传输层失败只进 error，永不填 text——与 HTTP 503 / SSE 错误信封同契约
                //（types.rs LlmOutput::error 注释；假 text 会进 wire 并挡 Esc rewind）。
                let kind = if e.is_timeout() {
                    LlmFailureKind::Timeout
                } else {
                    LlmFailureKind::Transport
                };
                return AttemptOutcome::Done(
                    merge_stream_transport_error(
                        cut_short(acc.finish()),
                        transport_detail(&e),
                        kind,
                    ),
                    Some(SampleTelemetry {
                        model: wire.to_string(),
                        transport,
                        request_build_ms,
                        response_headers_ms: headers_ms,
                        ttft_ms,
                        retries: transient_attempt,
                        compressed,
                        rate_limit,
                    }),
                );
            }
        };

        let mut bytes = chunk;
        if first {
            first = false;
            if bytes.starts_with(UTF8_BOM) {
                bytes = bytes.slice(UTF8_BOM.len()..);
            }
        }
        buf.extend_from_slice(&bytes);
        for data in take_sse_data(&mut buf) {
            for delta in acc.ingest(&data) {
                if is_content_delta(&delta) {
                    emitted_output = true;
                    if ttft_ms.is_none() {
                        ttft_ms = Some(send_started.elapsed().as_millis() as u64);
                    }
                }
                cache_debug::note_usage(&delta);
                on_delta(delta);
            }
        }
        if cancel.is_some_and(CancellationToken::is_cancelled) {
            return AttemptOutcome::Cancelled(cut_short(acc.finish()));
        }
    }

    let mut out = acc.finish();
    if let Some(err_msg) = out.error.clone() {
        let kind = classify_error_text(&err_msg);
        if !emitted_output && kind.is_retryable_by_gateway() && transient_attempt < max_retries {
            let wait = retry::retry_delay(transient_attempt + 1, kind.retry_after());
            tracing::warn!(
                model = wire,
                ?kind,
                attempt = transient_attempt + 1,
                "SSE 流首包前收到可恢复错误事件，退避重试"
            );
            return AttemptOutcome::Retry {
                wait,
                switch_http1: false,
                counts_transient: true,
                reprepare_body: false,
                reason: "流返回可恢复错误，退避重试".into(),
            };
        }
        out.failure_kind = Some(kind);
        return AttemptOutcome::Done(
            out,
            Some(SampleTelemetry {
                model: wire.to_string(),
                transport,
                request_build_ms,
                response_headers_ms: headers_ms,
                ttft_ms,
                retries: transient_attempt,
                compressed,
                rate_limit,
            }),
        );
    }

    if is_empty_output(&out) && transient_attempt < max_retries {
        let wait = retry::retry_delay(transient_attempt + 1, None);
        tracing::warn!(
            model = wire,
            attempt = transient_attempt + 1,
            "SSE 流正常结束但未产出任何正文、推理或工具调用，退避重试"
        );
        return AttemptOutcome::Retry {
            wait,
            switch_http1: false,
            counts_transient: true,
            reprepare_body: false,
            reason: "SSE 空流结束，退避重试".into(),
        };
    }

    let telemetry = SampleTelemetry {
        model: wire.to_string(),
        transport,
        request_build_ms,
        response_headers_ms: headers_ms,
        ttft_ms,
        retries: transient_attempt,
        compressed,
        rate_limit,
    };
    tracing::debug!(
        model = wire,
        transport,
        compressed,
        request_build_ms,
        response_headers_ms = headers_ms,
        ttft_ms = ?ttft_ms,
        retries = transient_attempt,
        "LLM 采样完成"
    );
    AttemptOutcome::Done(out, Some(telemetry))
}

fn has_rate_limit(hint: &RateLimitHint) -> bool {
    hint.remaining_requests.is_some()
        || hint.remaining_tokens.is_some()
        || hint.reset_requests.is_some()
        || hint.reset_tokens.is_some()
        || hint.retry_after.is_some()
}

enum AttemptOutcome {
    Done(LlmOutput, Option<SampleTelemetry>),
    Cancelled(LlmOutput),
    Retry {
        wait: Duration,
        switch_http1: bool,
        counts_transient: bool,
        reprepare_body: bool,
        reason: String,
    },
}

enum StreamPoll<T> {
    Item(Option<T>),
    Cancelled,
    IdleTimedOut,
}

async fn next_stream_chunk<S>(
    stream: &mut S,
    idle_timeout: Option<Duration>,
    cancel: Option<&CancellationToken>,
) -> StreamPoll<S::Item>
where
    S: futures_util::Stream + Unpin,
{
    match (cancel, idle_timeout) {
        (Some(cancel), Some(idle)) => {
            tokio::select! {
                biased;
                _ = cancel.cancelled() => StreamPoll::Cancelled,
                res = tokio::time::timeout(idle, stream.next()) => match res {
                    Ok(item) => StreamPoll::Item(item),
                    Err(_) => StreamPoll::IdleTimedOut,
                }
            }
        }
        (Some(cancel), None) => {
            tokio::select! {
                biased;
                _ = cancel.cancelled() => StreamPoll::Cancelled,
                item = stream.next() => StreamPoll::Item(item),
            }
        }
        (None, Some(idle)) => match tokio::time::timeout(idle, stream.next()).await {
            Ok(item) => StreamPoll::Item(item),
            Err(_) => StreamPoll::IdleTimedOut,
        },
        (None, None) => StreamPoll::Item(stream.next().await),
    }
}

fn is_content_delta(delta: &StreamDelta) -> bool {
    match delta {
        StreamDelta::Text(s) | StreamDelta::Reasoning(s) => !s.is_empty(),
        StreamDelta::ToolInput { .. } => true,
        StreamDelta::Usage { .. } => false,
    }
}

fn is_empty_output(out: &LlmOutput) -> bool {
    out.error.is_none()
        && out.text.is_empty()
        && out.reasoning.is_empty()
        && out.tool_calls.is_empty()
        && out.reasoning_items.is_empty()
        && out.thinking_blocks.is_empty()
}

fn merge_failure_kind(
    status: u16,
    headers: &reqwest::header::HeaderMap,
    text: &str,
    provider_classified: Option<&AuthError>,
) -> LlmFailureKind {
    if let Some(auth_err) = provider_classified {
        match auth_err {
            AuthError::QuotaExhausted { .. } => return LlmFailureKind::QuotaExceeded,
            AuthError::Unsupported { .. } => return LlmFailureKind::UnsupportedCapability,
            AuthError::NeedsLogin { .. }
            | AuthError::Rejected { .. }
            | AuthError::NotEligible { .. } => {
                return LlmFailureKind::Auth;
            }
            AuthError::Transport(_) => return LlmFailureKind::Transport,
            AuthError::Unavailable { .. } => {}
        }
    }
    classify_http_failure(status, headers, text)
}

/// 流被 Stop 切在半截时收下的那部分：正文、思考照留（用户已经看到了），工具调用
/// 一个不留。它们一个都没执行过，参数还可能截在半截（`{"command":"rm -`）；留下就会
/// 被补上「已中断」结果，模型以为自己调过、而且可能执行了一半。
fn cut_short(mut out: LlmOutput) -> LlmOutput {
    out.tool_calls.clear();
    out
}

fn apply_auth(
    req: reqwest::RequestBuilder,
    auth: AuthScheme,
    api_key: &str,
) -> reqwest::RequestBuilder {
    match auth {
        AuthScheme::Bearer => req.bearer_auth(api_key),
        AuthScheme::XApiKey => req.header("x-api-key", api_key),
    }
}

enum WireAcc {
    Chat(ChatStreamAcc),
    Responses(responses::Acc),
    Messages(messages::Acc),
}

impl WireAcc {
    fn new(backend: ApiBackend, model: &str) -> Self {
        match backend {
            ApiBackend::ChatCompletions => Self::Chat(ChatStreamAcc::default()),
            ApiBackend::Responses => Self::Responses(responses::Acc::new(model)),
            ApiBackend::Messages => Self::Messages(messages::Acc::new(model)),
        }
    }

    fn ingest(&mut self, data: &str) -> Vec<StreamDelta> {
        match self {
            Self::Chat(acc) => {
                // 错误信封必须在 chunk 解析**之前**判。`ChatCompletionChunk`
                // 的字段全是 `serde(default)` 且不拒未知字段，所以
                // `{"error":{…}}` 会**成功**解析成一个 `choices` 为空的 chunk，
                // 落进 `Ok` 分支后被当成「没有增量」丢掉——放在解析失败的
                // `else` 里判等于永远不会触发。
                //
                // 后果是这一轮完全空白地收场：没有文本、没有报错，界面上就像
                // 应用坏了。
                if let Some(err) = dock_base::stream_acc::chat_stream_error(data) {
                    acc.set_error(err);
                    return Vec::new();
                }
                let Ok(frame) = serde_json::from_str::<ChatCompletionChunk>(data) else {
                    return Vec::new();
                };
                acc.ingest(frame)
            }
            Self::Responses(acc) => acc.ingest_json(data),
            Self::Messages(acc) => acc.ingest_json(data),
        }
    }

    fn finish(self) -> LlmOutput {
        match self {
            Self::Chat(acc) => acc.finish(),
            Self::Responses(acc) => acc.finish(),
            Self::Messages(acc) => acc.finish(),
        }
    }
}

fn parse_json_body(backend: ApiBackend, text: &str) -> LlmOutput {
    match backend {
        ApiBackend::ChatCompletions => parse_chat_completion(text),
        ApiBackend::Responses => responses::parse_json(text),
        ApiBackend::Messages => messages::parse_json(text),
    }
}

fn chat_body(
    model: &str,
    request: &PromptRequest,
    user_images: &[Vec<UserImage>],
    params: &WireParams,
) -> Value {
    let mut body = json!({
        "model": model,
        "messages": messages(request, user_images, params.images),
        "stream": true,
        "stream_options": { "include_usage": true },
    });
    if let Some(max) = params.max_output_tokens {
        body["max_tokens"] = json!(max);
    }
    if !request.tools.is_empty() {
        body["tools"] = Value::Array(
            request
                .tools
                .iter()
                .map(|t| {
                    let parameters: Value = serde_json::from_str(&t.parameters_json)
                        .unwrap_or(json!({"type":"object"}));
                    json!({
                        "type": "function",
                        "function": {
                            "name": t.name,
                            "description": t.description,
                            "parameters": parameters,
                        }
                    })
                })
                .collect(),
        );
    }
    match params.reasoning {
        // 没有推理档的模型：连"别想"都不要说。
        Reasoning::Unsupported => {}
        Reasoning::Off => {
            body["reasoning"] = json!({ "effort": "none", "exclude": true });
            body["reasoning_effort"] = json!("none");
        }
        Reasoning::On if params.effort == "none" => {
            body["reasoning"] = json!({ "effort": "none", "exclude": true });
            body["reasoning_effort"] = json!("none");
        }
        Reasoning::On if !params.effort.is_empty() => {
            // OpenRouter MiniMax / Claude / etc. need the unified `reasoning`
            // object; legacy `reasoning_effort` alone is not enough for M3.
            body["reasoning"] = json!({
                "effort": params.effort,
                "exclude": false,
            });
            body["reasoning_effort"] = json!(params.effort);
        }
        // 开着但没指定强度：不发，用上游默认。
        Reasoning::On => {}
    }
    body
}

/// 基址按**当前协议**解析：同一个端点各协议的入口可能不同（DeepSeek 的
/// OpenAI 侧是 `…/`，Anthropic 侧是 `…/anthropic`），见
/// `[model.<id>.<protocol>].api_base_url`。
pub fn resolve_endpoint(
    model: &str,
    backend: ApiBackend,
    fallback_base: &str,
    fallback_key: &str,
) -> (String, String) {
    let choice = config::lookup_model(model);
    let own_base = choice
        .as_ref()
        .and_then(|m| m.base_url_for(backend))
        .map(str::to_string);
    let api_base = own_base
        .clone()
        .unwrap_or_else(|| fallback_base.to_string());
    let own_base = own_base.is_some();
    let api_key = choice
        .as_ref()
        .and_then(|m| m.resolved_api_key())
        .unwrap_or_else(|| {
            if own_base {
                String::new()
            } else {
                fallback_key.to_string()
            }
        });
    (api_base, api_key)
}

/// 订阅通道解析出来的东西：Bearer、请求体策略、基址。
#[derive(Clone)]
struct Subscription {
    bearer: String,
    policy: WirePolicy,
    api_base: Option<String>,
    /// 这份 lease 是谁给的。401 时要拿它去问 provider「换一份还是放弃」。
    lease: dock_base::auth::Lease,
    /// provider id（`"chatgpt"` 这样）。
    provider_id: String,
}

/// 手写 `Debug`：Bearer 不进日志。
impl std::fmt::Debug for Subscription {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Subscription")
            .field("bearer", &"<redacted>")
            .field("policy", &self.policy)
            .field("api_base", &self.api_base)
            .finish()
    }
}

/// 订阅通道的会话路由：按会话带的请求头 + 这一轮回传的粘性路由令牌。
///
/// 有的通道（SIWC）按请求头把同一会话的请求路由到同一批机器；不带的话每次
/// 请求都随机落到别的机器，前缀缓存几乎不中（`prompt_cache_key` 单独不够）。
/// 默认值什么都不带：没走订阅通道的模型请求头与以前一样。
#[derive(Default)]
struct SessionRouting {
    /// 值取会话 id 的那几个请求头。
    headers: Vec<(&'static str, String)>,
    /// `(头名, 这份令牌是谁给的)`：令牌存在宿主那一轮里（[`SampleHost::routing_token`]），只活一轮。
    turn_state: Option<(&'static str, String)>,
}

impl SessionRouting {
    fn new(policy: &WirePolicy, session_id: &str, sub: &Subscription, wire: &str) -> Self {
        let headers = if session_id.is_empty() {
            // 还没落盘的会话：空 id 等于把这类会话全捆到一起，不如不带。
            Vec::new()
        } else {
            policy
                .session_headers
                .iter()
                .map(|name| (*name, session_id.to_string()))
                .collect()
        };
        // 换账号 / 换模型就不该回传上一份：令牌是那一家、那个账号、那个模型给的。
        let turn_state = policy.turn_state_header.map(|name| {
            let account = &sub.lease.account;
            (
                name,
                format!("{}\n{}\n{}", sub.provider_id, account.client_id, wire),
            )
        });
        Self {
            headers,
            turn_state,
        }
    }

    fn apply(
        &self,
        mut send: reqwest::RequestBuilder,
        turn: &dyn SampleHost,
    ) -> reqwest::RequestBuilder {
        for (name, value) in &self.headers {
            send = send.header(*name, value);
        }
        if let Some((name, key)) = &self.turn_state {
            if let Some(token) = turn.routing_token(key) {
                send = send.header(*name, token);
            }
        }
        send
    }

    fn header_pairs(&self, turn: &dyn SampleHost) -> Vec<(String, String)> {
        let mut pairs: Vec<(String, String)> = self
            .headers
            .iter()
            .map(|(name, value)| ((*name).to_string(), value.clone()))
            .collect();
        if let Some((name, key)) = &self.turn_state {
            if let Some(token) = turn.routing_token(key) {
                pairs.push(((*name).to_string(), token));
            }
        }
        pairs
    }

    /// 成功的响应带回来的令牌记进这一轮（一轮里只认第一次给的）。
    fn remember(&self, response: &reqwest::header::HeaderMap, turn: &dyn SampleHost) {
        let Some((name, key)) = &self.turn_state else {
            return;
        };
        let value = response
            .get(*name)
            .and_then(|v| v.to_str().ok())
            .map(str::trim)
            .unwrap_or("");
        if !value.is_empty() {
            turn.remember_routing_token(key, value);
        }
    }

    /// 给 `DOCK_CACHE_DEBUG` 日志的一句：这次带了哪些路由头。没走订阅通道是空串。
    fn describe(&self, turn: &dyn SampleHost) -> String {
        let mut parts: Vec<&str> = self.headers.iter().map(|(name, _)| *name).collect();
        let replayed = match &self.turn_state {
            Some((name, key)) if turn.routing_token(key).is_some() => Some(*name),
            _ => None,
        };
        if self.headers.is_empty() && self.turn_state.is_none() {
            return String::new();
        }
        if parts.is_empty() {
            parts.push("（没有会话 id，不带会话头）");
        }
        match replayed {
            Some(name) => format!("{} · 回传 {name}", parts.join(" ")),
            None => format!("{} · 这一轮还没有路由令牌", parts.join(" ")),
        }
    }
}

/// 走订阅通道的模型（模型条目写了 `auth = "..."`）：向 Auth Manager 要一份
/// 短期 access token，顺带拿那条通道的 wire 策略。
///
/// 拿不到就**在这里停**：订阅通道的请求消耗用户套餐里的额度，拿不到 token 还
/// 硬发，只会换来一个看不懂的 401。
async fn resolve_subscription(
    manager: Option<&AuthManager>,
    choice: &config::ModelChoice,
    provider_id: &str,
) -> Result<Subscription, (String, Option<LlmFailureKind>)> {
    if let Some(conflict) = choice.auth_conflict() {
        return Err((conflict, Some(LlmFailureKind::InvalidRequest)));
    }
    let Some(manager) = manager else {
        return Err((
            "鉴权服务没挂上，这条模型走的是订阅通道。".into(),
            Some(LlmFailureKind::Auth),
        ));
    };
    let Some(provider) = manager.provider(provider_id) else {
        // 开关关掉是最常见的一种「没装」：给一句能照着做的提示。
        if dock_base::auth::subscription_disabled(provider_id) {
            return Err((
                format!(
                    "订阅通道被开关关掉了（{} = off）：这条模型改用 api_key，或把开关放开。",
                    dock_base::auth::subscription_env(provider_id)
                ),
                Some(LlmFailureKind::Auth),
            ));
        }
        return Err((
            format!("没有装 {provider_id} 的鉴权插件，这条模型暂时用不了。"),
            Some(LlmFailureKind::Auth),
        ));
    };
    let lease = manager
        .lease(provider_id, std::time::Duration::from_secs(120))
        .await
        .map_err(|e| {
            let kind = match &e {
                AuthError::QuotaExhausted { .. } => Some(LlmFailureKind::QuotaExceeded),
                AuthError::NeedsLogin { .. }
                | AuthError::NotEligible { .. }
                | AuthError::Rejected { .. } => Some(LlmFailureKind::Auth),
                AuthError::Transport(_) => Some(LlmFailureKind::Transport),
                AuthError::Unavailable { .. } => Some(LlmFailureKind::ServerOverloaded),
                AuthError::Unsupported { .. } => Some(LlmFailureKind::UnsupportedCapability),
            };
            (e.message(), kind)
        })?;
    // 通道的请求体约束跟着 provider 走，**不给逐模型关掉**：官方要求这条通道上的
    // 每个请求都 `store: false` + `stream: true`，关掉约束发出去只会是 400。
    Ok(Subscription {
        bearer: lease.bearer.clone(),
        policy: *provider.wire_policy(),
        api_base: provider.api_base().map(str::to_string),
        lease,
        provider_id: provider_id.to_string(),
    })
}

/// 订阅通道上 400 `…_unsupported_capability` 时，「去掉那个字段再发」最多几次。
/// 每次去掉的都是不同的字段（同一个去不掉就不重发），所以这只是个兜底上限。
const MAX_STRIP_RETRIES: u32 = 3;

/// 非 2xx 的响应 → 给用户的一句话。订阅通道的错误先归一成中文（额度、没资格、
/// 账号失效……），request-id 一并带上（官方：留着它排查）。
fn http_error_output(
    status: reqwest::StatusCode,
    request_id: Option<String>,
    text: &str,
    classified: Option<dock_base::auth::AuthError>,
    failure_kind: LlmFailureKind,
) -> LlmOutput {
    let id = request_id
        .as_deref()
        .map(|id| format!("，request-id: {id}"))
        .unwrap_or_default();
    let error = match classified {
        Some(err) => {
            let message = err.message();
            match request_id.as_deref() {
                Some(rid) if !message.contains(rid) => format!("{message}（request-id: {rid}）"),
                _ => message,
            }
        }
        None => format!("LLM HTTP {status}{id}\n{}", text.trim()),
    };
    LlmOutput {
        error: Some(error),
        failure_kind: Some(failure_kind),
        ..LlmOutput::default()
    }
}

fn missing_endpoint_error(model: &str, in_catalog: bool, backend: ApiBackend) -> String {
    if in_catalog {
        format!(
            "模型「{model}」没配 {} 协议的地址：在 config.toml 的 [model.\"{model}\"] 里写上 api_base_url。",
            backend.name()
        )
    } else {
        format!(
            "模型「{model}」不在模型目录里：检查模型名，或在 config.toml 里加上 [model.\"{model}\"] 并配好 api_base_url。"
        )
    }
}

/// 一段文本的 token 估算：ASCII 每 4 个字符算 1（向上取整），其余字符各算 1。
///
/// 上下文面板（`context/usage`）、压缩阈值、HTTP 后端在官方用量回来前的暂估、
/// 网关投影的 `item/system_prompt` / `item/system_reminder.tokens` 都用这一个，
/// 几处的数才对得上。
pub fn estimate_text_tokens(text: &str) -> u64 {
    let mut ascii = 0u64;
    let mut other = 0u64;
    for c in text.chars() {
        if c.is_ascii() {
            ascii += 1;
        } else {
            other += 1;
        }
    }
    other + ascii.saturating_add(3) / 4
}

fn estimate_prompt_tokens(request: &PromptRequest) -> u64 {
    // 与上下文面板同一口径：每段各自估再相加（见 `estimate_text_tokens`）。
    let est = estimate_text_tokens;
    let mut n = est(&request.system);
    for event in &request.history {
        n += match event {
            LogEvent::User(t) => est(&t.text),
            LogEvent::Prompt(t) | LogEvent::SystemReminder(t) => est(t),
            LogEvent::LlmStream(out) => est(&out.text),
            LogEvent::ToolExecute { content, .. } => est(content),
            LogEvent::PreStep | LogEvent::Notice { .. } | LogEvent::TurnEnd(_) => 0,
        };
    }
    n
}

fn messages(request: &PromptRequest, user_images: &[Vec<UserImage>], vision: bool) -> Vec<Value> {
    let mut out = vec![json!({"role":"system","content": request.system})];
    let mut user_i = 0usize;
    let mut pending: Vec<String> = Vec::new();
    // Images from this assistant turn's tool results — flushed once after all
    // role:tool messages for the turn (API rejects tool/user/tool interleaving).
    let mut pending_images: Vec<UserImage> = Vec::new();
    for event in &request.history {
        match event {
            LogEvent::User(text) => {
                flush_unmatched_tools(&mut out, &mut pending);
                flush_pending_tool_images(&mut out, &mut pending_images, vision);
                let images = user_images.get(user_i).cloned().unwrap_or_default();
                user_i += 1;
                out.push(user_message(text, &images, vision));
            }
            LogEvent::SystemReminder(text) => {
                flush_unmatched_tools(&mut out, &mut pending);
                flush_pending_tool_images(&mut out, &mut pending_images, vision);
                out.push(user_message(text, &[], vision));
            }
            LogEvent::LlmStream(llm) if !llm.tool_calls.is_empty() => {
                flush_unmatched_tools(&mut out, &mut pending);
                flush_pending_tool_images(&mut out, &mut pending_images, vision);
                let tool_calls: Vec<Value> = llm
                    .tool_calls
                    .iter()
                    .map(|c| {
                        json!({
                            "id": c.id,
                            "type": "function",
                            "function": {
                                "name": c.name,
                                "arguments": c.arguments,
                            }
                        })
                    })
                    .collect();
                let mut msg = json!({
                    "role": "assistant",
                    "tool_calls": tool_calls,
                });
                if !llm.text.is_empty() {
                    msg["content"] = json!(llm.text);
                }
                if let Some(reasoning) = dock_base::types::chat_reasoning_wire(llm) {
                    msg["reasoning"] = json!(reasoning);
                    msg["reasoning_content"] = json!(reasoning);
                }
                out.push(msg);
                pending = llm.tool_calls.iter().map(|c| c.id.clone()).collect();
            }
            LogEvent::LlmStream(llm)
                if !llm.text.is_empty()
                    || !llm.reasoning.is_empty()
                    || !llm.thinking_blocks.is_empty() =>
            {
                flush_unmatched_tools(&mut out, &mut pending);
                flush_pending_tool_images(&mut out, &mut pending_images, vision);
                let mut msg = json!({"role":"assistant","content": llm.text});
                if let Some(reasoning) = dock_base::types::chat_reasoning_wire(llm) {
                    msg["reasoning"] = json!(reasoning);
                    msg["reasoning_content"] = json!(reasoning);
                }
                out.push(msg);
            }
            LogEvent::ToolExecute {
                id,
                content,
                images,
                ..
            } => {
                if let Some(i) = pending.iter().position(|p| p == id) {
                    pending.remove(i);
                    out.push(tool_images::chat_tool_message(
                        id,
                        &tool_images::degrade_tool_text(content, images, vision),
                    ));
                    pending_images.extend(images.iter().cloned());
                    if pending.is_empty() {
                        flush_pending_tool_images(&mut out, &mut pending_images, vision);
                    }
                }
            }
            // Notice / TurnEnd 到不了这里（`model_history` 已滤掉）。
            LogEvent::PreStep
            | LogEvent::Prompt(_)
            | LogEvent::Notice { .. }
            | LogEvent::TurnEnd(_)
            | LogEvent::LlmStream(_) => {}
        }
    }
    flush_unmatched_tools(&mut out, &mut pending);
    flush_pending_tool_images(&mut out, &mut pending_images, vision);
    out
}

fn flush_unmatched_tools(out: &mut Vec<Value>, pending: &mut Vec<String>) {
    for id in pending.drain(..) {
        out.push(json!({
            "role": "tool",
            "tool_call_id": id,
            "content": INTERRUPTED_TOOL_RESULT,
        }));
    }
}

fn flush_pending_tool_images(
    out: &mut Vec<Value>,
    pending_images: &mut Vec<UserImage>,
    vision: bool,
) {
    if pending_images.is_empty() {
        return;
    }
    let images = std::mem::take(pending_images);
    if let Some(msg) = tool_images::chat_tool_images_user(&images, vision) {
        out.push(msg);
    }
}

/// 纯文本模型（`vision == false`）不带图：图片字节一个都不发，正文后面补一句说明。
fn user_message(text: &str, images: &[UserImage], vision: bool) -> Value {
    if images.is_empty() {
        return json!({"role": "user", "content": text});
    }
    if !vision {
        return json!({
            "role": "user",
            "content": tool_images::with_text_only_note(text, images.len()),
        });
    }
    use base64::Engine;
    let mut parts = Vec::new();
    if !text.trim().is_empty() {
        parts.push(json!({"type": "text", "text": text}));
    }
    for img in images {
        let b64 = base64::engine::general_purpose::STANDARD.encode(img.data.as_ref());
        parts.push(json!({
            "type": "image_url",
            "image_url": {
                "url": format!("data:{};base64,{b64}", img.mime)
            }
        }));
    }
    if parts.is_empty() {
        json!({"role": "user", "content": text})
    } else {
        json!({"role": "user", "content": parts})
    }
}

fn parse_chat_completion(body: &str) -> LlmOutput {
    let Ok(v) = serde_json::from_str::<Value>(body) else {
        return LlmOutput {
            text: body.to_string(),
            ..LlmOutput::default()
        };
    };
    let message = &v["choices"][0]["message"];
    let text = message["content"].as_str().unwrap_or("").to_string();
    let raw_reasoning = message["reasoning_content"]
        .as_str()
        .or_else(|| message["reasoning"].as_str())
        .map(str::to_string)
        .filter(|s| !s.is_empty())
        .or_else(|| reasoning_details_text(&message["reasoning_details"]))
        .unwrap_or_default();
    let (reasoning, thinking_blocks) =
        dock_base::types::reasoning_with_thinking_blocks(&raw_reasoning);
    let mut tool_calls = Vec::new();
    if let Some(calls) = message["tool_calls"].as_array() {
        for (i, call) in calls.iter().enumerate() {
            let id = call["id"]
                .as_str()
                .map(str::to_string)
                .unwrap_or_else(|| format!("call-{i}"));
            let name = call["function"]["name"].as_str().unwrap_or("").to_string();
            let arguments = match &call["function"]["arguments"] {
                Value::String(s) => s.clone(),
                other => other.to_string(),
            };
            if !name.is_empty() {
                tool_calls.push(ToolCall {
                    id,
                    name,
                    arguments,
                });
            }
        }
    }
    LlmOutput {
        text,
        reasoning,
        tool_calls,
        thinking_blocks,
        ..LlmOutput::default()
    }
}

fn reasoning_details_text(details: &Value) -> Option<String> {
    let arr = details.as_array()?;
    let mut buf = String::new();
    for item in arr {
        let piece = item["text"]
            .as_str()
            .or_else(|| item["summary"].as_str())
            .unwrap_or("");
        if !piece.is_empty() {
            buf.push_str(piece);
        }
    }
    (!buf.is_empty()).then_some(buf)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    /// 决策模型（`api_backends = ["systemone"]`）不能拿来对话：不发请求，直接说清楚。
    #[tokio::test]
    async fn a_decision_model_cannot_be_used_to_chat() {
        let env = dock_base::test_env::scoped().home();
        let home = std::env::var("DOCK_HOME").unwrap();
        std::fs::write(
            std::path::Path::new(&home).join("config.toml"),
            "[model.judge]\napi_backends = [\"systemone\"]\napi_base_url = \"http://127.0.0.1:9/v1\"\n",
        )
        .unwrap();
        let cfg = SampleConfig {
            model: "judge".into(),
            ..SampleConfig::default()
        };
        let out = tokio::time::timeout(
            Duration::from_secs(3),
            sample(&cfg, &NoHost, empty_request(), Box::new(|_| {})),
        )
        .await
        .expect("retries_429 timed out");
        drop(env);
        let error = out.error.unwrap_or_default();
        assert!(error.contains("决策模型"), "{error}");
    }

    #[test]
    fn estimate_text_tokens_counts_ascii_by_four_and_the_rest_by_one() {
        assert_eq!(estimate_text_tokens(""), 0);
        assert_eq!(estimate_text_tokens("abcd"), 1);
        assert_eq!(estimate_text_tokens("abcde"), 2);
        assert_eq!(estimate_text_tokens("规约"), 2);
        assert_eq!(estimate_text_tokens("Hello 世界, dock!"), 6);
    }

    /// 订阅通道：配置冲突与「没装插件」都要在**发请求之前**报出来。
    ///
    /// 发出去就晚了——订阅通道的请求消耗用户套餐里的额度。
    #[tokio::test]
    async fn subscription_path_reports_problems_before_sending() {
        let manager = AuthManager::default();

        // 同时写死密钥 = 配置错误。
        let mut choice = model("plan");
        choice.auth = Some("chatgpt".into());
        choice.api_key = Some("sk-inline".into());
        let err = resolve_subscription(Some(&manager), &choice, "chatgpt")
            .await
            .unwrap_err();
        assert!(err.0.contains("api_key"), "{err:?}");

        // 没装那个插件 = 用不了，不是崩。
        choice.api_key = None;
        let err = resolve_subscription(Some(&manager), &choice, "chatgpt")
            .await
            .unwrap_err();
        assert!(err.0.contains("没有装"), "{err:?}");
        // 鉴权服务没挂上也一样在发请求之前报。
        let err = resolve_subscription(None, &choice, "chatgpt")
            .await
            .unwrap_err();
        assert!(err.0.contains("鉴权服务没挂上"), "{err:?}");
    }

    /// 订阅通道的请求体约束、基址、Bearer 都跟着 provider 走（用**真的** ChatGPT
    /// provider + 临时凭据目录）。没登录要在发请求之前报出来。
    ///
    /// 约束**不能逐模型关掉**：早先有个 `plan_usage = false`，关掉后照样打官方
    /// 地址、却不带 `store:false` / `stream:true`——官方要求每个请求都带，只会 400。
    #[tokio::test]
    async fn the_subscription_follows_the_provider_policy() {
        let dir = tempfile::tempdir().unwrap();
        let store = dock_auth::CredentialStore::new(dir.path().to_path_buf());
        let manager = AuthManager::default();
        let _hold = manager.register(Arc::new(dock_auth::ChatGptProvider::new(store.clone())));

        let mut choice = model("plan");
        choice.auth = Some("chatgpt".into());

        // 装了插件但没登录 = 也要在发请求之前报出来。
        let err = resolve_subscription(Some(&manager), &choice, "chatgpt")
            .await
            .unwrap_err();
        assert!(err.0.contains("还没登录"), "{err:?}");

        let now = dock_auth::credentials_now();
        store
            .save(&dock_auth::Credential {
                schema_version: 1,
                generation: 1,
                email: Some("a@b.c".into()),
                issuer: "https://auth.openai.com".into(),
                subject: "sub".into(),
                client_id: "oaiapp_x".into(),
                id_token: "id".into(),
                access_token: "lease-token".into(),
                refresh_token: "refresh".into(),
                expires_at: now + 3600,
                scopes: vec!["openid".into(), "chatgpt.tokens.use.direct".into()],
                saved_at: now,
                ext_agent_host_id: "urn:uuid:test".into(),
            })
            .unwrap();
        store.set_active("oaiapp_x").unwrap();

        let resolved = resolve_subscription(Some(&manager), &choice, "chatgpt")
            .await
            .expect("订阅通道可用");
        assert_eq!(resolved.policy, dock_auth::chatgpt_policy());
        assert_eq!(resolved.bearer, "lease-token");
        assert_eq!(
            resolved.api_base.as_deref(),
            Some("https://api.openai.com/v1")
        );
    }

    /// 走**真正的集成点** `WireAcc::ingest`，不是只测 `chat_stream_error` 本身。
    ///
    /// 这是上一版漏掉的那一步：`ChatCompletionChunk` 的字段全是 `serde(default)`
    /// 且不拒未知字段，`{"error":{…}}` 会**成功**解析成 `choices` 为空的 chunk，
    /// 所以把错误判定放在解析失败的 `else` 里等于永远不触发。单测 helper 测不
    /// 出这件事，必须从 `ingest` 进。
    #[test]
    fn chat_error_envelope_is_caught_by_ingest_not_parsed_as_empty_chunk() {
        for raw in [
            r#"{"error":{"message":"rate limit exceeded","type":"rate_limit_error"}}"#,
            r#"{"error":"rate limit exceeded"}"#,
        ] {
            // 前提复述：它确实能解析成一个空 chunk —— 正是缺陷成因。
            let as_chunk = serde_json::from_str::<ChatCompletionChunk>(raw);
            assert!(as_chunk.is_ok_and(|c| c.choices.is_empty()), "{raw}");

            let mut acc = WireAcc::new(ApiBackend::ChatCompletions, "m");
            let deltas = acc.ingest(raw);
            assert!(deltas.is_empty(), "错误帧不该产生增量：{raw}");
            let out = acc.finish();
            assert!(out.text.is_empty(), "错误漏进 text：{}", out.text);
            assert!(
                out.error
                    .as_deref()
                    .is_some_and(|e| e.contains("rate limit")),
                "错误被吞掉了：{:?}（{raw}）",
                out.error
            );
        }
    }

    /// 正常增量帧不能被错误判定劫走——误判一条有内容的 chunk 会把整轮正文吞掉。
    #[test]
    fn chat_ordinary_frames_still_accumulate() {
        let mut acc = WireAcc::new(ApiBackend::ChatCompletions, "m");
        acc.ingest(r#"{"choices":[{"delta":{"content":"he"}}]}"#);
        // 有些代理会在正常帧上带 `"error": null`。
        acc.ingest(r#"{"choices":[{"delta":{"content":"llo"}}],"error":null}"#);
        let out = acc.finish();
        assert_eq!(out.text, "hello");
        assert_eq!(out.error, None);
    }

    /// 采样失败详情不进 chat/completions 的 `messages`（与另两条 wire 同一条
    /// 承诺）。三条都验，是因为「不进上下文」靠的是各自 builder 的门槛条件，
    /// 谁改宽了都会悄悄破功。
    #[test]
    fn llm_error_never_reaches_the_wire() {
        let request = PromptRequest {
            system: "s".into(),
            history: vec![
                LogEvent::User("hi".into()),
                LogEvent::LlmStream(LlmOutput {
                    error: Some("llm stream failed: [传输] connection reset by peer".into()),
                    ..LlmOutput::default()
                }),
            ],
            tools: vec![],
        };
        let chat =
            serde_json::to_string(&chat_body("m", &request, &[], &WireParams::default())).unwrap();
        let msgs = serde_json::to_string(&messages::body(
            "m",
            &request,
            &[],
            &WireParams::default(),
            true,
        ))
        .unwrap();
        let resp = serde_json::to_string(&responses::body(
            "m",
            &request,
            &[],
            &WireParams::default(),
            None,
        ))
        .unwrap();
        for (name, json) in [("chat", &chat), ("messages", &msgs), ("responses", &resp)] {
            assert!(
                !json.contains("llm stream failed"),
                "{name} wire leaked stream failure: {json}"
            );
            assert!(
                !json.contains("connection reset"),
                "{name} wire leaked detail: {json}"
            );
        }
    }

    #[test]
    fn stream_transport_error_goes_to_error_not_text() {
        let out = merge_stream_transport_error(
            LlmOutput::default(),
            "boom".into(),
            LlmFailureKind::Transport,
        );
        assert!(out.text.is_empty(), "{}", out.text);
        assert_eq!(out.failure_kind, Some(LlmFailureKind::Transport));
        assert!(
            out.error
                .as_deref()
                .is_some_and(|e| e.contains("llm stream failed") && e.contains("boom")),
            "{:?}",
            out.error
        );
    }

    #[test]
    fn stream_transport_error_keeps_partial_text() {
        let out = merge_stream_transport_error(
            LlmOutput {
                text: "he".into(),
                ..LlmOutput::default()
            },
            "boom".into(),
            LlmFailureKind::Transport,
        );
        assert_eq!(out.text, "he");
        assert!(
            out.error
                .as_deref()
                .is_some_and(|e| e.contains("llm stream failed") && e.contains("boom")),
            "{:?}",
            out.error
        );
    }

    #[test]
    fn stream_transport_error_does_not_clobber_existing_error() {
        let out = merge_stream_transport_error(
            LlmOutput {
                error: Some("first".into()),
                ..LlmOutput::default()
            },
            "boom".into(),
            LlmFailureKind::Transport,
        );
        assert_eq!(out.error.as_deref(), Some("first"));
        assert!(out.text.is_empty());
    }

    /// reqwest 的 `Display` 只印外壳，真正的原因在 `source()` 链里——摊平函数
    /// 必须把链上每一环都带出来，否则报错永远只有那句没信息量的话。
    #[test]
    fn transport_detail_walks_the_source_chain() {
        #[derive(Debug)]
        struct Inner;
        impl std::fmt::Display for Inner {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                write!(f, "connection reset by peer")
            }
        }
        impl std::error::Error for Inner {}
        #[derive(Debug)]
        struct Outer(Inner);
        impl std::fmt::Display for Outer {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                write!(f, "error sending request")
            }
        }
        impl std::error::Error for Outer {
            fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
                Some(&self.0)
            }
        }
        let chain = error_chain(&Outer(Inner));
        assert!(chain.contains("error sending request"), "{chain}");
        assert!(chain.contains("connection reset by peer"), "{chain}");
    }

    fn model(id: &str) -> config::ModelChoice {
        config::ModelChoice {
            id: id.into(),
            name: id.into(),
            description: String::new(),
            api_base_url: None,
            api_key: None,
            env_key: None,
            context_window: None,
            api_backends: vec![ApiBackend::ChatCompletions],
            decision: false,
            backend_overrides: Default::default(),
            pricing: None,
            provider: None,
            auth_scheme: None,
            api_model: None,
            prompt_cache: None,
            max_output_tokens: None,
            reasoning: None,
            reasoning_effort: None,
            reasoning_efforts: None,
            supports_images: None,
            auth: None,
        }
    }

    fn empty_request() -> PromptRequest {
        PromptRequest {
            system: "s".into(),
            history: vec![LogEvent::User("hi".into())],
            tools: vec![],
        }
    }

    /// 目录里没这个模型（或压根没 config）时不替上游做任何假设。
    #[test]
    fn wire_params_default_to_sending_nothing() {
        let params = WireParams::resolve(None, None, None);
        assert_eq!(params.reasoning, Reasoning::On);
        assert!(params.effort.is_empty(), "强度缺省不发");
        assert_eq!(params.max_output_tokens, None);
        assert!(params.images, "未知模型按多模态处理");
    }

    #[test]
    fn wire_params_come_from_model_config() {
        let mut choice = model("m");
        choice.reasoning_effort = Some("high".into());
        choice.max_output_tokens = Some(8192);
        choice.supports_images = Some(false);
        let params = WireParams::resolve(Some(&choice), None, None);
        assert_eq!(params.effort, "high");
        assert_eq!(params.max_output_tokens, Some(8192));
        assert!(!params.images);

        choice.reasoning = Some(false);
        let params = WireParams::resolve(Some(&choice), None, None);
        assert_eq!(params.reasoning, Reasoning::Unsupported);
        assert!(params.effort.is_empty(), "不支持推理就不带强度");
    }

    /// 这次委派点名的强度 / 输出上限压过模型目录的默认值。
    ///
    /// 只有受限子会话挂得上 `"model-override"`（workflow 脚本的
    /// `agent(effort:, max_output_tokens:)`），主会话永远没有这一项。
    #[test]
    fn wire_params_take_the_delegation_override_first() {
        let mut choice = model("m");
        choice.reasoning_effort = Some("high".into());
        choice.max_output_tokens = Some(8192);
        let over = Override {
            effort: Some("low".into()),
            max_output_tokens: Some(1024),
            strip_images: false,
        };
        let params = WireParams::resolve(Some(&choice), None, Some(&over));
        assert_eq!(params.effort, "low");
        assert_eq!(params.max_output_tokens, Some(1024));

        // 没点名的那几项照旧回落到模型目录。
        let partial = Override::default();
        let params = WireParams::resolve(Some(&choice), None, Some(&partial));
        assert_eq!(params.effort, "high");
        assert_eq!(params.max_output_tokens, Some(8192));

        // 模型不支持推理时，点名的强度也不发——那个字段对这个端点是未知字段。
        choice.reasoning = Some(false);
        let params = WireParams::resolve(Some(&choice), None, Some(&over));
        assert_eq!(params.reasoning, Reasoning::Unsupported);
        assert!(params.effort.is_empty());
    }

    #[test]
    fn wire_params_strip_images_overrides_model_vision() {
        let mut choice = model("vision-m");
        choice.supports_images = Some(true);
        let over = Override {
            strip_images: true,
            ..Override::default()
        };
        let params = WireParams::resolve(Some(&choice), None, Some(&over));
        assert!(!params.images);
    }

    type MockReply = (u16, Vec<(&'static str, &'static str)>, String, u64);

    async fn spawn_mock_http_server(
        replies: Vec<MockReply>,
    ) -> (
        String,
        std::sync::Arc<std::sync::atomic::AtomicUsize>,
        tokio::task::JoinHandle<()>,
    ) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let hits = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let hits_bg = hits.clone();
        let handle = tokio::spawn(async move {
            let mut iter = replies.into_iter();
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                let (status, headers, body, hang_ms) = iter.next().unwrap_or_else(|| {
                    (
                        500,
                        vec![("content-type", "text/plain")],
                        "unexpected extra request".into(),
                        0,
                    )
                });
                hits_bg.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                tokio::spawn(async move {
                    // 读完整个请求头与 body，避免提前 close 触发 TCP RST。
                    let mut raw = Vec::new();
                    let mut tmp = [0u8; 4096];
                    let mut content_len: Option<usize> = None;
                    let mut header_end: Option<usize> = None;
                    while let Ok(n) = sock.read(&mut tmp).await {
                        if n == 0 {
                            break;
                        }
                        raw.extend_from_slice(&tmp[..n]);
                        if header_end.is_none() {
                            if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                                header_end = Some(pos + 4);
                                let head_str = String::from_utf8_lossy(&raw[..pos]);
                                content_len = head_str.lines().find_map(|l| {
                                    let (k, v) = l.split_once(':')?;
                                    k.trim()
                                        .eq_ignore_ascii_case("content-length")
                                        .then(|| v.trim().parse::<usize>().ok())
                                        .flatten()
                                });
                            }
                        }
                        if let Some(end) = header_end {
                            if raw.len() >= end + content_len.unwrap_or(0) {
                                break;
                            }
                        }
                    }
                    let mut head = format!("HTTP/1.1 {status} OK\r\nconnection: close\r\n");
                    let has_len = headers
                        .iter()
                        .any(|(k, _)| k.eq_ignore_ascii_case("content-length"));
                    let is_sse = headers.iter().any(|(k, v)| {
                        k.eq_ignore_ascii_case("content-type") && v.contains("event-stream")
                    });
                    for (k, v) in headers {
                        head.push_str(&format!("{k}: {v}\r\n"));
                    }
                    if !has_len && !is_sse {
                        head.push_str(&format!("content-length: {}\r\n", body.len()));
                    }
                    head.push_str("\r\n");
                    let _ = sock.write_all(head.as_bytes()).await;
                    let _ = sock.write_all(body.as_bytes()).await;
                    let _ = sock.flush().await;
                    if hang_ms > 0 {
                        tokio::time::sleep(Duration::from_millis(hang_ms)).await;
                    }
                });
            }
        });
        (format!("http://{addr}/v1"), hits, handle)
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn retries_429_rate_limit_and_succeeds() {
        let _env = dock_base::test_env::scoped().home();
        let home = std::env::var("DOCK_HOME").unwrap();
        let (base, hits, server) = spawn_mock_http_server(vec![
            (
                429,
                vec![
                    ("content-type", "application/json"),
                    ("retry-after-ms", "20"),
                ],
                r#"{"error":{"code":"rate_limit_exceeded","message":"TPM limit"}}"#.into(),
                0,
            ),
            (
                200,
                vec![("content-type", "text/event-stream")],
                "data: {\"type\":\"response.output_text.delta\",\"delta\":\"recovered\"}\n\ndata: {\"type\":\"response.completed\",\"response\":{\"id\":\"r1\"}}\n\n".into(),
                0,
            ),
        ])
        .await;
        std::fs::write(
            std::path::Path::new(&home).join("config.toml"),
            format!("[model.\"rl-test\"]\napi_base_url = \"{base}\"\napi_key = \"sk-test\"\nmax_retries = 2\n"),
        )
        .unwrap();
        #[derive(Default)]
        struct RetrySpy {
            notices: std::sync::Mutex<Vec<SampleRetryNotice>>,
        }
        impl SampleHost for RetrySpy {
            fn on_retry(&self, notice: &SampleRetryNotice) {
                self.notices.lock().unwrap().push(notice.clone());
            }
        }
        let spy = RetrySpy::default();
        let cfg = SampleConfig {
            model: "rl-test".into(),
            ..SampleConfig::default()
        };
        let out = tokio::time::timeout(
            Duration::from_secs(3),
            sample(&cfg, &spy, empty_request(), Box::new(|_| {})),
        )
        .await
        .expect("retries_429 timed out");
        server.abort();
        assert_eq!(out.error, None, "{out:?}");
        assert_eq!(out.text, "recovered");
        assert_eq!(hits.load(std::sync::atomic::Ordering::SeqCst), 2);
        let notices = spy.notices.lock().unwrap();
        assert_eq!(notices.len(), 1);
        assert_eq!(notices[0].attempt, 1);
        assert_eq!(notices[0].max_attempts, 2);
        assert!(notices[0].reason.contains("429"), "{notices:?}");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn stream_idle_timeout_retries_before_output_and_keeps_partial_text_after_output() {
        let _env = dock_base::test_env::scoped().home();
        let home = std::env::var("DOCK_HOME").unwrap();
        // 1) 首包前卡住超时 -> 触发重试并成功；
        // 2) 吐出部分正文 + 半截工具调用后卡住超时 -> 保留正文、丢弃工具调用并报 Timeout。
        let (base, hits, server) = spawn_mock_http_server(vec![
            (200, vec![("content-type", "text/event-stream")], String::new(), 3000),
            (
                200,
                vec![("content-type", "text/event-stream")],
                "data: {\"type\":\"response.output_text.delta\",\"delta\":\"ok\"}\n\ndata: {\"type\":\"response.completed\",\"response\":{\"id\":\"r1\"}}\n\n".into(),
                0,
            ),
            (
                200,
                vec![("content-type", "text/event-stream")],
                "data: {\"type\":\"response.output_text.delta\",\"delta\":\"half\"}\n\ndata: {\"type\":\"response.output_item.added\",\"output_index\":1,\"item\":{\"type\":\"function_call\",\"call_id\":\"c1\",\"name\":\"bash\"}}\n\ndata: {\"type\":\"response.function_call_arguments.delta\",\"output_index\":1,\"delta\":\"{\\\"cmd\\\"\"}\n\n".into(),
                3000,
            ),
        ])
        .await;
        std::fs::write(
            std::path::Path::new(&home).join("config.toml"),
            format!("[model.\"idle-test\"]\napi_base_url = \"{base}\"\napi_key = \"sk-test\"\nstream_idle_timeout_secs = 1\nmax_retries = 2\n"),
        )
        .unwrap();
        let cfg = SampleConfig {
            model: "idle-test".into(),
            ..SampleConfig::default()
        };
        let first = sample(&cfg, &NoHost, empty_request(), Box::new(|_| {})).await;
        assert_eq!(first.error, None, "{first:?}");
        assert_eq!(first.text, "ok");
        assert_eq!(hits.load(std::sync::atomic::Ordering::SeqCst), 2);

        let second = sample(&cfg, &NoHost, empty_request(), Box::new(|_| {})).await;
        server.abort();
        assert_eq!(second.text, "half");
        assert!(second.tool_calls.is_empty(), "半截工具调用不能保留");
        assert_eq!(second.failure_kind, Some(LlmFailureKind::Timeout));
        assert!(second
            .error
            .as_deref()
            .is_some_and(|e| e.contains("空闲超时")));
        assert_eq!(hits.load(std::sync::atomic::Ordering::SeqCst), 3);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn circuit_breaker_opens_after_repeated_server_errors() {
        let _env = dock_base::test_env::scoped().home();
        let home = std::env::var("DOCK_HOME").unwrap();
        let replies = (0..5)
            .map(|_| (500, vec![("content-type", "text/plain")], "down".into(), 0))
            .collect();
        let (base, hits, server) = spawn_mock_http_server(replies).await;
        std::fs::write(
            std::path::Path::new(&home).join("config.toml"),
            format!("[model.\"cb-test\"]\napi_base_url = \"{base}\"\napi_key = \"sk-test\"\nmax_retries = 0\n"),
        )
        .unwrap();
        let cfg = SampleConfig {
            model: "cb-test".into(),
            ..SampleConfig::default()
        };
        for _ in 0..5 {
            let out = tokio::time::timeout(
                Duration::from_secs(3),
                sample(&cfg, &NoHost, empty_request(), Box::new(|_| {})),
            )
            .await
            .expect("retries_429 timed out");
            assert_eq!(out.failure_kind, Some(LlmFailureKind::ServerOverloaded));
        }
        assert_eq!(hits.load(std::sync::atomic::Ordering::SeqCst), 5);

        // 第 6 次请求被熔断器直接拦截，不打上游。
        let fast_fail = sample(&cfg, &NoHost, empty_request(), Box::new(|_| {})).await;
        server.abort();
        assert_eq!(fast_fail.failure_kind, Some(LlmFailureKind::CircuitOpen));
        assert_eq!(hits.load(std::sync::atomic::Ordering::SeqCst), 5);
    }

    /// 熔断按 端点 + 模型 分开：同一家的一个模型连着 5xx 跳闸了，同一个地址上的另一个
    /// 模型（备用名单里常见的情形）照样打得到上游。
    #[tokio::test(flavor = "multi_thread")]
    async fn the_breaker_trips_per_model_not_per_endpoint() {
        let _env = dock_base::test_env::scoped().home();
        let home = std::env::var("DOCK_HOME").unwrap();
        let mut replies: Vec<MockReply> = (0..5)
            .map(|_| (500, vec![("content-type", "text/plain")], "down".into(), 0))
            .collect();
        replies.push((
            200,
            vec![("content-type", "text/event-stream")],
            "data: {\"type\":\"response.output_text.delta\",\"delta\":\"ok\"}\n\ndata: {\"type\":\"response.completed\",\"response\":{\"id\":\"r1\"}}\n\n".into(),
            0,
        ));
        let (base, hits, server) = spawn_mock_http_server(replies).await;
        std::fs::write(
            std::path::Path::new(&home).join("config.toml"),
            format!("[model.\"cb-a\"]\napi_base_url = \"{base}\"\napi_key = \"sk-test\"\nmax_retries = 0\n\n[model.\"cb-b\"]\napi_base_url = \"{base}\"\napi_key = \"sk-test\"\nmax_retries = 0\n"),
        )
        .unwrap();
        let a = SampleConfig {
            model: "cb-a".into(),
            ..SampleConfig::default()
        };
        for _ in 0..5 {
            let out = sample(&a, &NoHost, empty_request(), Box::new(|_| {})).await;
            assert_eq!(out.failure_kind, Some(LlmFailureKind::ServerOverloaded));
        }
        let blocked = sample(&a, &NoHost, empty_request(), Box::new(|_| {})).await;
        assert_eq!(blocked.failure_kind, Some(LlmFailureKind::CircuitOpen));

        let b = SampleConfig {
            model: "cb-b".into(),
            ..SampleConfig::default()
        };
        let out = tokio::time::timeout(
            Duration::from_secs(3),
            sample(&b, &NoHost, empty_request(), Box::new(|_| {})),
        )
        .await
        .expect("cb-b timed out");
        server.abort();
        assert_eq!(out.error, None, "{out:?}");
        assert_eq!(out.text, "ok");
        assert_eq!(hits.load(std::sync::atomic::Ordering::SeqCst), 6);
    }

    /// 半开态的探测请求拿到 4xx / 429：上游回了话，端点是通的——放回槽位、恢复 Closed，
    /// 不能让探测槽一直占着，后面的请求白白再被挡一个冷却窗口。
    #[test]
    fn a_client_error_closes_a_half_open_breaker() {
        let cb = circuit_breaker::CircuitBreaker::new(circuit_breaker::BreakerConfig::default());
        let t0 = Instant::now();
        for _ in 0..5 {
            cb.record_at(false, t0);
        }
        assert!(cb.check_at(t0).is_err(), "跳闸了");
        let later = t0 + Duration::from_secs(31);
        assert!(cb.check_at(later).is_ok(), "冷却过后放一个探测");
        assert_eq!(cb.state(), circuit_breaker::BreakerState::HalfOpen);
        record_breaker_outcome(
            &cb,
            &LlmOutput {
                error: Some("429".into()),
                failure_kind: Some(LlmFailureKind::RateLimit {
                    retry_after_ms: None,
                }),
                ..LlmOutput::default()
            },
        );
        assert_eq!(cb.state(), circuit_breaker::BreakerState::Closed);
        assert!(cb.check_at(later).is_ok());
    }

    /// 上游要等的时间太长（额度一小时后重置）：不在请求里干睡，报出去交给账号轮换 /
    /// 备用模型，或者让人看见。
    #[tokio::test(flavor = "multi_thread")]
    async fn a_long_retry_after_is_reported_not_slept() {
        let _env = dock_base::test_env::scoped().home();
        let home = std::env::var("DOCK_HOME").unwrap();
        let (base, hits, server) = spawn_mock_http_server(vec![(
            429,
            vec![
                ("content-type", "application/json"),
                ("retry-after", "3600"),
            ],
            r#"{"error":{"code":"rate_limit_exceeded","message":"slow down"}}"#.into(),
            0,
        )])
        .await;
        std::fs::write(
            std::path::Path::new(&home).join("config.toml"),
            format!("[model.\"ra-long\"]\napi_base_url = \"{base}\"\napi_key = \"sk-test\"\nmax_retries = 2\n"),
        )
        .unwrap();
        let cfg = SampleConfig {
            model: "ra-long".into(),
            ..SampleConfig::default()
        };
        let out = tokio::time::timeout(
            Duration::from_secs(3),
            sample(&cfg, &NoHost, empty_request(), Box::new(|_| {})),
        )
        .await
        .expect("不该睡一小时");
        server.abort();
        assert!(
            matches!(out.failure_kind, Some(LlmFailureKind::RateLimit { .. })),
            "{out:?}"
        );
        assert_eq!(hits.load(std::sync::atomic::Ordering::SeqCst), 1);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn gzip_compression_extra_headers_telemetry_and_ws_fallback_work_e2e() {
        use std::io::Read as _;
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        #[derive(Default)]
        struct RecordingHost {
            telemetry: std::sync::Mutex<Vec<SampleTelemetry>>,
        }

        impl SampleHost for RecordingHost {
            fn identity(&self) -> String {
                "p2-gzip-ws-test".into()
            }

            fn record_telemetry(&self, telemetry: SampleTelemetry) {
                self.telemetry.lock().unwrap().push(telemetry);
            }
        }

        let _env = dock_base::test_env::scoped().home();
        let home = std::env::var("DOCK_HOME").unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let saw_gzip = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let saw_extra = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let saw_gzip_srv = saw_gzip.clone();
        let saw_extra_srv = saw_extra.clone();

        let server = tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                let saw_gzip_srv = saw_gzip_srv.clone();
                let saw_extra_srv = saw_extra_srv.clone();
                tokio::spawn(async move {
                    let mut raw = Vec::new();
                    let mut tmp = [0u8; 4096];
                    let header_end = loop {
                        let n = sock.read(&mut tmp).await.unwrap_or(0);
                        if n == 0 {
                            return;
                        }
                        raw.extend_from_slice(&tmp[..n]);
                        if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                            break pos + 4;
                        }
                    };
                    let head = String::from_utf8_lossy(&raw[..header_end]).to_string();
                    let head_lower = head.to_ascii_lowercase();
                    // 若是 WebSocket 握手请求，直接返回 426 触发 WS -> HTTP SSE 降级
                    if head_lower.contains("upgrade: websocket") {
                        let _ = sock
                            .write_all(b"HTTP/1.1 426 Upgrade Required\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                            .await;
                        return;
                    }
                    let content_len = head_lower
                        .lines()
                        .find_map(|l| l.strip_prefix("content-length:"))
                        .and_then(|v| v.trim().parse::<usize>().ok())
                        .unwrap_or(0);
                    while raw.len() < header_end + content_len {
                        let n = sock.read(&mut tmp).await.unwrap_or(0);
                        if n == 0 {
                            break;
                        }
                        raw.extend_from_slice(&tmp[..n]);
                    }
                    let req_body = &raw[header_end..header_end + content_len];
                    if head_lower.contains("x-custom-trace: dock-p2") {
                        saw_extra_srv.store(true, std::sync::atomic::Ordering::SeqCst);
                    }
                    if head_lower.contains("content-encoding: gzip") {
                        let mut decoder = flate2::read::GzDecoder::new(req_body);
                        let mut json_str = String::new();
                        if decoder.read_to_string(&mut json_str).is_ok()
                            && serde_json::from_str::<Value>(&json_str).is_ok()
                        {
                            saw_gzip_srv.store(true, std::sync::atomic::Ordering::SeqCst);
                        }
                    }
                    let sse = "data: {\"type\":\"response.output_text.delta\",\"delta\":\"ws-fallback-ok\"}\n\ndata: {\"type\":\"response.completed\",\"response\":{\"id\":\"r1\"}}\n\n";
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nX-RateLimit-Remaining-Requests: 77\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        sse.len(),
                        sse
                    );
                    let _ = sock.write_all(resp.as_bytes()).await;
                });
            }
        });

        let base = format!("http://{addr}/v1");
        std::fs::write(
            std::path::Path::new(&home).join("config.toml"),
            format!(
                "[model.\"p2-gzip-test\"]\napi_base_url = \"{base}\"\napi_key = \"sk-test\"\nrequest_compression = \"gzip\"\nuse_websocket = true\nmax_retries = 0\n\n[model.\"p2-gzip-test\".extra_headers]\nX-Custom-Trace = \"dock-p2\"\n"
            ),
        )
        .unwrap();

        let cfg = SampleConfig {
            model: "p2-gzip-test".into(),
            ..SampleConfig::default()
        };
        let mut req = empty_request();
        // 超过 64KB 门槛，确保真正走 gzip 压缩路径
        req.history
            .push(LogEvent::User("x".repeat(70 * 1024).into()));
        let host = RecordingHost::default();
        let out = tokio::time::timeout(
            Duration::from_secs(3),
            sample(&cfg, &host, req, Box::new(|_| {})),
        )
        .await
        .expect("p2 test timed out");
        server.abort();

        assert_eq!(out.error, None, "{out:?}");
        assert_eq!(out.text, "ws-fallback-ok");
        assert!(
            saw_gzip.load(std::sync::atomic::Ordering::SeqCst),
            "未收到 gzip 请求体"
        );
        assert!(
            saw_extra.load(std::sync::atomic::Ordering::SeqCst),
            "未收到 extra_headers"
        );
        let telemetry = host.telemetry.lock().unwrap();
        assert_eq!(telemetry.len(), 1);
        assert!(telemetry[0].compressed);
        assert_eq!(
            telemetry[0]
                .rate_limit
                .as_ref()
                .and_then(|r| r.remaining_requests),
            Some(77)
        );
    }

    /// 三态各自发什么：不支持 = 什么都不发，关掉 = 显式 none，开着 = 按强度。
    #[test]
    fn chat_body_reasoning_is_three_state() {
        let req = empty_request();
        let mut params = WireParams {
            reasoning: Reasoning::Unsupported,
            ..WireParams::default()
        };
        let body = chat_body("m", &req, &[], &params);
        assert!(body.get("reasoning").is_none(), "{body}");
        assert!(body.get("reasoning_effort").is_none(), "{body}");

        params.reasoning = Reasoning::Off;
        let body = chat_body("m", &req, &[], &params);
        assert_eq!(body["reasoning"]["effort"], "none");
        assert_eq!(body["reasoning_effort"], "none");

        params.reasoning = Reasoning::On;
        let body = chat_body("m", &req, &[], &params);
        assert!(body.get("reasoning").is_none(), "没指定强度就不发：{body}");

        params.effort = "high".into();
        let body = chat_body("m", &req, &[], &params);
        assert_eq!(body["reasoning"]["effort"], "high");
        assert_eq!(body["reasoning_effort"], "high");
    }

    #[test]
    fn chat_body_sends_max_tokens_only_when_configured() {
        let req = empty_request();
        let params = WireParams::default();
        assert!(chat_body("m", &req, &[], &params)
            .get("max_tokens")
            .is_none());
        let params = WireParams {
            max_output_tokens: Some(4096),
            ..WireParams::default()
        };
        assert_eq!(chat_body("m", &req, &[], &params)["max_tokens"], 4096);
    }

    #[test]
    fn llm_user_agent_is_dock_version() {
        assert_eq!(LLM_USER_AGENT, concat!("dock/", env!("CARGO_PKG_VERSION")));
        assert!(LLM_USER_AGENT.starts_with("dock/"));
    }

    #[test]
    fn parses_tool_call() {
        let body = r#"{
            "choices":[{
                "message":{
                    "content":null,
                    "tool_calls":[{
                        "id":"1",
                        "type":"function",
                        "function":{"name":"list_dir","arguments":"{\"target_directory\":\".\"}"}
                    }]
                }
            }]
        }"#;
        let out = parse_chat_completion(body);
        assert_eq!(out.tool_calls[0].name, "list_dir");
        assert!(out.tool_calls[0].arguments.contains("target_directory"));
    }

    #[test]
    fn parses_openrouter_reasoning_details_message() {
        let body = r#"{
            "choices":[{
                "message":{
                    "content":"answer",
                    "reasoning_details":[
                        {"type":"reasoning.text","text":"think hard"}
                    ]
                }
            }]
        }"#;
        let out = parse_chat_completion(body);
        assert_eq!(out.text, "answer");
        assert_eq!(out.reasoning, "think hard");
    }

    /// 兼容层把 signature 塞进 reasoning_content：拆出来存 thinking_blocks，
    /// 下一轮 chat 回放再包回去。
    #[test]
    fn chat_parses_and_replays_signature_in_reasoning_content() {
        let body = r#"{
            "choices":[{
                "message":{
                    "content":"ok",
                    "reasoning_content":"plan <signature>SIG123</signature>"
                }
            }]
        }"#;
        let out = parse_chat_completion(body);
        assert_eq!(out.reasoning, "plan ");
        assert_eq!(
            out.thinking_blocks,
            vec![dock_base::types::ThinkingBlock::Thinking {
                thinking: "plan ".into(),
                signature: "SIG123".into(),
            }]
        );
        let req = PromptRequest {
            system: String::new(),
            history: vec![LogEvent::User("hi".into()), LogEvent::LlmStream(out)],
            tools: vec![],
        };
        let msgs = messages(&req, &[], true);
        // [0]=system [1]=user [2]=assistant
        let reasoning = msgs[2]["reasoning_content"].as_str().unwrap();
        assert!(reasoning.contains("plan "), "{reasoning}");
        assert!(
            reasoning.contains("<signature>SIG123</signature>"),
            "{reasoning}"
        );
        assert!(!msgs[2]["reasoning"].as_str().unwrap().is_empty());
    }

    #[test]
    fn messages_inserts_stubs_before_user_after_unmatched_tool_calls() {
        let req = PromptRequest {
            system: "s".into(),
            history: vec![
                LogEvent::User("hi".into()),
                LogEvent::LlmStream(LlmOutput {
                    tool_calls: vec![
                        ToolCall {
                            id: "c1".into(),
                            name: "bash".into(),
                            arguments: "{}".into(),
                        },
                        ToolCall {
                            id: "c2".into(),
                            name: "read".into(),
                            arguments: "{}".into(),
                        },
                    ],
                    ..LlmOutput::default()
                }),
                LogEvent::ToolExecute {
                    id: "c1".into(),
                    name: "bash".into(),
                    arguments: "{}".into(),
                    content: "ok".into(),

                    images: Vec::new(),
                    is_error: false,
                },
                LogEvent::User("follow-up".into()),
            ],
            tools: vec![],
        };
        let msgs = messages(&req, &[], true);
        assert_eq!(msgs[1]["role"], "user");
        assert_eq!(msgs[2]["role"], "assistant");
        assert_eq!(msgs[3]["role"], "tool");
        assert_eq!(msgs[3]["tool_call_id"], "c1");
        assert_eq!(msgs[3]["content"], "ok");
        assert_eq!(msgs[4]["role"], "tool");
        assert_eq!(msgs[4]["tool_call_id"], "c2");
        assert_eq!(msgs[4]["content"], INTERRUPTED_TOOL_RESULT);
        assert_eq!(msgs[5]["role"], "user");
        assert_eq!(msgs[5]["content"], "follow-up");
    }

    #[test]
    fn tool_result_emits_image_part() {
        use std::sync::Arc;
        let png = {
            let mut v = vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
            v.extend_from_slice(&[0, 0, 0, 13]);
            v.extend_from_slice(b"IHDR");
            v.extend_from_slice(&1u32.to_be_bytes());
            v.extend_from_slice(&1u32.to_be_bytes());
            v.extend_from_slice(&[8, 2, 0, 0, 0]);
            v.extend(std::iter::repeat_n(0u8, 40));
            v
        };
        let img = UserImage {
            digest: None,
            mime: "image/png".into(),
            data: Arc::from(png.into_boxed_slice()),
            width: 1,
            height: 1,
        };
        let req = PromptRequest {
            system: "s".into(),
            history: vec![
                LogEvent::User("hi".into()),
                LogEvent::LlmStream(LlmOutput {
                    tool_calls: vec![ToolCall {
                        id: "c1".into(),
                        name: "browser_screenshot".into(),
                        arguments: "{}".into(),
                    }],
                    ..LlmOutput::default()
                }),
                LogEvent::ToolExecute {
                    id: "c1".into(),
                    name: "browser_screenshot".into(),
                    arguments: "{}".into(),
                    content: "saved /tmp/shot.png\nImage content included inline".into(),
                    images: vec![img],
                    is_error: false,
                },
            ],
            tools: vec![],
        };
        let msgs = messages(&req, &[], true);
        let tool = msgs.iter().find(|m| m["role"] == "tool").expect("tool msg");
        assert_eq!(
            tool["content"],
            "saved /tmp/shot.png\nImage content included inline"
        );
        let user_img = msgs
            .iter()
            .find(|m| m["role"] == "user" && m["content"].is_array())
            .expect("adjacent user with image");
        let parts = user_img["content"].as_array().unwrap();
        assert!(parts.iter().any(|p| p["type"] == "image_url"), "{parts:?}");
    }

    #[test]
    fn tool_result_images_degraded_for_non_vision_model() {
        use std::sync::Arc;
        let png = {
            let mut v = vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
            v.extend_from_slice(&[0, 0, 0, 13]);
            v.extend_from_slice(b"IHDR");
            v.extend_from_slice(&1u32.to_be_bytes());
            v.extend_from_slice(&1u32.to_be_bytes());
            v.extend_from_slice(&[8, 2, 0, 0, 0]);
            v.extend(std::iter::repeat_n(0u8, 40));
            v
        };
        let img = UserImage {
            digest: None,
            mime: "image/png".into(),
            data: Arc::from(png.into_boxed_slice()),
            width: 1,
            height: 1,
        };
        let req = PromptRequest {
            system: "s".into(),
            history: vec![
                LogEvent::User("hi".into()),
                LogEvent::LlmStream(LlmOutput {
                    tool_calls: vec![ToolCall {
                        id: "c1".into(),
                        name: "browser_screenshot".into(),
                        arguments: "{}".into(),
                    }],
                    ..LlmOutput::default()
                }),
                LogEvent::ToolExecute {
                    id: "c1".into(),
                    name: "browser_screenshot".into(),
                    arguments: "{}".into(),
                    content: "saved shot\nImage content included inline".into(),
                    images: vec![img],
                    is_error: false,
                },
            ],
            tools: vec![],
        };
        let vision = messages(&req, &[], true);
        assert!(
            vision.iter().any(|m| {
                m["role"] == "user"
                    && m["content"]
                        .as_array()
                        .is_some_and(|parts| parts.iter().any(|p| p["type"] == "image_url"))
            }),
            "vision model should attach image parts: {vision:?}"
        );
        let text_only = messages(&req, &[], false);
        assert!(
            !text_only.iter().any(|m| {
                m["content"]
                    .as_array()
                    .is_some_and(|parts| parts.iter().any(|p| p["type"] == "image_url"))
            }),
            "non-vision model must not attach image parts: {text_only:?}"
        );
        let tool = text_only
            .iter()
            .find(|m| m["role"] == "tool")
            .expect("tool msg");
        // 图没送过去，正文就不能再说「图已内联」：模型会照着编一段它没看见的画面。
        let text = tool["content"].as_str().unwrap();
        assert!(text.starts_with("saved shot"), "{text}");
        assert!(!text.contains("Image content included inline"), "{text}");
        assert!(text.contains("纯文本") && text.contains("看不到"), "{text}");

        // Messages / Responses 两条线同样不能绕过说明。
        let params = WireParams {
            images: false,
            ..WireParams::resolve(None, None, None)
        };
        for (wire, body) in [
            (
                "messages",
                serde_json::to_string(&messages::body("m", &req, &[], &params, false)).unwrap(),
            ),
            (
                "responses",
                serde_json::to_string(&responses::body("m", &req, &[], &params, None)).unwrap(),
            ),
        ] {
            assert!(body.contains("saved shot"), "{wire}：{body}");
            assert!(
                !body.contains("Image content included inline"),
                "{wire}：图没送过去就不能说已内联：{body}"
            );
            assert!(body.contains("纯文本"), "{wire}：{body}");
        }
    }

    /// 纯文本模型（`supports_images = false`）：用户自己发的图也不能上线，正文里
    /// 补一句说明。以前三条 wire 只给工具结果的图把关，用户的图照发——上游不认
    /// 图就直接丢掉，模型只看到「[Image #1] 这个图片呢？」，于是猜。
    #[test]
    fn user_images_are_withheld_from_text_only_models() {
        use std::sync::Arc;
        let img = UserImage {
            digest: None,
            mime: "image/png".into(),
            data: Arc::from(vec![1u8, 2, 3].into_boxed_slice()),
            width: 1,
            height: 1,
        };
        let req = PromptRequest {
            system: "s".into(),
            history: vec![LogEvent::User("[Image #1] 这张图是什么".into())],
            tools: vec![],
        };
        let rows = vec![vec![img]];
        let params = |images: bool| WireParams {
            images,
            ..WireParams::resolve(None, None, None)
        };
        let bodies = |vision: bool| {
            vec![
                (
                    "chat",
                    serde_json::to_string(&messages(&req, &rows, vision)).unwrap(),
                ),
                (
                    "messages",
                    serde_json::to_string(&messages::body(
                        "m",
                        &req,
                        &rows,
                        &params(vision),
                        false,
                    ))
                    .unwrap(),
                ),
                (
                    "responses",
                    serde_json::to_string(&responses::body(
                        "m",
                        &req,
                        &rows,
                        &params(vision),
                        None,
                    ))
                    .unwrap(),
                ),
            ]
        };
        for (wire, body) in bodies(false) {
            assert!(
                !body.contains("AQID"),
                "{wire}：纯文本模型不该收到图片字节：{body}"
            );
            assert!(body.contains("这张图是什么"), "{wire}：正文要留着：{body}");
            assert!(
                body.contains("纯文本"),
                "{wire}：要告诉模型图被拿掉了：{body}"
            );
        }
        for (wire, body) in bodies(true) {
            assert!(
                body.contains("AQID"),
                "{wire}：看得见图的模型照常带图：{body}"
            );
            assert!(!body.contains("纯文本"), "{wire}：{body}");
        }
    }

    fn tiny_png() -> UserImage {
        use std::sync::Arc;
        let mut v = vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
        v.extend_from_slice(&[0, 0, 0, 13]);
        v.extend_from_slice(b"IHDR");
        v.extend_from_slice(&1u32.to_be_bytes());
        v.extend_from_slice(&1u32.to_be_bytes());
        v.extend_from_slice(&[8, 2, 0, 0, 0]);
        v.extend(std::iter::repeat_n(0u8, 40));
        UserImage {
            digest: None,
            mime: "image/png".into(),
            data: Arc::from(v.into_boxed_slice()),
            width: 1,
            height: 1,
        }
    }

    /// Parallel dual tools in one turn; only one carries images.
    /// Must be tool, tool, THEN one user — never tool/user/tool.
    #[test]
    fn parallel_tools_batch_images_after_all_tool_results() {
        let img = tiny_png();
        let req = PromptRequest {
            system: "s".into(),
            history: vec![
                LogEvent::User("hi".into()),
                LogEvent::LlmStream(LlmOutput {
                    tool_calls: vec![
                        ToolCall {
                            id: "c1".into(),
                            name: "bash".into(),
                            arguments: "{}".into(),
                        },
                        ToolCall {
                            id: "c2".into(),
                            name: "browser_screenshot".into(),
                            arguments: "{}".into(),
                        },
                    ],
                    ..LlmOutput::default()
                }),
                LogEvent::ToolExecute {
                    id: "c1".into(),
                    name: "bash".into(),
                    arguments: "{}".into(),
                    content: "ok".into(),
                    images: Vec::new(),
                    is_error: false,
                },
                LogEvent::ToolExecute {
                    id: "c2".into(),
                    name: "browser_screenshot".into(),
                    arguments: "{}".into(),
                    content: "shot\nImage content included inline".into(),
                    images: vec![img],
                    is_error: false,
                },
            ],
            tools: vec![],
        };
        let msgs = messages(&req, &[], true);
        let roles: Vec<&str> = msgs
            .iter()
            .skip(1) // system
            .map(|m| m["role"].as_str().unwrap())
            .collect();
        assert_eq!(
            roles,
            ["user", "assistant", "tool", "tool", "user"],
            "expected tool,tool,user batching; got {roles:?} full={msgs:?}"
        );
        assert_eq!(msgs[3]["tool_call_id"], "c1");
        assert_eq!(msgs[4]["tool_call_id"], "c2");
        let parts = msgs[5]["content"].as_array().expect("batched user parts");
        let n_images = parts.iter().filter(|p| p["type"] == "image_url").count();
        assert_eq!(n_images, 1, "single tool's image only: {parts:?}");
        // No interleaved user between the two tools.
        assert!(
            !(msgs[3]["role"] == "tool" && msgs[4]["role"] == "user" && msgs[5]["role"] == "tool"),
            "must not interleave tool/user/tool"
        );
    }

    #[test]
    fn parallel_tools_both_with_images_batch_into_one_user() {
        let img1 = tiny_png();
        let img2 = tiny_png();
        let req = PromptRequest {
            system: "s".into(),
            history: vec![
                LogEvent::User("hi".into()),
                LogEvent::LlmStream(LlmOutput {
                    tool_calls: vec![
                        ToolCall {
                            id: "c1".into(),
                            name: "browser_screenshot".into(),
                            arguments: "{}".into(),
                        },
                        ToolCall {
                            id: "c2".into(),
                            name: "computer_screenshot".into(),
                            arguments: "{}".into(),
                        },
                    ],
                    ..LlmOutput::default()
                }),
                LogEvent::ToolExecute {
                    id: "c1".into(),
                    name: "browser_screenshot".into(),
                    arguments: "{}".into(),
                    content: "shot1".into(),
                    images: vec![img1],
                    is_error: false,
                },
                LogEvent::ToolExecute {
                    id: "c2".into(),
                    name: "computer_screenshot".into(),
                    arguments: "{}".into(),
                    content: "shot2".into(),
                    images: vec![img2],
                    is_error: false,
                },
            ],
            tools: vec![],
        };
        let msgs = messages(&req, &[], true);
        let roles: Vec<&str> = msgs
            .iter()
            .skip(1)
            .map(|m| m["role"].as_str().unwrap())
            .collect();
        assert_eq!(
            roles,
            ["user", "assistant", "tool", "tool", "user"],
            "expected tool,tool,user; got {roles:?}"
        );
        let parts = msgs[5]["content"].as_array().expect("batched user parts");
        let n_images = parts.iter().filter(|p| p["type"] == "image_url").count();
        assert_eq!(n_images, 2, "both images in one user: {parts:?}");
    }
}
