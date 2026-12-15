//! Grok `update_goal` + SessionActor drain, mounted as Cordis `"goal"` + `"tools"`.

mod command;
mod drain;
mod grok_tool;
mod pace;
mod serde_lenient;

use std::sync::Arc;

use cordis::{plugin, Inject, Plugin};

use crate::names::{GOAL, PRE_STEP, SESSIONS, STEP_START, TOOLS, TOOLS_EXECUTE, TURN_END};
use crate::session::log::Sessions;
use crate::tools::registry::{own_registered, tool_result, ToolBody, Tools};
use dock_base::types::{
    ContextItem, LogEvent, PreStep, StepStart, ToolCall, ToolResult, ToolSpec, TurnEnd,
    ORDER_STEP_START_GOAL, ORDER_TURN_END_GOAL,
};

/// 目标模式的定期自查（docs/HARNESS-POLICY.md 第 7 节）。
pub const ITEM_CHECKIN: &str = "goal.checkin";
/// 目标没完成时的续跑票（`agent/turn-end`）。
pub const VOTE_CONTINUE: &str = "goal.continue";

/// Grok keeps `/goal` on an outer turn loop until `update_goal(completed)` (or
/// cancel). The agent loop has no step cap of its own; a round that keeps
/// repeating the same tool call is stopped (`agent::stationarity`) and does
/// not get a GoalSummary continuation.
const MAX_GOAL_ROUNDS: usize = 64;

pub use command::{goal_command, start_goal};
pub use drain::GoalState;
pub use grok_tool::{
    goal_composer_fill, goal_continuation_directive, goal_instruction, goal_offer_addon,
    goal_usage_message, render_ack_into_output, GoalUpdateHandle, UpdateGoalInput,
    GOAL_RESERVED_SUBCOMMANDS, UPDATE_GOAL_TOOL_NAME,
};
pub use pace::{GoalBudget, CHECKIN_EVERY, STALL_LIMIT};

/// Named `"goal"` service. TUI live-looks `active()`.
pub struct Goal {
    state: Arc<GoalState>,
    pub handle: GoalUpdateHandle,
    /// 插件 goal 占着这一页（docs/SUBAGENT-FORK.md 第 8 节「互斥」）：占用者（插件 id）。
    /// 占着时内部 `/goal` 起不来；内部目标在跑时插件也占不了。
    external: Arc<std::sync::Mutex<Option<String>>>,
}

impl Goal {
    pub fn active(&self) -> bool {
        self.state.active()
    }

    pub fn paused(&self) -> bool {
        self.state.paused()
    }

    /// Running or paused — TUI chrome / overlay still have a goal.
    pub fn present(&self) -> bool {
        self.state.present()
    }

    pub fn title(&self) -> String {
        self.state.title.lock().unwrap().clone()
    }

    /// Last progress note from `update_goal` (empty until the first message).
    pub fn status(&self) -> String {
        self.state.status()
    }

    /// 上一个目标由模型报完成（`update_goal(completed)`）收尾；`start` / `clear` 后复位。
    pub fn completed(&self) -> bool {
        self.state.completed()
    }

    /// 目标实际在跑的时长，暂停的时段不算。
    pub fn elapsed(&self) -> std::time::Duration {
        self.state.elapsed()
    }

    /// 开始一个内部目标。插件 goal 占着这一页时不开，回原因。
    pub fn start(&self, title: impl Into<String>) -> Result<(), String> {
        if let Some(owner) = self.external_owner() {
            return Err(format!(
                "插件 {owner} 的目标正在这个会话上跑，一个会话同时只能有一个目标；先停掉它"
            ));
        }
        self.state.start(title);
        Ok(())
    }

    /// 插件占用这一页的目标（同一个插件再占一次没事）。内部目标在跑 / 暂停着、或别的插件
    /// 占着时不给。
    pub fn claim_external(&self, owner: &str) -> Result<(), String> {
        let mut cur = self.external.lock().unwrap();
        match cur.as_deref() {
            Some(o) if o == owner => return Ok(()),
            Some(o) => return Err(format!("插件 {o} 的目标已经占着这个会话")),
            None => {}
        }
        if self.present() {
            return Err(format!(
                "这个会话上有内部目标「{}」，一个会话同时只能有一个目标",
                self.title()
            ));
        }
        *cur = Some(owner.to_string());
        Ok(())
    }

