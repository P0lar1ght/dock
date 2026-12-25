//! `"llm"` 的 HTTP 采样器：协议、订阅通道、流式解析在 `dock-llm`；这里按**这次采样的**
//! ctx 现查模型、运行时开关、鉴权服务，再经 [`CtxHost`] 把会话图片、会话 id、取消信号、
//! 一轮的路由令牌交给它。

#[cfg(test)]
mod wire_test;

use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use cordis::Context;
use dock_base::config;
use dock_base::stream_acc::StreamDelta;
use dock_base::types::{LlmOutput, PromptRequest, UserImage};
use dock_llm::{model_window, Override, Runtime, SampleConfig, SampleHost};
use tokio_util::sync::CancellationToken;

pub use dock_llm::{catalog, probe};

use crate::agent::runtime::BoxFuture;
use crate::agent::turn::TurnControl;
use crate::auth::AuthManager;
use crate::host::settings::{AppSettings, ModelOverride};
use crate::llm::sampler::Sampler;
use crate::names::{AUTH, MODEL_OVERRIDE, REQUEST_ERROR, SESSIONS, SETTINGS, TURN};
use crate::session::log::Sessions;

pub struct HttpSampler {
    pub ctx: Context,
    pub api_key: String,
    pub api_base: String,
    pub fallback_model: String,
}

impl Sampler for HttpSampler {
    fn sample<'a>(
        &'a self,
        request: PromptRequest,
        on_delta: Box<dyn FnMut(StreamDelta) + Send + 'a>,
    ) -> BoxFuture<'a, LlmOutput> {
        Box::pin(async move {
            // 采样的是**谁的**会话：子代理跑在自己的隔离 ctx 上，而 `self.ctx` 是
            // `llm()` 挂载时捕获的根 ctx。拿错的后果不只是日志标签——子代理会带上主会话
            // 的图片（`model_user_images` 按下标取），它自己的 `TurnControl` 也没人听，
            // `interrupt_agent` 打不断正在跑的这个流。`"settings"` 这类没被隔离的服务，
            // 从哪个 ctx 查都解析到同一个对象。
            let exec = crate::llm::sampler::sampling_ctx().unwrap_or_else(|| self.ctx.clone());
            let cfg = self.config(&exec);
            let host = CtxHost(exec);
            // 上一次请求的订阅账号不能留到这一次：这次不走订阅通道时失败处理会冷却错人。
            if let Some(sessions) = host.sessions() {
                sessions.set_sample_account(None);
            }
            dock_llm::sample(&cfg, &host, request, on_delta).await
        })
    }
}

impl HttpSampler {
    /// 这次采样的配置：委派点名的模型优先（见 [`request_model`]），运行时开关取这一页的。
    fn config(&self, exec: &Context) -> SampleConfig {
        let over = exec.get::<ModelOverride>(MODEL_OVERRIDE);
        SampleConfig {
            model: request_model(exec).unwrap_or_else(|| self.fallback_model.clone()),
            runtime: exec.get::<AppSettings>(SETTINGS).map(|s| Runtime {
                thinking: s.thinking(),
                effort: s.effort(),
                backend: s.backend(),
            }),
            over: over.map(|o| Override {
                effort: o.effort.clone(),
                max_output_tokens: o.max_output_tokens,
                strip_images: o.strip_images,
            }),
            fallback_base: self.api_base.clone(),
            fallback_key: self.api_key.clone(),
            auth: exec.get::<AuthManager>(AUTH).map(|m| (*m).clone()),
        }
    }
}

/// 这次采样的 ctx 当宿主：会话服务、`TurnControl` 都现查（子代理查到的是它自己的）。
pub struct CtxHost(pub Context);

impl CtxHost {
    fn sessions(&self) -> Option<Arc<Sessions>> {
        self.0.get::<Sessions>(SESSIONS)
    }

    fn turn(&self) -> Option<Arc<TurnControl>> {
        self.0.get::<TurnControl>(TURN)
    }
}

