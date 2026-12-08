//! 智能授权的判断模型在 Dock 里的实现：走 `"llm"` 旁路采样。请求怎么写、回答怎么读
//! 在 `dock_guardrail::approval::judge`。
//!
//! **它只看操作本身**：哪个工具、什么命令 / 路径、在哪个目录，加上用户最近一条消息。
//! 出任何岔子（没有模型、请求失败、超时、回的不是约定的 JSON）都当「拿不准」，交给人。

use std::sync::{Arc, Mutex};

use cordis::Context;
use dock_base::stream_acc::StreamDelta;
use dock_guardrail::approval::judge::{clip, parse, prompt};
use dock_guardrail::approval::{BoxFuture, Judge, JudgeRequest, Judged, JUDGE_TIMEOUT};

use crate::host::settings::{AppSettings, ModelOverride};
use crate::llm::sampler::Llm;
use crate::names::{LLM, MODEL_OVERRIDE, SESSIONS, SETTINGS};
use crate::session::log::Sessions;

/// 走 `"llm"` 的判断模型：`[approval] model` 配了就用它，没配用这一页的模型。
pub struct LlmJudge;

impl Judge<Context> for LlmJudge {
    fn judge<'a>(&'a self, exec: &'a Context, request: &'a JudgeRequest) -> BoxFuture<'a, Judged> {
        Box::pin(async move {
            match tokio::time::timeout(JUDGE_TIMEOUT, sample(exec, request)).await {
                Ok(Ok(text)) => parse(&text),
                Ok(Err(e)) => Judged::Failed(format!("判断模型出错：{}", clip(&e, 40))),
                Err(_) => Judged::Failed("判断模型超时".into()),
            }
        })
    }
}

/// 判断用哪个模型：配了且在目录里就用它，否则用这一页的模型。
fn judge_model(page: Option<&AppSettings>) -> Option<String> {
    dock_base::config::load_approval_model()
        .filter(|id| dock_base::config::lookup_model(id).is_some())
        .or_else(|| page.map(AppSettings::model).filter(|m| !m.is_empty()))
}

async fn sample(exec: &Context, request: &JudgeRequest) -> Result<String, String> {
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
                max_output_tokens: Some(300),
                ..ModelOverride::default()
            },
        )
        .map_err(|e| format!("判断模型起不来：{e}"))?,
    );
    let billed: Arc<Mutex<Option<Billed>>> = Arc::default();
    let started = std::time::Instant::now();
    let output = llm
        .stream_observed(&iso, prompt(request), {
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