    /// 放掉 `owner` 的占用（不是它占的不动）。回放没放。
    pub fn release_external(&self, owner: &str) -> bool {
        let mut cur = self.external.lock().unwrap();
        if cur.as_deref() == Some(owner) {
            *cur = None;
            true
        } else {
            false
        }
    }

    /// 谁占着（插件 id）。
    pub fn external_owner(&self) -> Option<String> {
        self.external.lock().unwrap().clone()
    }

    /// 这个目标用掉的请求数（本页的采样次数）。
    pub fn requests(&self) -> u64 {
        self.state.requests()
    }

    /// 用户设的上限；`None` 不限。
    pub fn budget(&self) -> Option<GoalBudget> {
        self.state.budget()
    }

    /// 设 / 取消上限。没有目标时不记（下一次 `start` 也会复位）。
    pub fn set_budget(&self, budget: Option<GoalBudget>) -> bool {
        if !self.present() {
            return false;
        }
        self.state.set_budget(budget);
        true
    }

    /// One-shot standing contract for the current objective (slash or
    /// `update_goal`). Injected as a history-tail reminder, not system prompt.
    pub fn take_instruction(&self) -> Option<String> {
        self.state.take_instruction()
    }

    pub fn pause(&self) -> bool {
        self.state.pause()
    }

    pub fn resume(&self) -> bool {
        self.state.resume()
    }

    pub fn clear(&self) {
        self.state.clear();
    }

    pub fn set_title(&self, title: impl Into<String>) {
        self.state.set_title(title);
    }

    pub fn arm_composer(&self) {
        self.state.arm_composer();
    }

    pub fn disarm_composer(&self) {
        self.state.disarm_composer();
    }

    pub fn awaiting_composer(&self) -> bool {
        self.state.awaiting_composer()
    }
}

/// Named `"goal"` service + the waterfall wiring. Mounted once per isolate
/// subtree that wants its own goal: the root session and every tab page. The
/// `update_goal` tool itself is registered separately by
/// [`goal_tool_registration`], once, against the global `"tools"` table.
pub fn goal_service() -> Plugin {
    plugin("tool-goal", Inject::new(), |ctx, _: &()| {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let state = Arc::new(GoalState::new());
        {
            let state = state.clone();
            tokio::spawn(drain::drain_loop(state, rx));
        }
        ctx.provide(
            GOAL,
            Goal {
                state,
                handle: GoalUpdateHandle(tx),
                external: Arc::default(),
            },
        )?;
        wire_goal_waterfalls(ctx);
        Ok(None)
    })
}

/// Register the single `update_goal` tool against the global `"tools"` table.
/// Registered once; the body dispatches on the **executing** context so a call
/// from any tab page reaches that page's own `"goal"` service.
pub fn goal_tool_registration() -> Plugin {
    plugin("tool-goal.tools", Inject::from([TOOLS]), |ctx, _: &()| {
        let tools = ctx.require::<Tools>(TOOLS)?;
        let root_ctx = ctx.clone();
        let body: ToolBody = {
            std::sync::Arc::new(move |call| {
                // `GOAL` is isolated per tab page, so resolve the caller's
                // subtree, not the (root) one that registered the tool.
                let ctx = crate::tools::registry::exec_ctx().unwrap_or_else(|| root_ctx.clone());
                Box::pin(async move { run_update_goal(&ctx, call).await })
            })
        };
        own_registered(
            ctx,
            vec![tools.register(
                ToolSpec {
                    name: UPDATE_GOAL_TOOL_NAME.into(),
                    description: "Set a goal for a multi-step task, or report progress on the active goal. Call with objective to start or retitle. Then message for progress, completed:true when done, blocked_reason when stuck after 3+ failures.".into(),
                    parameters_json: r#"{"type":"object","properties":{"objective":{"type":"string","description":"Set or replace the goal. Call this when the task is multi-step and should run until complete. Omit for a one-shot question."},"completed":{"type":"boolean","description":"Set to true ONLY when the goal is fully achieved. This ends goal mode. Use together with message to include a completion summary."},"message":{"type":"string"},"blocked_reason":{"type":"string"}}}"#.into(),
                },
                body,
            )?],
        )?;
        Ok(None)
    })
}