impl SampleHost for CtxHost {
    fn set_window(&self, window: u64) {
        if let Some(sessions) = self.sessions() {
            sessions.set_window(window);
        }
    }

    fn user_images(&self) -> Vec<Vec<UserImage>> {
        self.sessions()
            .map(|s| s.model_user_images())
            .unwrap_or_default()
    }

    fn upstream_session_id(&self) -> String {
        self.sessions()
            .map(|s| s.upstream_session_id())
            .unwrap_or_default()
    }

    fn identity(&self) -> String {
        self.sessions()
            .map(|s| s.identity().to_string())
            .unwrap_or_else(|| "?".into())
    }

    fn cancel(&self) -> Option<CancellationToken> {
        self.turn().map(|t| t.token())
    }

    fn routing_token(&self, key: &str) -> Option<String> {
        self.turn().and_then(|t| t.routing_token(key))
    }

    fn remember_routing_token(&self, key: &str, value: &str) {
        if let Some(turn) = self.turn() {
            turn.remember_routing_token(key, value);
        }
    }

    fn record_telemetry(&self, telemetry: dock_base::llm_error::SampleTelemetry) {
        if let Some(sessions) = self.sessions() {
            sessions.record_sample_telemetry(telemetry);
        }
    }

    fn on_retry(&self, notice: &dock_base::llm_error::SampleRetryNotice) {
        if let Some(sessions) = self.sessions() {
            sessions.set_retry_status(Some(notice.status_line()));
        }
    }

    fn note_account(&self, provider: &str, account_id: &str) {
        if let Some(sessions) = self.sessions() {
            sessions.set_sample_account(Some((provider.to_string(), account_id.to_string())));
        }
    }
}

fn is_loopback_url(base_url: &str) -> bool {
    let Ok(url) = reqwest::Url::parse(base_url) else {
        return true;
    };
    let Some(host) = url.host_str() else {
        return true;
    };
    let bare = host.trim_start_matches('[').trim_end_matches(']');
    bare.eq_ignore_ascii_case("localhost")
        || bare
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback())
}

/// 用户在 `exec` 那一页开始打字了：把下一次请求要用的连接先建好，按发送时不用再等握手。
/// 不阻塞，打字每一下都可以调。
pub fn prewarm_page(exec: &Context) {
    /// 查模型目录要读配置文件，打字时隔这么久才查一次。
    const TYPING_GAP: Duration = Duration::from_secs(5);
    static LAST: Mutex<Option<(String, Instant)>> = Mutex::new(None);
    let Some(model) = request_model(exec) else {
        return;
    };
    {
        let mut last = LAST.lock().unwrap_or_else(PoisonError::into_inner);
        if last
            .as_ref()
            .is_some_and(|(m, at)| *m == model && at.elapsed() < TYPING_GAP)
        {
            return;
        }
        *last = Some((model.clone(), Instant::now()));
    }
    if let Some(base) = page_base(exec, &model) {
        spawn_prewarm(base);
    }
}

/// `exec` 那一页用 `model` 时真正要连的地址，和采样时同一个取法：订阅通道的地址在
/// provider 手里，不在模型条目上。
fn page_base(exec: &Context, model: &str) -> Option<String> {
    let choice = config::lookup_model(model)?;
    if let Some(provider) = choice
        .auth_provider()
        .and_then(|id| exec.get::<AuthManager>(AUTH)?.provider(id))
    {
        if let Some(base) = provider.api_base() {
            return Some(base.to_string());
        }
    }
    let backend = exec
        .get::<AppSettings>(SETTINGS)
        .map(|s| s.backend())
        .unwrap_or_else(|| choice.default_backend());
    choice.base_url_for(backend).map(str::to_string)
}

