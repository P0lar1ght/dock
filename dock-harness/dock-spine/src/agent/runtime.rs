use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;

use cordis::Context;

use crate::agent::agents::Agents;
use crate::agent::capability::parallel_safe;
use crate::agent::presets::AgentPresets;
use crate::agent::turn::TurnControl;
use crate::error::{Error, Result};
use crate::host::settings::ModelOverride;
use crate::llm::compact::Compact;
use crate::llm::sampler::Llm;
use crate::names::{
    AGENTS, AGENT_PRESETS, COMPACT, LLM, MODEL_OVERRIDE, PRE_STEP, REQUEST_ERROR, SESSIONS,
    STEP_END, SUBAGENTS, SYSTEM_PROMPT, TOOLS, TURN, TURN_END,
};
use crate::prompt::assemble::SystemPrompt;
use crate::session::log::{Sessions, TurnEndStatus};
use crate::tools::goal::continuation_reminder as goal_continuation_reminder;
use crate::tools::registry::{with_exec_ctx_async, Tools};
use crate::tools::task::Subagents;
use dock_base::llm_error::LlmFailureKind;
use dock_base::types::{
    LogEvent, PreStep, PromptRequest, RecoveryAction, RepeatClass, RequestError, StepEnd, StepKind,
    TurnEnd, TurnEndRound, TurnOutcome,
};

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// 连着几次 [`Sampled::Empty`] 就无论如何停下——`agent/step-end` 上的策略（内置
/// `loop.empty` 第 3 次就停）全被插件压掉时的兜底，插件压不掉。
///
/// 只回了推理的一步什么都没交出来；重采是一次新的请求，算一步。空采样之后重采前
/// 要落一条提醒（策略给的）：不能原样重采——chat wire 在推理或 `thinking_blocks`
/// 非空时、messages wire 在 `thinking_blocks` 非空时，会把这一步回放成一条空正文的
/// assistant 消息，请求就以它结尾。策略要是连提醒也压掉，这里照样会在上限停下。
const HARD_EMPTY_SAMPLES: u32 = 10;
/// 空采样之后策略一条提醒都没落时，循环自己补的那条（见空采样分支）。只说事实，
/// 怎么提醒、到几次停下仍是策略（`loop-guard`）。
const EMPTY_SAMPLE_FALLBACK: &str =
    "<system-reminder>\n上一步没有交出正文或工具调用。\n</system-reminder>";
/// 连着几步一模一样就无论如何停下：同上，`loop.stationary`（最晚第 12 步停）全被压掉
/// 时的兜底。
const HARD_REPEAT_RUN: u32 = 32;
/// 原地打转那张停下票的 id（自带插件 `loop-guard` 投的）：赢了报 [`Error::Stationary`]，
/// 别的停下票报 [`Error::Stopped`]。
const STATIONARY_VOTE: &str = "loop.stationary";

/// 空采样兜底停下时给用户看的说明（和 `loop-guard` 第 3 次停下的说法一样）。
fn empty_stop_reason(streak: u32) -> String {
    format!("模型连续 {streak} 次只给了推理，没有正文也没有工具调用，已停下。发一条新消息可继续。")
}
/// 同一轮里 `agent/request-error` 自动恢复（压缩重发 / 剥图 / 备用模型切换）的上限。
const MAX_RECOVERY_ATTEMPTS: u32 = 4;

/// Hard stop on `agent/turn-end` continuations. Handlers self-limit, but
/// continuation is plugin-territory now (a dynamic Cordis plugin on disk can
/// register one), so the loop keeps its own backstop. Esc — the per-step
/// `abort_if_cancelled` — is the second line, not the only one.
const MAX_TURN_END_ROUNDS: usize = 64;

/// One Grok-shaped turn: pre-step once, then sample → tools → sample until text.
///
/// The driver is the only thing the loop plugin owns. Services are live-looked
/// up from `ctx` at the call site.
pub trait Driver: Send + Sync {
    fn handle_prompt<'a>(
        &'a self,
        ctx: &'a Context,
        prompt: String,
    ) -> BoxFuture<'a, Result<TurnOutcome>>;
}

/// Default driver: Grok `SessionActor` inner loop, one user prompt.
pub struct GrokStep;

impl Driver for GrokStep {
    fn handle_prompt<'a>(
        &'a self,
        ctx: &'a Context,
        prompt: String,
    ) -> BoxFuture<'a, Result<TurnOutcome>> {
        Box::pin(async move { grok_turn(ctx, prompt).await })
    }
}

async fn grok_turn(ctx: &Context, prompt: String) -> Result<TurnOutcome> {
    let sessions = ctx.require::<Sessions>(SESSIONS)?;
    let llm = ctx.require::<Llm>(LLM)?;
    let tools = ctx.require::<Tools>(TOOLS)?;
    let system_prompt = ctx.require::<SystemPrompt>(SYSTEM_PROMPT)?;
    let agents = ctx.require::<Agents>(AGENTS)?;

    agents.ensure("main");
    sessions.seal_incomplete_tool_calls();
    sessions.set_auto_compact_suppressed(false);
    sessions.append(LogEvent::User(prompt.clone().into()));

    let decision = {
        let step = PreStep::new(prompt.clone(), true, sessions.identity());
        let seed = step.clone();
        ctx.waterfall(PRE_STEP, step, move || seed)
    };
    if !decision.enter {
        if let Some(reason) = decision.denial() {
            sessions.append(LogEvent::SystemReminder(format!(
                "这一轮没有开始：{reason}"
            )));
        }
        return Err(Error::PreStepRejected);
    }
    sessions.append(LogEvent::PreStep);
    if let Some(call) = decision.command {
        return run_command(ctx, &sessions, &tools, call).await;
    }

    let system = system_prompt.assemble_on(ctx);
    sessions.append(LogEvent::Prompt(system.clone()));
    grok_sample_loop(ctx, &sessions, &llm, &tools, system).await
}