/// Backwards-compatible single mount: service + tool registration together.
/// New code mounts [`goal_service`] per isolate subtree and
/// [`goal_tool_registration`] once at the root.
pub fn tool_goal() -> Plugin {
    plugin("tool-goal", Inject::from([TOOLS]), |ctx, _: &()| {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let state = Arc::new(GoalState::new());
        {
            let state = state.clone();
            tokio::spawn(drain::drain_loop(state, rx));
        }
        ctx.provide(
            GOAL,
            Goal {
                state,
                handle: GoalUpdateHandle(tx),
                external: Arc::default(),
            },
        )?;
        wire_goal_waterfalls(ctx);
        let tools = ctx.require::<Tools>(TOOLS)?;
        let body: ToolBody = {
            let ctx = ctx.clone();
            std::sync::Arc::new(move |call| {
                let ctx = ctx.clone();
                Box::pin(async move { run_update_goal(&ctx, call).await })
            })
        };
        own_registered(
            ctx,
            vec![tools.register(
                ToolSpec {
                    name: UPDATE_GOAL_TOOL_NAME.into(),
                    description: "Set a goal for a multi-step task, or report progress on the active goal. Call with objective to start or retitle. Then message for progress, completed:true when done, blocked_reason when stuck after 3+ failures.".into(),
                    parameters_json: r#"{"type":"object","properties":{"objective":{"type":"string","description":"Set or replace the goal. Call this when the task is multi-step and should run until complete. Omit for a one-shot question."},"completed":{"type":"boolean","description":"Set to true ONLY when the goal is fully achieved. This ends goal mode. Use together with message to include a completion summary."},"message":{"type":"string"},"blocked_reason":{"type":"string"}}}"#.into(),
                },
                body,
            )?],
        )?;
        Ok(None)
    })
}

/// Per-page listeners. Waterfalls reach every isolate, so each handler acts
/// only for the page it was mounted on. A subagent identity matches neither
/// page, which keeps a child turn from consuming or continuing the user's goal.
fn wire_goal_waterfalls(ctx: &cordis::Context) {
    let ctx_pre = ctx.clone();
    let _ = ctx.on_waterfall(PRE_STEP, move |step: PreStep, args| {
        let next = args.next::<PreStep>().unwrap_or(step);
        // One-shot: the wrong page (or a child) would eat the instruction the
        // user's own next turn on this page should see.
        if next.enter && Sessions::turn_is_this_page(&ctx_pre, &next.identity) {
            inject_goal_instruction(&ctx_pre);
            // 人发了话：空转从头数。
            if let Some(goal) = ctx_pre.get::<Goal>(GOAL) {
                goal.state.fresh_input();
            }
        }
        next
    });
    let ctx_step = ctx.clone();
    let _ = ctx.on_waterfall(STEP_START, move |start: StepStart, args| {
        let mut next = args.next::<StepStart>().unwrap_or(start);
        if !Sessions::turn_is_this_page(&ctx_step, &next.identity) {
            return next;
        }
        let Some(goal) = ctx_step.get::<Goal>(GOAL) else {
            return next;
        };
        if !goal.active() {
            return next;
        }
        let requests = goal.state.count_request();
        if requests.is_multiple_of(CHECKIN_EVERY) {
            next.put(ContextItem::tail(
                ITEM_CHECKIN,
                ORDER_STEP_START_GOAL,
                pace::checkin_reminder(&objective(&goal), requests, goal.elapsed()),
            ));
        }
        next
    });
    let ctx_end = ctx.clone();
    let _ = ctx.on_waterfall(TURN_END, move |end: TurnEnd, args| {
        let mut next = args.next::<TurnEnd>().unwrap_or(end);
        if !Sessions::turn_is_this_page(&ctx_end, &next.identity) {
            return next;
        }
        // The user queued the next message: they steer, not the goal loop.
        if next.queued_followups || next.rounds >= MAX_GOAL_ROUNDS {
            return next;
        }
        let Some(goal) = ctx_end.get::<Goal>(GOAL) else {
            return next;
        };
        // 不设总上限：只在空转或到了用户设的预算时停。
        if !goal.active() || goal.state.stop_if_due() {
            return next;
        }
        // Both endings continue a goal: text without `update_goal(completed)`
        // is stopping short, and a blown step budget still leaves the goal open.
        let body = goal_continuation_directive(&objective(&goal));
        let ctx_win = ctx_end.clone();
        next.keep_working_with(VOTE_CONTINUE, ORDER_TURN_END_GOAL, body, move || {
            if let Some(goal) = ctx_win.get::<Goal>(GOAL) {
                goal.state.nudged();
            }
        });
        next
    });
    let ctx_exec = ctx.clone();
    let _ = ctx.on_waterfall(TOOLS_EXECUTE, move |result: ToolResult, args| {
        let result = args.next::<ToolResult>().unwrap_or(result);
        // `tools/execute` carries no identity. The executing ctx is still set
        // around `finish`, so match the `Goal` arc the call would resolve.
        if !goal_call_is_this_page(&ctx_exec) {
            return result;
        }
        if result.name == UPDATE_GOAL_TOOL_NAME {
            inject_goal_instruction(&ctx_exec);
        }
        if pace::counts_as_work(&result.name) {
            if let Some(goal) = ctx_exec.get::<Goal>(GOAL) {
                goal.state.note_work();
            }
        }
        result
    });
}