/// 在后台异步预热指定模型所对应上游 origin 的传输连接（不阻塞调用方，受节流保护）。
pub fn prewarm_model_bg(model: &str) {
    let Some(choice) = config::lookup_model(model) else {
        return;
    };
    let backend = choice.default_backend();
    let Some(base) = choice.base_url_for(backend).map(str::to_string) else {
        return;
    };
    spawn_prewarm(base);
}

/// 跳过回环地址，避免无谓探测本地服务或干扰按序应答的 mock 上游。
fn spawn_prewarm(base: String) {
    if is_loopback_url(&base) {
        return;
    }
    if let Ok(handle) = tokio::runtime::Handle::try_current() {
        handle.spawn(async move {
            let _ = dock_llm::prewarm::prewarm_transport(&base).await;
        });
    }
}

/// 在 `exec` 上发下一次请求会用哪个模型：委派点名的优先（只有受限子会话挂得上
/// `"model-override"`，主会话没有这一项），其次这一页的设置。都没有为 `None`——那时
/// sampler 用它自己的兜底模型。
pub(crate) fn request_model(exec: &Context) -> Option<String> {
    exec.get::<ModelOverride>(MODEL_OVERRIDE)
        .and_then(|o| o.model.clone())
        .or_else(|| {
            exec.get::<AppSettings>(SETTINGS)
                .map(|s| s.model())
                .filter(|m| !m.is_empty())
        })
}

/// 下一次请求的上下文窗口：看下一次**真会用**的模型（[`request_model`]）。
///
/// 会话里记着的窗口（`Sessions::usage().window`）是上一次请求那个模型的，只在发请求
/// 前写；切了模型（`/model`、`thread/model/set`）到下一次请求之间两者不一样，而自动
/// 压缩判定正好落在这个空当里。认不出模型（只剩 sampler 兜底）、或配的窗口是 0
/// （[`Sessions::set_window`] 也不收 0）时为 `None`，调用方退回会话里记着的那个。
pub(crate) fn request_window(exec: &Context) -> Option<u64> {
    request_model(exec)
        .map(|model| model_window(config::lookup_model(&model).as_ref()))
        .filter(|window| *window > 0)
}

/// 下一个备用模型：按这一页**本来的**模型的 `fallback_models` 依次往下走（切到备用之后
/// 再失败，接着试名单里的下一个，而不是去查备用模型自己的名单——那多半是空的）；
/// 名单走完了再看当前模型自己配的。试过的、正在用的都跳过。
fn select_fallback_model(req: &dock_base::types::RequestError) -> Option<String> {
    let primary = if req.primary_model.is_empty() {
        req.model.as_str()
    } else {
        req.primary_model.as_str()
    };
    let mut chain = config::lookup_resilience(primary).fallback_models;
    if primary != req.model {
        chain.extend(config::lookup_resilience(&req.model).fallback_models);
    }
    chain
        .into_iter()
        .find(|m| m != &req.model && m != primary && !req.tried_models.contains(m))
}