/// 用户敲的是一条直接跑工具的命令（[`PreStep::command`]）：这一轮只跑这一次，不问模型。
/// 走的是同一套工具执行（权限门、钩子、停止），结果照样落进会话。
async fn run_command(
    ctx: &Context,
    sessions: &Sessions,
    tools: &Tools,
    call: dock_base::types::ToolCall,
) -> Result<TurnOutcome> {
    abort_if_cancelled(ctx, sessions)?;
    let arguments = call.arguments.clone();
    let (result, stopped) = match execute_cancellable(ctx, tools, call).await {
        Executed::Done(result) => (result, false),
        Executed::Stopped(result) => (result, true),
    };
    append_tool_result(sessions, arguments, result);
    if stopped {
        return Err(Error::Cancelled);
    }
    Ok(TurnOutcome::Text(String::new()))
}

/// Parent mailbox: sample without a new user bubble so a child's message reaches the model.
async fn grok_continue_mailbox(ctx: &Context) -> Result<TurnOutcome> {
    let sessions = ctx.require::<Sessions>(SESSIONS)?;
    // 用户面的会话（第 1 页或分页）各取各的信箱；子代理的父级消息走 `drain_child_inbox`。
    if !sessions.is_main() {
        return Ok(TurnOutcome::Text(String::new()));
    }
    let Some(sub) = ctx.get::<Subagents>(SUBAGENTS) else {
        return Ok(TurnOutcome::Text(String::new()));
    };
    if !sub.has_parent_notices(sessions.identity()) {
        return Ok(TurnOutcome::Text(String::new()));
    }
    sessions.seal_incomplete_tool_calls();
    let llm = ctx.require::<Llm>(LLM)?;
    let tools = ctx.require::<Tools>(TOOLS)?;
    let system_prompt = ctx.require::<SystemPrompt>(SYSTEM_PROMPT)?;
    let system = system_prompt.assemble_on(ctx);
    grok_sample_loop(ctx, &sessions, &llm, &tools, system).await
}

/// Grok `PromptOrigin::GoalSummary`: continue an active goal without a user
/// bubble. Not a turn *end*, so it injects the same reminder directly instead
/// of running the `agent/turn-end` chain.
async fn grok_continue_goal(ctx: &Context) -> Result<TurnOutcome> {
    let Some(reminder) = goal_continuation_reminder(ctx) else {
        return Ok(TurnOutcome::Text(String::new()));
    };
    let sessions = ctx.require::<Sessions>(SESSIONS)?;
    sessions.seal_incomplete_tool_calls();
    sessions.append(LogEvent::SystemReminder(reminder));
    let llm = ctx.require::<Llm>(LLM)?;
    let tools = ctx.require::<Tools>(TOOLS)?;
    let system_prompt = ctx.require::<SystemPrompt>(SYSTEM_PROMPT)?;
    let system = system_prompt.assemble_on(ctx);
    grok_sample_loop(ctx, &sessions, &llm, &tools, system).await
}