/// True when the in-flight tool call resolves to this page's `"goal"`.
///
/// A child isolate does not get its own goal, so its lookup walks up to the
/// page that spawned it. Another tab's service is a different arc.
fn goal_call_is_this_page(page: &cordis::Context) -> bool {
    let Some(exec) = crate::tools::registry::exec_ctx() else {
        return false;
    };
    match (page.get::<Goal>(GOAL), exec.get::<Goal>(GOAL)) {
        (Some(here), Some(there)) => Arc::ptr_eq(&here, &there),
        _ => false,
    }
}

/// `<system-reminder>` body that keeps an active goal going, or `None` when no
/// goal is running — or when it just stopped for stalling / its budget. For the
/// GoalSummary entry (`LoopHandle::continue_goal`), which injects it without a
/// turn end; the `agent/turn-end` handler applies the same checks itself.
pub fn continuation_reminder(ctx: &cordis::Context) -> Option<String> {
    let goal = ctx.get::<Goal>(GOAL)?;
    if !goal.active() || goal.state.stop_if_due() {
        return None;
    }
    goal.state.nudged();
    Some(goal_continuation_directive(&objective(&goal)))
}

fn objective(goal: &Goal) -> String {
    let title = goal.title();
    let objective = title.trim();
    if objective.is_empty() {
        "目标".into()
    } else {
        objective.into()
    }
}

fn inject_goal_instruction(ctx: &cordis::Context) {
    let Some(goal) = ctx.get::<Goal>(GOAL) else {
        return;
    };
    let Some(body) = goal.take_instruction() else {
        return;
    };
    let Some(sessions) = ctx.get::<Sessions>(SESSIONS) else {
        return;
    };
    sessions.append(LogEvent::SystemReminder(format!(
        "<system-reminder>\n{body}\n</system-reminder>"
    )));
}

/// Copied from Grok `UpdateGoalTool::run` (handle → oneshot ack → render).
async fn run_update_goal(ctx: &cordis::Context, call: ToolCall) -> ToolResult {
    let input: UpdateGoalInput = match serde_json::from_str(&call.arguments) {
        Ok(v) => v,
        Err(e) => return tool_result(call, format!("Error: {e}")),
    };
    let Some(goal) = ctx.get::<Goal>(GOAL) else {
        return tool_result(
            call,
            "No active goal to update (GoalUpdateHandle not registered)",
        );
    };
    let fallback_summary = grok_tool::build_summary(&input);
    let (ack_tx, ack_rx) = tokio::sync::oneshot::channel();
    if goal.handle.0.send((input, ack_tx)).is_err() {
        return tool_result(
            call,
            "Goal update channel closed — the session may be shutting down",
        );
    }
    let ack = match ack_rx.await {
        Ok(ack) => ack,
        Err(_) => {
            return tool_result(
                call,
                format!(
                    "Goal-update harness dropped the response channel before producing an \
                     ack. This is a harness-side bug; the goal may not have been updated. \
                     Original intent: {fallback_summary}"
                ),
            );
        }
    };
    match render_ack_into_output(ack) {
        Ok(out) => tool_result(call, serde_json::to_string(&out).unwrap_or(out.summary)),
        Err(e) => tool_result(call, format!("{}: {}", e.kind, e.detail)),
    }
}