/// 在 `"llm"` 插件上挂默认请求错误恢复策略：
/// - `413 PayloadTooLarge` 且请求含图 -> 剥离图片后重试一次；
/// - `QuotaExceeded` / `RateLimit` -> 若走订阅池且同 provider 还有未冷却备用账号，先冷却当前
///   账号并轮换重试；无备用账号且为 `QuotaExceeded` 时降级 `fallback_models`；
/// - `CircuitOpen` / 重试耗尽的 `ServerOverloaded` -> 若配了 `fallback_models`，按顺序切换到
///   首个尚未试过的备用模型重试。
pub(crate) fn install_recovery_handlers(ctx: &Context) {
    let hub = ctx.clone();
    let _ = ctx.on_waterfall(
        REQUEST_ERROR,
        move |req: dock_base::types::RequestError, args| {
            let mut next = args.next::<dock_base::types::RequestError>().unwrap_or(req);
            if next.is_handled() {
                return next;
            }
            use dock_base::llm_error::LlmFailureKind;
            match next.kind {
                LlmFailureKind::PayloadTooLarge if next.has_images && next.recovery_attempt < 1 => {
                    next.strip_images_and_retry();
                }
                LlmFailureKind::QuotaExceeded | LlmFailureKind::RateLimit { .. } => {
                    let rotated = config::lookup_model(&next.model)
                        .and_then(|c| c.auth_provider().map(str::to_string))
                        .and_then(|provider| {
                            let auth = hub.get::<AuthManager>(AUTH)?;
                            let cooldown = next
                                .kind
                                .retry_after()
                                .unwrap_or_else(|| std::time::Duration::from_secs(60));
                            // 冷却失败的那次请求用的账号；不知道（不走订阅通道的旧记录）才退回活动账号。
                            let failed = next
                                .account
                                .as_ref()
                                .filter(|(p, _)| *p == provider)
                                .map(|(_, id)| id.as_str());
                            auth.rotate_account(&provider, failed, cooldown, &next.error)
                        });
                    if rotated.is_some() {
                        next.retry();
                    } else if matches!(next.kind, LlmFailureKind::QuotaExceeded) {
                        if let Some(candidate) = select_fallback_model(&next) {
                            next.switch_model(candidate);
                        }
                    }
                }
                LlmFailureKind::CircuitOpen | LlmFailureKind::ServerOverloaded => {
                    if let Some(candidate) = select_fallback_model(&next) {
                        next.switch_model(candidate);
                    }
                }
                _ => {}
            }
            next
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::turn::TurnControl;
    use dock_base::types::LogEvent;

    fn empty_request() -> PromptRequest {
        PromptRequest {
            system: "s".into(),
            history: vec![LogEvent::User("hi".into())],
            tools: vec![],
        }
    }

    /// 备用名单按这一页本来的模型往下走：切到第一个备用后它也失败了，接着试第二个，
    /// 而不是去查第一个备用自己的名单（空的）就停下。
    #[test]
    fn the_fallback_chain_follows_the_primary_models_list() {
        let _env = dock_base::test_env::scoped().home();
        let home = dock_base::config::dock_home();
        std::fs::write(
            home.join("config.toml"),
            "[model.\"main-m\"]\napi_key = \"k\"\nfallback_models = [\"backup-a\", \"backup-b\"]\n\n[model.\"backup-a\"]\napi_key = \"k\"\n\n[model.\"backup-b\"]\napi_key = \"k\"\n",
        )
        .unwrap();
        let first = dock_base::types::RequestError::new(
            "main",
            dock_base::llm_error::LlmFailureKind::ServerOverloaded,
            "529",
            "main-m",
            false,
            0,
            Vec::new(),
        )
        .with_primary_model("main-m");
        assert_eq!(select_fallback_model(&first).as_deref(), Some("backup-a"));

        let second = dock_base::types::RequestError::new(
            "main",
            dock_base::llm_error::LlmFailureKind::ServerOverloaded,
            "529",
            "backup-a",
            false,
            1,
            vec!["main-m".into()],
        )
        .with_primary_model("main-m");
        assert_eq!(select_fallback_model(&second).as_deref(), Some("backup-b"));

        let done = dock_base::types::RequestError::new(
            "main",
            dock_base::llm_error::LlmFailureKind::ServerOverloaded,
            "529",
            "backup-b",
            false,
            2,
            vec!["main-m".into(), "backup-a".into()],
        )
        .with_primary_model("main-m");
        assert_eq!(select_fallback_model(&done), None);
    }

    /// Stop 落在「请求已发出、响应头还没回」这个窗口时（插队发送也走这条：
    /// `send_now` 先 `request_cancel` 再跑新一轮），采样器不能伪造文本。
    ///
    /// 非空文本会被 `finish_llm` 填进本轮那条助手记录：历史里从此留着一句模型
    /// 没说过的话，`seal_incomplete_tool_calls` 也不再把空槽位弹掉，于是
    /// cancel-rewind 失效——提示词回不到输入框，用户那条消息和这句假话一起留在
    /// 上下文里。
    #[tokio::test]
    async fn cancelling_before_the_response_leaves_nothing_in_the_log() {
        let ctx = Context::new();
        crate::install_without_llm(&ctx).await.unwrap();
        ctx.plugin(crate::agent::turn::turn(), ())
            .unwrap()
            .wait()
            .await
            .unwrap();
        let sessions = ctx.require::<Sessions>(SESSIONS).unwrap();
        sessions.append(LogEvent::User("hi".into()));
        ctx.require::<TurnControl>(TURN).unwrap().cancel();

        let llm = crate::llm::sampler::Llm::from_sampler(
            ctx.clone(),
            std::sync::Arc::new(HttpSampler {
                ctx: ctx.clone(),
                api_key: "test-key".into(),
                // 不会真连出去：取消分支是 `biased` 的第一臂，先于 send 命中。
                api_base: "http://127.0.0.1:9/v1".into(),
                fallback_model: "test-model".into(),
            }),
        );
        let out = llm.stream_on(&ctx, empty_request()).await;

        assert!(out.text.is_empty(), "取消不该伪造文本：{out:?}");
        sessions.seal_incomplete_tool_calls();
        assert_eq!(
            sessions.kinds(),
            vec!["user"],
            "取消后只该剩用户那条：{:?}",
            sessions.events()
        );
        assert!(!sessions.last_turn_has_output());
        assert_eq!(
            sessions
                .rewind_inflight_user()
                .map(|(text, _)| text)
                .as_deref(),
            Some("hi"),
            "提示词该能还回输入框"
        );
    }

    /// Stop 落在流的中途：已经流出来的正文留下，参数截在半截的工具调用不能进
    /// 历史。旧实现把 `acc.finish()` 原样交出去，这条调用（`{"command":"rm -`）
    /// 落进日志，随后被补上「已中断」，模型以为自己执行过它。
    #[tokio::test]
    async fn a_stream_cut_by_stop_keeps_the_text_and_drops_the_tool_calls() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut buf = vec![0u8; 64 * 1024];
            let _ = sock.read(&mut buf).await;
            // Responses 线路（默认）：一段正文 + 一个参数截在半截的工具调用。
            let events = [
                r#"{"type":"response.output_text.delta","delta":"我先清理一下"}"#,
                r#"{"type":"response.output_item.added","output_index":1,"item":{"type":"function_call","call_id":"c1","name":"bash"}}"#,
                r#"{"type":"response.function_call_arguments.delta","output_index":1,"delta":"{\"command\":\"rm -"}"#,
            ];
            let head = "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\n\r\n";
            sock.write_all(head.as_bytes()).await.unwrap();
            for event in events {
                sock.write_all(format!("data: {event}\n\n").as_bytes())
                    .await
                    .unwrap();
            }
            sock.flush().await.unwrap();
            // 流不结束：只能被 Stop 切断。
            tokio::time::sleep(std::time::Duration::from_secs(30)).await;
        });

        let ctx = Context::new();
        crate::install_without_llm(&ctx).await.unwrap();
        ctx.plugin(crate::agent::turn::turn(), ())
            .unwrap()
            .wait()
            .await
            .unwrap();
        let sessions = ctx.require::<Sessions>(SESSIONS).unwrap();
        sessions.append(LogEvent::User("清理一下".into()));
        let llm = crate::llm::sampler::Llm::from_sampler(
            ctx.clone(),
            std::sync::Arc::new(HttpSampler {
                ctx: ctx.clone(),
                api_key: "test-key".into(),
                api_base: format!("http://{addr}/v1"),
                fallback_model: "test-model".into(),
            }),
        );
        let turn = ctx.require::<TurnControl>(TURN).unwrap();
        let watcher = sessions.clone();
        tokio::spawn(async move {
            for _ in 0..500 {
                let streamed = watcher
                    .events()
                    .iter()
                    .any(|e| matches!(e, LogEvent::LlmStream(o) if o.text.contains("清理")));
                if streamed {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
            // 同一块里跟着的工具调用增量也收进去了，再按 Stop。
            tokio::time::sleep(std::time::Duration::from_millis(200)).await;
            turn.cancel();
        });
        let out = tokio::time::timeout(
            std::time::Duration::from_secs(10),
            llm.stream_on(&ctx, empty_request()),
        )
        .await
        .expect("Stop 之后要立刻交回控制权");
        server.abort();

        assert!(out.tool_calls.is_empty(), "{out:?}");
        let last = sessions
            .events()
            .into_iter()
            .rev()
            .find_map(|e| match e {
                LogEvent::LlmStream(o) => Some(o),
                _ => None,
            })
            .expect("半截正文要留下");
        assert_eq!(last.text, "我先清理一下", "{last:?} / {out:?}");
        assert!(
            last.tool_calls.is_empty(),
            "截断的工具调用不该进历史：{last:?}"
        );
    }

    /// 子代理的请求必须跑在**它自己**的 ctx 上。
    ///
    /// 采样器以前一律从 `sampler.ctx`（`llm()` 挂载时的根 ctx）找 `"sessions"` /
    /// `"turn"`，于是：`interrupt_agent` 取消的是子代理那把 `TurnControl`，可正在
    /// 跑的 HTTP 流听的是主会话那把，打不断；`model_user_images` 也会把主会话粘的
    /// 图按下标贴到子代理自己的消息上。
    ///
    /// 这里让子代理那把取消、主会话那把不取消：修好之前采样器会真的去连端点。
    #[tokio::test]
    async fn a_child_isolate_samples_with_its_own_turn() {
        let ctx = Context::new();
        crate::install_without_llm(&ctx).await.unwrap();
        ctx.plugin(crate::agent::turn::turn(), ())
            .unwrap()
            .wait()
            .await
            .unwrap();

        let child = ctx.isolate("sessions").isolate("turn");
        let _s = child
            .provide(SESSIONS, Sessions::isolated_as(child.clone(), "child-1"))
            .unwrap();
        let child_turn = TurnControl::new();
        child_turn.cancel();
        let _t = child.provide(TURN, child_turn).unwrap();
        assert!(
            !ctx.require::<TurnControl>(TURN).unwrap().is_cancelled(),
            "主会话这把不能是取消的，否则测不出听的是哪一把"
        );

        let llm = crate::llm::sampler::Llm::from_sampler(
            ctx.clone(),
            std::sync::Arc::new(HttpSampler {
                ctx: ctx.clone(),
                api_key: "test-key".into(),
                // 听对了就根本不会连出去。
                api_base: "http://127.0.0.1:9/v1".into(),
                fallback_model: "test-model".into(),
            }),
        );
        let out = llm.stream_on(&child, empty_request()).await;

        assert!(out.text.is_empty(), "采样器听的还是主会话那把取消：{out:?}");
    }

    /// 回归：模型名不在目录里、又没有全局 `api_base` 时，请求地址拼成了相对路径，
    /// 用户只看到 reqwest 的「relative URL without a base」，看不出是模型名写错了。
    #[tokio::test]
    async fn an_unknown_model_without_an_endpoint_says_so() {
        let _home = dock_base::test_env::scoped().home();
        let ctx = Context::new();
        crate::install_without_llm(&ctx).await.unwrap();
        let llm = crate::llm::sampler::Llm::from_sampler(
            ctx.clone(),
            std::sync::Arc::new(HttpSampler {
                ctx: ctx.clone(),
                api_key: String::new(),
                api_base: String::new(),
                fallback_model: "no-such-model".into(),
            }),
        );
        let out = llm.stream_on(&ctx, empty_request()).await;

        let error = out.error.unwrap_or_default();
        assert!(
            error.contains("no-such-model") && error.contains("不在模型目录里"),
            "{error}"
        );
    }
}