async fn grok_sample_loop(
    ctx: &Context,
    sessions: &Sessions,
    llm: &Llm,
    tools: &Tools,
    mut system: String,
) -> Result<TurnOutcome> {
    let system_prompt = ctx.require::<SystemPrompt>(SYSTEM_PROMPT)?;
    let mut cache_key = system_cache_key(ctx);
    let mut rounds = 0usize;
    let mut steps = 0usize;
    // 连着几次 [`Sampled::Empty`]。交出东西的一步（工具调用或正文）清零；跨
    // turn-end 续跑不清零，要清也得先有一步正文。
    let mut empty_streak = 0u32;
    // 没有步数上限（grok-build 的 `max_turns` 默认不限，Codex 也不设）。兜底是连续
    // 相同步检测：这里只数，提醒 / 停下是 `agent/step-end` 上的策略（内置
    // 插件 `loop-guard`），见 `agent::stationarity`。
    let mut identical = super::stationarity::IdenticalSteps::default();
    let mut recovery_attempt = 0u32;
    let mut strip_images = false;
    let mut fallback_model: Option<String> = None;
    let mut tried_models: Vec<String> = Vec::new();
    let mut skip_step_hooks = false;
    loop {
        tokio::task::yield_now().await;
        // 内层一步一步采样，只在模型回了正文（[`Sampled::Reply`]）时带着它出来。
        let last_text = loop {
            abort_if_cancelled(ctx, sessions)?;
            drain_parent_mailbox(ctx, sessions);
            drain_steers(ctx, sessions);
            if !std::mem::take(&mut skip_step_hooks) {
                // 自动压缩先做：它会重写历史，而提醒（规约、记忆、目录、名册）要按
                // **压缩后**的历史判断该不该重注。反过来的话，刚注入的背景可能被这次
                // 压缩吃掉，这一步的采样就少一份目录 / 规约。
                if let Some(compact) = ctx.get::<Compact>(COMPACT) {
                    match compact.maybe_auto(ctx).await {
                        Ok(_) => {}
                        Err(Error::Cancelled) => {
                            sessions.seal_incomplete_tool_calls();
                            return Err(Error::Cancelled);
                        }
                        Err(err) => {
                            sessions.append(LogEvent::LlmStream(dock_base::types::LlmOutput {
                                text: format!(
                                    "{}{err}",
                                    dock_base::types::AUTO_COMPACT_FAILED_PREFIX
                                ),
                                ..dock_base::types::LlmOutput::default()
                            }));
                        }
                    }
                }
                // `agent/step-start`: whoever wants to watch the turn as it runs
                // (todo staleness today) gets a look before each sample. The loop
                // counts steps and appends — the policy lives in the handlers.
                // handler 要能看见**当前这个** agent 的会话（子代理是它自己的隔离
                // ctx），而 waterfall 不传 ctx —— 挂成 task-local。
                // 前导那一份（规约、记忆、目录、名册）在还没发过请求时排到首条用户
                // 消息之前，见 `Sessions::insert_preamble`；其余一律追加在尾部。
                let (preamble, tail) = crate::tools::registry::with_exec_ctx(ctx, || {
                    crate::prompt::items::step_start(ctx, sessions, steps)
                });
                for reminder in preamble {
                    sessions.insert_preamble(LogEvent::SystemReminder(reminder));
                }
                for reminder in tail {
                    sessions.append(LogEvent::SystemReminder(reminder));
                }
                steps += 1;
            }
            let key = system_cache_key(ctx);
            if key != cache_key {
                cache_key = key;
                system = system_prompt.assemble_on(ctx);
            }
            overlay_preset_switch(ctx, sessions);
            // fork 出来的子代理、中途换过预设的会话用冻结的请求头（前缀不动）；别的照常拼。
            let (sys, specs) = match sessions.fixed_head() {
                Some(head) => head,
                None => (system.clone(), tools.specs_for_model_on(ctx)),
            };
            let mut history = sessions.model_history();
            let has_images = !sessions.model_user_images().iter().all(Vec::is_empty)
                || history.iter().any(
                    |e| matches!(e, LogEvent::ToolExecute { images, .. } if !images.is_empty()),
                );
            if strip_images {
                for event in &mut history {
                    if let LogEvent::ToolExecute { images, .. } = event {
                        images.clear();
                    }
                }
            }
            sessions.remember_head(&sys, &specs, history.len());
            let (sample_ctx, _override_hold) =
                sample_exec_ctx(ctx, fallback_model.as_deref(), strip_images);
            let active_model = crate::llm::http::request_model(&sample_ctx).unwrap_or_default();
            let output = llm
                .stream_on(
                    &sample_ctx,
                    PromptRequest {
                        system: sys,
                        history,
                        tools: specs,
                    },
                )
                .await;
            drop(_override_hold);
            abort_if_cancelled(ctx, sessions)?;
            // 只有 `Reply` 是模型要把控制权交回去，`agent/turn-end` 只在它上面
            // 投票。另外两种不交出东西的结局直接收尾：在它们上面跑 turn-end 的话，
            // todo 记账会把「什么都没说」当成「答完了」，记完账这一轮就结束。
            let calls = match Sampled::of(output) {
                Sampled::Tools(calls) => calls,
                Sampled::Reply(text) => {
                    empty_streak = 0;
                    identical.reset();
                    break text;
                }
                Sampled::Empty => {
                    empty_streak += 1;
                    let end = step_end(
                        ctx,
                        StepEnd::new(
                            steps - 1,
                            sessions.identity(),
                            StepKind::Empty,
                            Vec::new(),
                            empty_streak,
                            0,
                            "",
                            RepeatClass::Normal,
                        ),
                    );
                    let stop = end
                        .decision()
                        .map(|(_, reason)| reason.to_string())
                        .or_else(|| {
                            (empty_streak >= HARD_EMPTY_SAMPLES)
                                .then(|| empty_stop_reason(empty_streak))
                        });
                    if let Some(reason) = stop {
                        // 原因放 `error`：三条 wire 都不回放它，`end_turn` 和子代理
                        // 照「本轮最后一次采样出错」记成失败。
                        sessions.append(LogEvent::LlmStream(dock_base::types::LlmOutput {
                            error: Some(reason),
                            stopped_by_loop: true,
                            ..dock_base::types::LlmOutput::default()
                        }));
                        return Ok(TurnOutcome::Text(String::new()));
                    }
                    // 协议层的硬要求，不是策略：chat / messages wire 会把只有推理的这一步回放成
                    // 一条空正文的 assistant 消息，原样重采请求就以它结尾（可能直接 400）。策略
                    // （`loop-guard`）被停用、被压掉、或者抛错时，循环自己补一条最简的提醒。
                    if append_step_end_items(sessions, &end) == 0 {
                        sessions.append(LogEvent::SystemReminder(EMPTY_SAMPLE_FALLBACK.into()));
                    }
                    continue;
                }
                // 采样失败且尚未输出任何正文、推理或工具调用：走 `agent/request-error` 瀑布流尝试自愈
                // （轮换账号 / 压缩上下文 / 剥离图片 / 切备用模型），恢复不了再保留报错收尾。
                Sampled::Failed {
                    text,
                    has_partial_output,
                    error,
                    failure_kind,
                } => {
                    if !has_partial_output
                        && !sessions.trailing_llm_has_output()
                        && recovery_attempt < MAX_RECOVERY_ATTEMPTS
                    {
                        if let Some(kind) = failure_kind {
                            let decision = request_error_decision(
                                ctx,
                                sessions,
                                kind,
                                &error,
                                &active_model,
                                has_images,
                                recovery_attempt,
                                &tried_models,
                            );
                            match decision {
                                RecoveryAction::Unhandled => {}
                                RecoveryAction::Retry => {
                                    recovery_attempt += 1;
                                    skip_step_hooks = true;
                                    sessions.discard_trailing_failed_llm();
                                    sessions.set_retry_status(Some(
                                        "配额受限，已轮换备用账号重试".into(),
                                    ));
                                    continue;
                                }
                                RecoveryAction::StripImagesAndRetry => {
                                    recovery_attempt += 1;
                                    strip_images = true;
                                    skip_step_hooks = true;
                                    sessions.discard_trailing_failed_llm();
                                    sessions.set_retry_status(Some(
                                        "请求过大或拒图，已剥离图片重试".into(),
                                    ));
                                    tracing::info!("触发请求恢复：剥离历史图片后重试");
                                    continue;
                                }
                                RecoveryAction::SwitchModelAndRetry(next_model) => {
                                    recovery_attempt += 1;
                                    if !active_model.is_empty()
                                        && !tried_models.contains(&active_model)
                                    {
                                        tried_models.push(active_model);
                                    }
                                    fallback_model = Some(next_model.clone());
                                    skip_step_hooks = true;
                                    sessions.discard_trailing_failed_llm();
                                    sessions.set_retry_status(Some(format!(
                                        "已自动切换备用模型 {next_model} 重试"
                                    )));
                                    tracing::info!(
                                        fallback = next_model.as_str(),
                                        "触发请求恢复：切换备用模型重试"
                                    );
                                    continue;
                                }
                                RecoveryAction::CompactAndRetry => {
                                    if let Some(compact) = ctx.get::<Compact>(COMPACT) {
                                        sessions.discard_trailing_failed_llm();
                                        match compact.recover_overflow(ctx).await {
                                            Ok(true) => {
                                                recovery_attempt += 1;
                                                tracing::info!("触发请求恢复：上下文溢出自动压缩完成，重发请求");
                                                continue;
                                            }
                                            Err(Error::Cancelled) => {
                                                sessions.seal_incomplete_tool_calls();
                                                return Err(Error::Cancelled);
                                            }
                                            Ok(false) | Err(_) => {
                                                sessions.append(LogEvent::LlmStream(
                                                    dock_base::types::LlmOutput {
                                                        error: Some(error),
                                                        failure_kind: Some(kind),
                                                        ..dock_base::types::LlmOutput::default()
                                                    },
                                                ));
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                    return Ok(TurnOutcome::Text(text));
                }
            };
            empty_streak = 0;
            let step = super::stationarity::Step::of(&calls);
            let called: Vec<String> = calls.iter().map(|c| c.name.clone()).collect();
            // 连在一起的只读调用（读文件、搜索、看目录…）一起跑，别的一颗一颗跑，结果
            // 按模型给的顺序记（参考 Codex：能并行的拿读锁，别的拿写锁）。
            for batch in parallel_batches(calls) {
                abort_if_cancelled(ctx, sessions)?;
                let runs = batch.into_iter().map(|call| async move {
                    let arguments = call.arguments.clone();
                    (arguments, execute_cancellable(ctx, tools, call).await)
                });
                let mut stopped = false;
                for (arguments, executed) in futures_util::future::join_all(runs).await {
                    let result = match executed {
                        Executed::Done(result) => result,
                        Executed::Stopped(result) => {
                            stopped = true;
                            result
                        }
                    };
                    append_tool_result(sessions, arguments, result);
                }
                if stopped {
                    // 这一批里还没轮到的调用补上中断结果，否则下一次采样会因为
                    // 缺 tool result 400。
                    sessions.seal_incomplete_tool_calls();
                    return Err(Error::Cancelled);
                }
            }
            // 这一步的结果都落完了才判断，提醒 / 停下不会夹在 tool_calls 和结果中间。
            let repeat = identical.observe(step);
            let end = step_end(
                ctx,
                StepEnd::new(
                    steps - 1,
                    sessions.identity(),
                    StepKind::Tools,
                    called,
                    0,
                    repeat.run,
                    repeat.tool.clone(),
                    repeat.class,
                ),
            );
            let stop = end
                .decision()
                .map(|(id, reason)| (id.to_string(), reason.to_string()))
                .or_else(|| {
                    (repeat.run >= HARD_REPEAT_RUN).then(|| {
                        let stop = Error::Stationary {
                            tool: repeat.tool.clone(),
                            run: repeat.run,
                        };
                        (STATIONARY_VOTE.to_string(), stop.to_string())
                    })
                });
            if let Some((id, reason)) = stop {
                // 内置的原地打转仍报 `Error::Stationary`（文案同一句）；插件投的停下
                // 报 `Error::Stopped`。
                let stop = if id == STATIONARY_VOTE {
                    Error::Stationary {
                        tool: repeat.tool,
                        run: repeat.run,
                    }
                } else {
                    Error::Stopped { by: id, reason }
                };
                // 跟空采样一样把说明放 `error`：看得见（`stopped_by_loop` 让 TUI 标
                // 「已停下」而不是「请求失败」），不进模型历史。返回 `Err` 让 actor 不排
                // goal 续跑——续跑只会把卡住的循环重新拉起来（grok-build 同样不排）。
                sessions.append(LogEvent::LlmStream(dock_base::types::LlmOutput {
                    error: Some(stop.to_string()),
                    stopped_by_loop: true,
                    ..dock_base::types::LlmOutput::default()
                }));
                return Err(stop);
            }
            append_step_end_items(sessions, &end);
        };
        // 模型要收尾时还有插话没送达（这一步采样期间到的）：不收尾，送达后再采
        // 一步——插话是给这一轮的，不该等到下一轮（Codex 的 pending input 同理）。
        if sessions.has_steers() {
            continue;
        }
        // `agent/turn-end`: goal / todo / anything else gets a say before the
        // turn hands control back. The loop only counts rounds and appends the
        // winning reminder — the policy lives in the handlers.
        if rounds < MAX_TURN_END_ROUNDS {
            if let Some(mut round) = turn_end_decision(ctx, sessions, &last_text, rounds) {
                rounds += 1;
                let Some(only) = round.only_tools.clone() else {
                    sessions.append(LogEvent::SystemReminder(round.reminder));
                    continue;
                };
                // 记账：只再采一步、只给这几颗工具，然后不管结果如何都收尾。
                // 回给调用方的仍是模型刚才那段正文——记账不是新的回复。
                let specs = bookkeeping_specs(ctx, tools, &only);
                // 先确认这一步跑得成再落提醒：预设里没有这颗工具、已经按了 Stop、
                // 上下文已到自动压缩门槛（这一步不压缩），都直接收尾，不留孤儿提醒。
                if !specs.is_empty()
                    && !cancelled(ctx)
                    && !crate::llm::compact::at_auto_threshold(ctx, &system)
                {
                    // 到这里才算数：跳过的记账不扣配额、也不算「记过账」。
                    round.charge();
                    sessions.append(LogEvent::SystemReminder(round.reminder));
                    match bookkeeping_step(ctx, sessions, llm, tools, &system, specs, &only).await {
                        Ok(()) => {}
                        // 这一轮已经答完了：记账时按 Stop 只是不记了，不把它记成取消。
                        Err(Error::Cancelled) => {}
                        Err(err) => return Err(err),
                    }
                }
            }
        }
        return Ok(TurnOutcome::Text(last_text));
    }
}

/// 一次采样交出了什么。循环只在 [`Sampled::Reply`] 上跑 `agent/turn-end`。
enum Sampled {
    /// 有工具调用就跑，不看 `error`。
    Tools(Vec<dock_base::types::ToolCall>),
    /// 有正文、没有工具调用：模型要把控制权交回去。
    Reply(String),
    /// 正文（去掉空白）和工具调用都空，也没报错：只有推理，或者什么都没有。
    /// 模型把工具调用写进了推理通道时就是这样。
    Empty,
    /// 请求失败（`LlmOutput::error`），记录出错前已吐出的正文、是否已有任意模型输出、错误信息与分类。
    Failed {
        text: String,
        has_partial_output: bool,
        error: String,
        failure_kind: Option<LlmFailureKind>,
    },
}

impl Sampled {
    fn of(output: dock_base::types::LlmOutput) -> Self {
        if !output.tool_calls.is_empty() {
            Self::Tools(output.tool_calls)
        } else if let Some(error) = output.error {
            let has_partial_output = !output.text.is_empty()
                || !output.reasoning.is_empty()
                || !output.reasoning_items.is_empty()
                || !output.thinking_blocks.is_empty();
            Self::Failed {
                text: output.text,
                has_partial_output,
                error,
                failure_kind: output.failure_kind,
            }
        } else if output.text.trim().is_empty() {
            Self::Empty
        } else {
            Self::Reply(output.text)
        }
    }
}

fn sample_exec_ctx(
    ctx: &Context,
    fallback_model: Option<&str>,
    strip_images: bool,
) -> (Context, Option<cordis::Disposable>) {
    if fallback_model.is_none() && !strip_images {
        return (ctx.clone(), None);
    }
    let mut over = ctx
        .get::<ModelOverride>(MODEL_OVERRIDE)
        .map(|o| (*o).clone())
        .unwrap_or_default();
    if let Some(model) = fallback_model {
        over.model = Some(model.to_string());
    }
    if strip_images {
        over.strip_images = true;
    }
    let iso = ctx.isolate(MODEL_OVERRIDE);
    let hold = iso.provide(MODEL_OVERRIDE, over).ok();
    (iso, hold)
}

#[allow(clippy::too_many_arguments)]
fn request_error_decision(
    ctx: &Context,
    sessions: &Sessions,
    kind: LlmFailureKind,
    error: &str,
    model: &str,
    has_images: bool,
    recovery_attempt: u32,
    tried_models: &[String],
) -> RecoveryAction {
    let req = RequestError::new(
        sessions.identity(),
        kind,
        error,
        model,
        has_images,
        recovery_attempt,
        tried_models.to_vec(),
    )
    // 本来的模型按这一页的 ctx 算（不带这一轮切的备用模型）。
    .with_primary_model(crate::llm::http::request_model(ctx).unwrap_or_default())
    .with_account(sessions.last_sample_account());
    let seed = req.clone();
    ctx.waterfall(REQUEST_ERROR, req, move || seed).action
}

/// The tools a bookkeeping step may offer: the ones on `only` that this
/// page's model actually has (a preset can leave `todo_write` out).
fn bookkeeping_specs(
    ctx: &Context,
    tools: &Tools,
    only: &[String],
) -> Vec<dock_base::types::ToolSpec> {
    tools
        .specs_for_model_on(ctx)
        .into_iter()
        .filter(|spec| only.contains(&spec.name))
        .collect()
}

/// Record a tool result. MCP server instructions for servers a `search_tool`
/// hit are not glued on here: the bundled `mcp` policy adds them as a tail
/// reminder at the next `agent/step-start`, after every result of this step.
fn append_tool_result(
    sessions: &Sessions,
    arguments: String,
    result: dock_base::types::ToolResult,
) {
    sessions.append(LogEvent::ToolExecute {
        id: result.call_id,
        name: result.name,
        arguments,
        content: result.content,
        images: result.images,
        is_error: result.is_error,
    });
}

/// One bookkeeping step ([`TurnEnd::bookkeep_with`]): sample once with only
/// `specs` offered, run the calls that are on `only`, refuse the rest with
/// an error result (the model can still emit a name it was not offered), and
/// return. No step-start reminders and no auto-compact: this step adds no
/// context, it only lets the model settle what it already did (the caller
/// skips it at the compact threshold). The step's text is muted — it is not a
/// second reply, so it stays out of the transcript and the next turn's history.
async fn bookkeeping_step(
    ctx: &Context,
    sessions: &Sessions,
    llm: &Llm,
    tools: &Tools,
    system: &str,
    specs: Vec<dock_base::types::ToolSpec>,
    only: &[String],
) -> Result<()> {
    abort_if_cancelled(ctx, sessions)?;
    let output = {
        // 回合被整个丢掉（future drop）时也要解除静音，否则下一轮的回复全丢。
        struct Unmute<'a>(&'a Sessions);
        impl Drop for Unmute<'_> {
            fn drop(&mut self) {
                self.0.mute_llm_text(false);
            }
        }
        sessions.mute_llm_text(true);
        let _unmute = Unmute(sessions);
        llm.stream_on(
            ctx,
            PromptRequest {
                system: system.to_string(),
                history: sessions.model_history(),
                tools: specs,
            },
        )
        .await
    };
    abort_if_cancelled(ctx, sessions)?;
    for call in output.tool_calls {
        let arguments = call.arguments.clone();
        let result = if only.contains(&call.name) {
            match execute_cancellable(ctx, tools, call).await {
                Executed::Done(result) => result,
                Executed::Stopped(result) => {
                    append_tool_result(sessions, arguments, result);
                    sessions.seal_incomplete_tool_calls();
                    return Err(Error::Cancelled);
                }
            }
        } else {
            dock_base::types::ToolResult {
                content: format!(
                    "没有执行：这一步只做 todo 记账，只能调用 {}。",
                    only.join(" / ")
                ),
                call_id: call.id,
                name: call.name,
                images: Vec::new(),
                is_error: true,
            }
        };
        append_tool_result(sessions, arguments, result);
    }
    Ok(())
}

/// 第一次采样会发出去的那份请求，[`preview_first_request`] 回它（不真发）。
pub struct FirstRequest {
    /// 系统提示按段拆开（人设、协作、插件加的……），按渲染顺序。
    pub system_parts: Vec<crate::prompt::assemble::PromptPart>,
    /// 原样的请求：`system` 是拼好的整份，`history` 是第 0 步提醒 + 用户这句话，`tools`
    /// 是这一页模型的工具表。
    pub request: PromptRequest,
}

/// 照 [`grok_turn`] 第一次采样之前的那几步走一遍，但不采样：用户这句话进会话、拼系统
/// 提示、跑第 0 步的 `agent/step-start`（规约、记忆、目录、名册……按真实位置插进历史）、
/// 取这一页的工具表。`ctx` 得是一张**还没对话过的临时页**——这一路会往它的会话里写。
///
/// 不跑 `agent/pre-step`：那一环会执行用户的 `UserPromptSubmit` hooks，预览不该替用户
/// 跑命令。
pub fn preview_first_request(ctx: &Context, prompt: &str) -> Result<FirstRequest> {
    let sessions = ctx.require::<Sessions>(SESSIONS)?;
    let tools = ctx.require::<Tools>(TOOLS)?;
    let system_prompt = ctx.require::<SystemPrompt>(SYSTEM_PROMPT)?;
    sessions.append(LogEvent::User(prompt.to_string().into()));
    let assembly = system_prompt.assemble_parts_on(ctx);
    let (preamble, tail) = crate::tools::registry::with_exec_ctx(ctx, || {
        crate::prompt::items::step_start(ctx, &sessions, 0)
    });
    for reminder in preamble {
        sessions.insert_preamble(LogEvent::SystemReminder(reminder));
    }
    for reminder in tail {
        sessions.append(LogEvent::SystemReminder(reminder));
    }
    let mut system_parts = assembly.inspect();
    // 和 `render` 同一个顺序：同 order 的按 id。
    system_parts.sort_by(|a, b| a.order.cmp(&b.order).then_with(|| a.id.cmp(&b.id)));
    Ok(FirstRequest {
        system_parts,
        request: PromptRequest {
            system: assembly.render(),
            history: sessions.model_history(),
            tools: tools.specs_for_model_on(ctx),
        },
    })
}

/// 跑一次 `agent/step-end`（挂好 task-local，handler 才看得到这个 agent 的 ctx）。
fn step_end(ctx: &Context, end: StepEnd) -> StepEnd {
    let seed = end.clone();
    crate::tools::registry::with_exec_ctx(ctx, || ctx.waterfall(STEP_END, end, move || seed))
}

/// `agent/step-end` 排的条目：同 step-start，按 `refresh` 对照历史解析之后落进尾部
/// （这时这一步的请求已经发过，前导也只能追加）。
/// 回落了几条。
fn append_step_end_items(sessions: &Sessions, end: &StepEnd) -> usize {
    let (preamble, tail) = crate::prompt::items::resolve(sessions, end.items());
    let mut landed = 0;
    for reminder in preamble.into_iter().chain(tail) {
        sessions.append(LogEvent::SystemReminder(reminder));
        landed += 1;
    }
    landed
}

/// Run `agent/turn-end` and return the winning vote, if any. No handlers
/// (or no votes) means the turn may end — fail-open.
fn turn_end_decision(
    ctx: &Context,
    sessions: &Sessions,
    text: &str,
    rounds: usize,
) -> Option<TurnEndRound> {
    // `ended_with_text` 恒为真：没有步数上限之后，只有模型回了正文才走到这里。
    let end = TurnEnd::new(
        text,
        rounds,
        true,
        sessions.has_queued_followups(),
        sessions.identity(),
    );
    let seed = end.clone();
    ctx.waterfall(TURN_END, end, move || seed).settle_round()
}

/// Continuable `subagent` mailbox: inject after a complete tool round (or at
/// turn start), never between `tool_calls` and their `ToolExecute` rows.
///
/// 两个方向同一个位置：主线程取子代理发来的消息与回合结束通知；在跑的子代理
/// 取父级 `send_message` 排给它的消息（「在跑就在最近一步读到」）。
fn drain_parent_mailbox(ctx: &Context, sessions: &Sessions) {
    let Some(sub) = ctx.get::<Subagents>(SUBAGENTS) else {
        return;
    };
    let texts = if sessions.is_main() {
        // 这段会话不在场时替它收着的后台任务跑完通知，在它的下一次采样带上。换回会话时
        // （`session/reset`）也会送，但关掉再重开的页是先恢复会话、后登记进分页表，那时
        // 还认不出它在哪一页；这里按这一页此刻的会话取，不靠那个时机。
        let session = sessions.live_session_id();
        if !session.is_empty() {
            sub.release_held_jobs(&session, sessions.identity());
        }
        sub.drain_parent_notices_into(sessions)
    } else {
        let mut texts = sub.drain_child_inbox(sessions.identity());
        // 子代理自己起的后台任务跑完了：通知按它的身份进信箱，在这里送到（不叫醒它，
        // 子代理只由父级叫醒；闲着时就等它下一轮开头）。
        texts.extend(sub.drain_parent_notices(sessions.identity()));
        texts
    };
    for text in texts {
        sessions.append(LogEvent::SystemReminder(text));
    }
}

/// 插话在这里送达：和信箱同一个位置，一步开始、采样之前，绝不夹在 tool_calls
/// 和它们的结果之间。顺带撤掉让路信号（[`TurnControl::request_yield`]）。
///
/// 侧边聊天写进来的笔记也在这里落（排在插话前面）。笔记不让模型多采一步：
/// 它只是给之后的采样看的背景，这一轮收尾时还没落的由会话 actor 补上。
fn drain_steers(ctx: &Context, sessions: &Sessions) {
    for note in sessions.take_side_notes() {
        sessions.append_side_note(&note);
    }
    // 先撤信号再取：取之后才到的那条会自己重新立起信号，不会被这里抹掉。
    if let Some(turn) = ctx.get::<TurnControl>(TURN) {
        turn.clear_yield();
    }
    for steer in sessions.take_steers() {
        sessions.append_steer(steer);
    }
}

/// 中途换了预设（`/preset`、界面上切）：不重拼请求头（缓存全失效），冻结上一次发出的那份，
/// 把新预设的说明追加在历史后面（docs/SUBAGENT-FORK.md 2.1）。新预设工具集外的调用照样由
/// 它在执行时挡掉。压缩时并回系统提示（`Sessions::replace_compacted`）。还没发过请求的会话
/// 照旧重拼——没有可保的缓存。
fn overlay_preset_switch(ctx: &Context, sessions: &Sessions) {
    let Some(presets) = ctx.get::<AgentPresets>(AGENT_PRESETS) else {
        return;
    };
    let now = presets.current_id();
    match sessions.active_preset() {
        None => sessions.set_active_preset(Some(now)),
        Some(prev) if prev != now => {
            if let Some(head) = sessions.last_head() {
                if sessions.fixed_head().is_none() {
                    sessions.set_fixed_head(head.system, head.tools);
                }
                let preset = presets.current();
                sessions.append(LogEvent::SystemReminder(
                    crate::agent::presets::overlay_text(
                        &format!(
                            "Preset overlay: this session switched to the {} preset ({now}); from here on work under it instead of the earlier one.",
                            preset.name
                        ),
                        &preset,
                    ),
                ));
            }
            sessions.set_active_preset(Some(now));
        }
        Some(_) => {}
    }
}

fn system_cache_key(ctx: &Context) -> (String, PathBuf) {
    let mode = ctx
        .get::<AgentPresets>(AGENT_PRESETS)
        .map(|p| p.current_id())
        .unwrap_or_default();
    (mode, crate::session::cwd::session_cwd(ctx))
}

fn cancelled(ctx: &Context) -> bool {
    ctx.get::<TurnControl>(TURN)
        .is_some_and(|t| t.is_cancelled())
}

fn abort_if_cancelled(ctx: &Context, sessions: &Sessions) -> Result<()> {
    if cancelled(ctx) {
        sessions.seal_incomplete_tool_calls();
        Err(Error::Cancelled)
    } else {
        Ok(())
    }
}

/// 一次工具调用的结局：跑完了，或者跑的时候用户按了 Stop（结果照样要落进日志，
/// 之后这一轮停下）。
enum Executed {
    Done(dock_base::types::ToolResult),
    Stopped(dock_base::types::ToolResult),
}

/// Stop 之后给还在跑的工具收尾的时间：`bash` 要杀进程、把已产出的输出带回来
/// （它自己每 20ms 看一次取消，收尾最多半秒）。过了就不等了，免得挂住的 MCP
/// 调用把 Stop 拖住。
const STOP_GRACE: std::time::Duration = std::time::Duration::from_secs(1);

/// 把一次回复里的工具调用切成几批：连在一起的只读调用（[`parallel_safe`]）一批，
/// 别的每颗自成一批。批与批按顺序跑，所以「先改再读」「先读再改」的先后不变。
fn parallel_batches(
    calls: Vec<dock_base::types::ToolCall>,
) -> Vec<Vec<dock_base::types::ToolCall>> {
    let mut batches: Vec<Vec<dock_base::types::ToolCall>> = Vec::new();
    for call in calls {
        let joins = parallel_safe(&call.name, &call.arguments)
            && batches
                .last()
                .and_then(|b| b.last())
                .is_some_and(|prev| parallel_safe(&prev.name, &prev.arguments));
        match batches.last_mut() {
            Some(batch) if joins => batch.push(call),
            _ => batches.push(vec![call]),
        }
    }
    batches
}

/// 工具执行与取消赛跑。
///
/// 裸 `await` 的话 `[stop]` 只是把 `TurnControl` 的 token 置位，没人监听，工具
/// 一旦开始就只能等它自己返回。`bash` 显得能取消纯粹是因为它**自己**在循环里
/// 轮询 `is_cancelled()`；MCP 的 `tools/call` 是 `rx.await`，没有这层，于是
/// 服务器不回 = 整轮对话永远结束不了，Stop 按了也没反应。
///
/// 放在这里而不是让每个工具各自轮询：取消是循环的事，不该要求每个工具体都记得
/// 自己实现一遍。
///
/// 被 Stop 时先给工具 [`STOP_GRACE`] 自己收尾（`bash` 回的是以「已中断。」开头、
/// 带着已产出输出的结果；恰好在这一秒里跑完的就是真结果）；还不回就由这里写一条
/// 中断结果，写明跑了多久、可能已经部分执行——以前只有一句「已中断。」，输出全丢。
async fn execute_cancellable(
    ctx: &Context,
    tools: &Tools,
    call: dock_base::types::ToolCall,
) -> Executed {
    let Some(token) = ctx.get::<TurnControl>(TURN).map(|t| t.token()) else {
        return Executed::Done(tools.execute_on(ctx, call).await);
    };
    let (call_id, name) = (call.id.clone(), call.name.clone());
    let started = std::time::Instant::now();
    let run = tools.execute_on(ctx, call);
    tokio::pin!(run);
    tokio::select! {
        // 两边同时就绪时优先收工具的结果，别把已经跑完的活丢掉。
        biased;
        result = &mut run => return Executed::Done(result),
        _ = token.cancelled() => {}
    }
    match tokio::time::timeout(STOP_GRACE, &mut run).await {
        Ok(mut result) => {
            if result
                .content
                .trim_start()
                .starts_with(dock_base::types::INTERRUPTED_TOOL_RESULT)
            {
                result.is_error = true;
            }
            Executed::Stopped(result)
        }
        Err(_) => Executed::Stopped(dock_base::types::ToolResult {
            call_id,
            name,
            content: dock_base::types::interrupted_tool_result(started.elapsed(), ""),
            images: Vec::new(),
            is_error: true,
        }),
    }
}

pub struct LoopHandle {
    ctx: Context,
    driver: Arc<dyn Driver>,
}

impl LoopHandle {
    pub fn new(ctx: Context, driver: Arc<dyn Driver>) -> Self {
        Self { ctx, driver }
    }

    // 三个入口都把整轮挂在这页的 exec ctx 下：系统提示、压缩、reminder 这些
    // 轮内逻辑经 `current_cwd()` 取到的是这页的工作目录，而不是进程 cwd。

    pub async fn run(&self, prompt: impl Into<String>) -> Result<TurnOutcome> {
        let prompt = prompt.into();
        self.begin_turn();
        let out = with_exec_ctx_async(
            self.ctx.clone(),
            self.driver.handle_prompt(&self.ctx, prompt),
        )
        .await;
        self.end_turn(&out);
        out
    }

    /// Drain child messages / turn-end notices into the parent session and sample.
    pub async fn continue_mailbox(&self) -> Result<TurnOutcome> {
        self.begin_turn();
        let out = with_exec_ctx_async(self.ctx.clone(), grok_continue_mailbox(&self.ctx)).await;
        self.end_turn(&out);
        out
    }

    /// Hidden GoalSummary turn: reminder then sample, no user bubble.
    pub async fn continue_goal(&self) -> Result<TurnOutcome> {
        self.begin_turn();
        let out = with_exec_ctx_async(self.ctx.clone(), grok_continue_goal(&self.ctx)).await;
        self.end_turn(&out);
        out
    }

    fn begin_turn(&self) {
        if let Some(turn) = self.ctx.get::<TurnControl>(TURN) {
            turn.begin();
        }
    }

    /// 成功、出错、取消都发：流式事件分不出哪段是最后一段，一轮何时结束只有这里知道。
    /// 错误只有这里拿得到（TUI 以外没人等这一轮的返回值），所以顺带报出去。
    fn end_turn(&self, out: &Result<TurnOutcome>) {
        if let Some(turn) = self.ctx.get::<TurnControl>(TURN) {
            turn.finish();
        }
        let status = match out {
            Ok(_) => TurnEndStatus::Completed,
            Err(Error::Cancelled) => TurnEndStatus::Cancelled,
            Err(e) => TurnEndStatus::Failed(e.to_string()),
        };
        if let Some(sessions) = self.ctx.get::<Sessions>(SESSIONS) {
            sessions.end_turn(status);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::registry::Tools;
    use dock_base::types::ToolSpec;
    use std::time::Duration;

    /// Stop 必须能打断已经在跑的工具。
    ///
    /// 改之前这里是裸 `await`：`[stop]` 只把 token 置位，没人监听，工具一旦开始
    /// 就只能等它自己返回。`bash` 显得能取消是因为它自己在循环里轮询
    /// `is_cancelled()`；MCP 的 `tools/call` 是 `rx.await`，没有这层 —— 服务器
    /// 不回就是整轮对话永远结束不了，Stop 按了也没反应。
    #[tokio::test]
    async fn stop_interrupts_a_tool_that_never_returns() {
        let root = Context::new();
        let tools = Tools::echo(root.clone());
        let _hold_tools = root.provide(TOOLS, tools).unwrap();
        let _hold_turn = root.provide(TURN, TurnControl::new()).unwrap();
        let tools = root.require::<Tools>(TOOLS).unwrap();

        let _reg = tools
            .register(
                ToolSpec {
                    name: "never_returns".into(),
                    description: "挂住不返回".into(),
                    parameters_json: r#"{"type":"object"}"#.into(),
                },
                std::sync::Arc::new(|_call| {
                    Box::pin(async move {
                        std::future::pending::<()>().await;
                        unreachable!()
                    })
                }),
            )
            .unwrap();

        let turn = root.require::<TurnControl>(TURN).unwrap();
        let stopper = turn.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(100)).await;
            stopper.cancel();
        });

        let call = dock_base::types::ToolCall {
            id: "1".into(),
            name: "never_returns".into(),
            arguments: "{}".into(),
        };
        let outcome = tokio::time::timeout(
            Duration::from_secs(5),
            execute_cancellable(&root, &tools, call),
        )
        .await
        .expect("Stop 之后必须让出控制权，不能一直挂着");
        let Executed::Stopped(result) = outcome else {
            panic!("被 Stop 打断要报成中断");
        };
        assert!(result.is_error);
        assert!(
            result
                .content
                .starts_with(dock_base::types::INTERRUPTED_TOOL_RESULT),
            "{}",
            result.content
        );
        assert!(
            result.content.contains("可能已经部分执行"),
            "{}",
            result.content
        );
    }

    /// Stop 之后工具自己收尾（`bash` 杀进程、带回已产出的输出）：等它这一下，
    /// 它的结果原样落进日志。以前这里直接丢掉工具的 future，输出全没了，只剩
    /// 一句「已中断。」。
    #[tokio::test]
    async fn stop_keeps_what_a_tool_returns_while_wrapping_up() {
        let root = Context::new();
        let tools = Tools::echo(root.clone());
        let _hold_tools = root.provide(TOOLS, tools).unwrap();
        let _hold_turn = root.provide(TURN, TurnControl::new()).unwrap();
        let tools = root.require::<Tools>(TOOLS).unwrap();
        let watch = root.clone();
        let _reg = tools
            .register(
                ToolSpec {
                    name: "wraps_up".into(),
                    description: "被停时自己收尾".into(),
                    parameters_json: r#"{"type":"object"}"#.into(),
                },
                std::sync::Arc::new(move |call| {
                    let watch = watch.clone();
                    Box::pin(async move {
                        while !watch.require::<TurnControl>(TURN).unwrap().is_cancelled() {
                            tokio::time::sleep(Duration::from_millis(10)).await;
                        }
                        tokio::time::sleep(Duration::from_millis(100)).await;
                        dock_base::types::ToolResult {
                            call_id: call.id,
                            name: call.name,
                            content: dock_base::types::interrupted_tool_result(
                                Duration::from_millis(150),
                                "half done",
                            ),
                            ..Default::default()
                        }
                    })
                }),
            )
            .unwrap();
        let stopper = root.require::<TurnControl>(TURN).unwrap();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(50)).await;
            stopper.cancel();
        });
        let call = dock_base::types::ToolCall {
            id: "1".into(),
            name: "wraps_up".into(),
            arguments: "{}".into(),
        };
        let Executed::Stopped(result) = execute_cancellable(&root, &tools, call).await else {
            panic!("被 Stop 打断要报成中断");
        };
        assert!(result.content.contains("half done"), "{}", result.content);
        assert!(result.is_error, "中断结果要标成错误");
    }

    /// 没挂 `TurnControl` 时退回原来的行为：直接等工具跑完。
    #[tokio::test]
    async fn without_turn_control_the_tool_still_runs() {
        let root = Context::new();
        let tools = Tools::echo(root.clone());
        let _hold = root.provide(TOOLS, tools).unwrap();
        let tools = root.require::<Tools>(TOOLS).unwrap();
        let call = dock_base::types::ToolCall {
            id: "1".into(),
            name: "echo".into(),
            arguments: "hi".into(),
        };
        assert!(matches!(
            execute_cancellable(&root, &tools, call).await,
            Executed::Done(_)
        ));
    }
}
