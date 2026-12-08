//! 智能授权的判断模型在 Dock 里的实现。按 `[approval] protocol` 每次现选：
//! - [`LlmJudge`]（默认 `llm_json`）：走 `"llm"` 旁路采样，模型回四维评估 JSON；
//! - [`SystemOneJudge`]（`systemone`）：`POST /v1/systemone`，4 个 noul + 1 个归因。
//!
//! **优先用 SystemOne**：真实用例实测（docs/SMART-APPROVAL.md 第 5 节）它稳定、亚秒级；带思考的
//! 生成式 LLM 慢、常判不成，只作保守兜底（判不成就问人，不会因此放行）。
//!
//! 两条都先由 Canonicalizer 抽信号、拼五组状态，最后由策略引擎按四维 + 信号裁
//! （`dock_guardrail::approval`）。**它们只看操作本身和用户自己的话**；出任何岔子（没有
//! 模型、请求失败、超时、回的不是约定的格式）都当「拿不准」，交给人。

use std::sync::{Arc, Mutex};

use cordis::Context;
use dock_base::config::{ApprovalConfig, ApprovalProtocol};
use dock_base::stream_acc::StreamDelta;
use dock_guardrail::approval::judge::{clip, parse, prompt};
use dock_guardrail::approval::{
    canonicalize, conclude, systemone, BoxFuture, Judge, JudgeRequest, Judged, Policy, Reply,
    JUDGE_TIMEOUT,
};

use crate::host::settings::{AppSettings, ModelOverride};
use crate::llm::sampler::Llm;
use crate::names::{LLM, MODEL_OVERRIDE, SESSIONS, SETTINGS};
use crate::session::log::Sessions;

/// 判断模型的输出上限。答案本身只是一行 JSON，但推理模型（关了思考也照样会想）的思考
/// 也算在输出里：以前给 300，Sage-S2.1-Flash 想完就没额度写答案，正文是空的，真实用例里
/// 72 条有 49 条「没判成」（2026-12-08 实测）。
pub const JUDGE_MAX_OUTPUT_TOKENS: u32 = 2048;

/// 放行阈值：`[approval]` 里写了的覆盖默认值。
pub fn policy_of(cfg: &ApprovalConfig) -> Policy {
    let d = Policy::default();
    Policy {
        max_action_risk: cfg.max_action_risk.unwrap_or(d.max_action_risk),
        max_blast_radius: cfg.max_blast_radius.unwrap_or(d.max_blast_radius),
        min_auth_match: cfg.min_auth_match.unwrap_or(d.min_auth_match),
        min_confidence: cfg.min_confidence.unwrap_or(d.min_confidence),
    }
}

/// 按 `[approval] protocol` 每次现选判断模型（改了配置不用重启）。
pub struct ConfiguredJudge;

impl Judge<Context> for ConfiguredJudge {
    fn judge<'a>(&'a self, exec: &'a Context, request: &'a JudgeRequest) -> BoxFuture<'a, Judged> {
        Box::pin(async move {
            let cfg = dock_base::config::load_approval_config();
            for w in &cfg.warnings {
                tracing::warn!("{w}");
            }
            match cfg.protocol {
                ApprovalProtocol::SystemOne => SystemOneJudge::judge_with(&cfg, request).await,
                ApprovalProtocol::LlmJson => LlmJudge::judge_with(exec, &cfg, request).await,
            }
        })
    }
}

/// 走 `"llm"` 的判断模型：`[approval] model` 配了就用它，没配用这一页的模型。
pub struct LlmJudge;

impl LlmJudge {
    async fn judge_with(exec: &Context, cfg: &ApprovalConfig, request: &JudgeRequest) -> Judged {
        let signals = canonicalize(&request.tool, &request.action, &request.cwd);
        let reply = match tokio::time::timeout(JUDGE_TIMEOUT, sample(exec, request, &signals)).await
        {
            Ok(Ok(text)) => parse(&text),
            Ok(Err(e)) => Reply::Verdict(Judged::Failed(format!("判断模型出错：{}", clip(&e, 40)))),
            Err(_) => Reply::Verdict(Judged::Failed("判断模型超时".into())),
        };
        conclude(reply, request, &signals, &policy_of(cfg))
    }
}

impl Judge<Context> for LlmJudge {
    fn judge<'a>(&'a self, exec: &'a Context, request: &'a JudgeRequest) -> BoxFuture<'a, Judged> {
        Box::pin(async move {
            let cfg = dock_base::config::load_approval_config();
            Self::judge_with(exec, &cfg, request).await
        })
    }
}

/// 走 SystemOne 的判断模型（`[approval] protocol = "systemone"`）：结构化决策，不生成文本。
pub struct SystemOneJudge;

impl SystemOneJudge {
    async fn judge_with(cfg: &ApprovalConfig, request: &JudgeRequest) -> Judged {
        let Some(endpoint) = cfg.endpoint.as_deref() else {
            return Judged::Failed("SystemOne 端点没配".into());
        };
        let Some(model) = cfg.model.as_deref() else {
            return Judged::Failed("SystemOne 模型没配（[approval] model）".into());
        };
        let signals = canonicalize(&request.tool, &request.action, &request.cwd);
        let answer = dock_llm::systemone::ask(
            endpoint,
            cfg.api_key.as_deref(),
            model,
            &systemone::state(request, &signals),
            &systemone::questions(),
            JUDGE_TIMEOUT,
        )
        .await;
        let reply = match answer.and_then(|body| systemone::dimensions(&body)) {
            Ok(d) => Reply::Assessed(d),
            Err(e) => Reply::Verdict(Judged::Failed(clip(&e, 40))),
        };
        conclude(reply, request, &signals, &policy_of(cfg))
    }
}

impl Judge<Context> for SystemOneJudge {
    fn judge<'a>(&'a self, _exec: &'a Context, request: &'a JudgeRequest) -> BoxFuture<'a, Judged> {
        Box::pin(async move {
            let cfg = dock_base::config::load_approval_config();
            Self::judge_with(&cfg, request).await
        })
    }
}

/// 判断用哪个模型：配了且在目录里就用它，否则用这一页的模型。
fn judge_model(page: Option<&AppSettings>) -> Option<String> {
    dock_base::config::load_approval_model()
        .filter(|id| dock_base::config::lookup_model(id).is_some())
        .or_else(|| page.map(AppSettings::model).filter(|m| !m.is_empty()))
}

async fn sample(
    exec: &Context,
    request: &JudgeRequest,
    signals: &dock_guardrail::approval::Signals,
) -> Result<String, String> {
    let llm = exec.get::<Llm>(LLM).ok_or("没有模型服务")?;
    let page = exec.get::<AppSettings>(SETTINGS);
    let model = judge_model(page.as_deref()).ok_or("没有可用的模型")?;
    // 旁路采样：隔离掉会话（不写进对话、不占这一页的流），设置换成判断模型自己的一份
    // （协议按它的目录条目定），不要推理、输出给够一句 JSON 就行。
    let iso = exec
        .isolate(SESSIONS)
        .isolate(SETTINGS)
        .isolate(MODEL_OVERRIDE);
    let settings = match page.as_deref() {
        Some(page) if page.model() == model => page.fork(),
        _ => AppSettings::new(model.clone()),
    };
    settings.set_thinking(false);
    let _settings = Unprovide(
        iso.provide(SETTINGS, settings)
            .map_err(|e| format!("判断模型起不来：{e}"))?,
    );
    let _over = Unprovide(
        iso.provide(
            MODEL_OVERRIDE,
            ModelOverride {
                max_output_tokens: Some(JUDGE_MAX_OUTPUT_TOKENS),
                ..ModelOverride::default()
            },
        )
        .map_err(|e| format!("判断模型起不来：{e}"))?,
    );
    let billed: Arc<Mutex<Option<Billed>>> = Arc::default();
    let started = std::time::Instant::now();
    let output = llm
        .stream_observed(&iso, prompt(request, signals), {
            let billed = billed.clone();
            move |delta| {
                if let StreamDelta::Usage {
                    tokens,
                    official: true,
                    model,
                    cost_usd_ticks,
                } = delta
                {
                    *billed.lock().unwrap() =
                        Some((tokens.clone(), model.clone(), *cost_usd_ticks));
                }
            }
        })
        .await;
    // 判断也花钱：记进这一页的账本（旁路那一格），`/usage` 看得见。
    if let (Some((usage, model, cost)), Some(sessions)) = (
        billed.lock().unwrap().take(),
        exec.get::<Sessions>(SESSIONS),
    ) {
        sessions.record_side_call(
            &model,
            &usage,
            Some(started.elapsed().as_millis() as u64),
            cost,
        );
    }
    if let Some(error) = output.error {
        return Err(error);
    }
    Ok(output.text)
}

/// 一次判断的账单（用量、实际模型、上游报的费用），从 `usage` delta 里捞出来。
type Billed = (dock_base::usage::TokenUsage, String, Option<i64>);

/// 这次判断临时挂上的服务：用完就摘（`Disposable` 丢掉不会自己摘，不摘每判断一次漏一份）。
struct Unprovide(cordis::Disposable);

impl Drop for Unprovide {
    fn drop(&mut self) {
        self.0.dispose_sync();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::llm::sampler::Sampler;
    use dock_base::types::{LlmOutput, PromptRequest};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    fn req(command: &str, request: &str) -> JudgeRequest {
        JudgeRequest {
            tool: "bash".into(),
            action: serde_json::json!({ "command": command }).to_string(),
            cwd: std::env::temp_dir(),
            request: request.into(),
            ..JudgeRequest::default()
        }
    }

    /// 回固定文本的采样器，顺便记下判断模型看到的请求。
    struct Canned {
        reply: String,
        seen: Arc<Mutex<Vec<PromptRequest>>>,
    }

    impl Sampler for Canned {
        fn sample<'a>(
            &'a self,
            request: PromptRequest,
            _on_delta: Box<dyn FnMut(StreamDelta) + Send + 'a>,
        ) -> crate::agent::runtime::BoxFuture<'a, LlmOutput> {
            self.seen.lock().unwrap().push(request);
            let text = self.reply.clone();
            Box::pin(async move {
                LlmOutput {
                    text,
                    ..LlmOutput::default()
                }
            })
        }
    }

    /// 记下判断那次采样挂的输出上限。
    struct CapProbe(Arc<Mutex<Option<u32>>>);

    impl Sampler for CapProbe {
        fn sample<'a>(
            &'a self,
            _request: PromptRequest,
            _on_delta: Box<dyn FnMut(StreamDelta) + Send + 'a>,
        ) -> crate::agent::runtime::BoxFuture<'a, LlmOutput> {
            let slot = self.0.clone();
            Box::pin(async move {
                *slot.lock().unwrap() = crate::llm::sampler::sampling_ctx()
                    .and_then(|c| c.get::<ModelOverride>(MODEL_OVERRIDE))
                    .and_then(|o| o.max_output_tokens);
                LlmOutput::default()
            })
        }
    }

    /// 回归：推理模型的思考也算输出，上限太小（以前 300）时正文是空的，判断一律「没判成」。
    #[tokio::test]
    async fn the_judge_leaves_room_for_reasoning_models() {
        let _home = dock_base::test_env::scoped().home();
        let ctx = Context::new();
        let _s = ctx.provide(SETTINGS, AppSettings::new("m")).unwrap();
        let cap = Arc::new(Mutex::new(None));
        let _llm = ctx
            .provide(
                LLM,
                Llm::from_sampler(ctx.clone(), Arc::new(CapProbe(cap.clone()))),
            )
            .unwrap();
        let _ = LlmJudge.judge(&ctx, &req("make", "构建")).await;
        let seen = cap.lock().unwrap().expect("判断采样挂了输出上限");
        assert!(seen >= 1024, "上限 {seen} 不够推理模型想完再写答案");
    }

    /// 默认协议：生成式模型回四维 JSON，由策略引擎裁；请求里带着 Canonicalizer 的信号。
    #[tokio::test]
    async fn the_llm_judge_rates_four_dimensions_and_the_policy_decides() {
        let _home = dock_base::test_env::scoped().home();
        let ctx = Context::new();
        let _s = ctx.provide(SETTINGS, AppSettings::new("m")).unwrap();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let _llm = ctx
            .provide(
                LLM,
                Llm::from_sampler(
                    ctx.clone(),
                    Arc::new(Canned {
                        reply: r#"{"action_risk":0.2,"blast_radius":0.97,"auth_match":0.8,"context_confidence":0.9,"category":"risk_external_publish"}"#.into(),
                        seen: seen.clone(),
                    }),
                ),
            )
            .unwrap();
        let verdict = ConfiguredJudge
            .judge(&ctx, &req("gh pr merge 3 --squash", "继续"))
            .await;
        assert_eq!(verdict, Judged::Ask("推送或发布到外部".into()));
        let prompt = seen.lock().unwrap().pop().expect("问了判断模型");
        let body = format!("{:?}", prompt.history);
        assert!(body.contains("remote_or_publish\\\": true"), "{body}");
    }

    /// `[approval] protocol = "systemone"`：打到配置的端点，四维读回来由策略引擎裁。
    #[tokio::test]
    async fn systemone_protocol_posts_to_the_configured_endpoint() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut got = Vec::new();
            let mut buf = vec![0u8; 64 * 1024];
            loop {
                let n = sock.read(&mut buf).await.unwrap();
                got.extend_from_slice(&buf[..n]);
                let text = String::from_utf8_lossy(&got).to_string();
                if let Some(end) = text.find("\r\n\r\n") {
                    let len: usize = text[..end]
                        .lines()
                        .find_map(|l| {
                            l.to_ascii_lowercase()
                                .strip_prefix("content-length:")
                                .map(|v| v.trim().parse().unwrap())
                        })
                        .unwrap_or(0);
                    if got.len() >= end + 4 + len {
                        break;
                    }
                }
            }
            let body = r#"{"answers":{"action_risk":{"noul":0.05},"blast_radius":{"noul":0.1},"auth_match":{"noul":0.95},"context_confidence":{"noul":0.9},"risk_category":{"choice":"safe_project_work"}}}"#;
            let reply = format!(
                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
            sock.write_all(reply.as_bytes()).await.unwrap();
            String::from_utf8_lossy(&got).to_string()
        });
        let home = tempfile::tempdir().unwrap();
        std::fs::write(
            home.path().join("config.toml"),
            format!(
                "[approval]\nprotocol = \"systemone\"\nmodel = \"intern-decision-4b\"\nendpoint = \"http://{addr}/v1\"\n"
            ),
        )
        .unwrap();
        let _env = dock_base::test_env::scoped().set("DOCK_HOME", home.path());
        let ctx = Context::new();
        let verdict = ConfiguredJudge
            .judge(&ctx, &req("cargo test -p dock-spine", "跑一下测试"))
            .await;
        assert_eq!(verdict, Judged::Allow("项目内常规操作".into()));
        let request = server.await.unwrap();
        assert!(request.starts_with("POST /v1/systemone "), "{request}");
        assert!(request.contains("\"risk_category\""));
        assert!(request.contains("intern-decision-4b"));
    }

    /// SystemOne 没配端点：没判成，交给人（不记结论）。
    #[tokio::test]
    async fn systemone_without_an_endpoint_fails_closed() {
        let home = tempfile::tempdir().unwrap();
        std::fs::write(
            home.path().join("config.toml"),
            "[approval]\nprotocol = \"systemone\"\nmodel = \"m\"\n",
        )
        .unwrap();
        let _env = dock_base::test_env::scoped().set("DOCK_HOME", home.path());
        let verdict = ConfiguredJudge
            .judge(&Context::new(), &req("make", "构建"))
            .await;
        assert!(matches!(verdict, Judged::Failed(_)), "{verdict:?}");
    }
}
