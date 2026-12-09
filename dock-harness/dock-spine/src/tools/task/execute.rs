//! Grok `TaskTool::run`, adapted to dock `ToolCall` / `ChannelBackend`.
//!
//! One spawn tool: the child runs a turn, parks idle, and can be continued
//! with the mailbox tools (`send_message` / `list_agents` /
//! `interrupt_agent`). A finished turn pushes a notice to the parent, so a
//! background spawn never has to be polled.

use serde::Deserialize;

use crate::agent::presets::AgentPresets;
use crate::names::AGENT_PRESETS;
use crate::tools::registry::tool_result;
use dock_base::types::{ToolCall, ToolResult};

use super::backend::SubagentBackend;
use super::format::{
    format_subagent_auto_backgrounded, format_subagent_completed,
    format_subagent_started_background,
};
use super::runner::PARENT_SESSION_ID;
use super::types::{
    is_valid_resume_id, ForkSeed, SubagentOwner, SubagentRequest, SubagentRuntimeOverrides,
    SubagentValidateTypeOutcome, SELF_AGENT,
};
use super::{current_depth, Subagents, MAX_SUBAGENT_DEPTH};
use crate::session::lineage::Seed;

const TASK_PARAMS: &str = r#"{"type":"object","properties":{"prompt":{"type":"string","description":"Complete standalone task. With context empty the child does not see this conversation."},"description":{"type":"string","description":"3-5 word label."},"subagent_type":{"type":"string","description":"Role id, or self to branch yourself (same prompt, tools and model); the enum is the callable set."},"context":{"type":"string","enum":["fork","empty"],"description":"fork = the child starts with this whole conversation so far (cheap: it shares your prompt cache); empty = it starts blank with only the prompt. Default: fork for self, empty for a role. A role with fork keeps your prompt and tools and works under that role on top."},"promote":{"type":"string","description":"An idle or finished agent_id you spawned: turn it into an independent session on its own page instead (asks the user first). prompt and description may be empty strings; other fields are ignored."},"detach":{"type":"boolean","description":"self only: split off an independent session on its own page instead of a subagent. It does not report back; the user takes it over. Asks the user first."},"run_in_background":{"type":"boolean","description":"Default true: returns an agent_id now and notifies you when the turn ends. false only when the next action needs the result."},"resume_from":{"type":"string","description":"A disposed agent_id: continue its transcript with this prompt."},"reload_roster":{"type":"boolean","description":"Re-read agents/*.yml and return the live role ids, without spawning (omit the spawn fields). Use after writing a new agents/<id>.yml."},"team":{"type":"string","description":"Optional team name. Children you spawn into the same team can send_message each other directly (and see each other in list_agents); without it they only talk to you."}},"required":["prompt","description"]}"#;

const TASK_DESC: &str = "Delegate work to a role from this mode's agents/ roster. \
The child has its own context and a durable agent_id and stays idle between turns, so a \
delegation is a conversation, not a one-shot handoff. Subagents are not jobs: kill_task \
does not see them. A background child's turn end reaches you as a notification; never poll.\n\
Talk to a child with send_message (a running child reads it next step; an idle one starts a \
turn), list_agents for state, interrupt_agent to stop its turn. The child replies with \
send_message, or its final text is forwarded. Children spawned with the same team can message \
each other directly; you still get each one's turn-end notice. After writing a new Agent mode directory, apply \
it with /preset before spawning its roles; reload_roster does not switch modes. Nesting depth is capped by the mode (subagents.max_depth, default 1).";

pub(super) fn spec() -> dock_base::types::ToolSpec {
    dock_base::types::ToolSpec {
        name: "task".into(),
        description: TASK_DESC.into(),
        parameters_json: TASK_PARAMS.into(),
    }
}

/// `team` 名字的上限（它会进 `list_agents` 和落盘抬头）。
const MAX_TEAM_CHARS: usize = 40;

fn default_true() -> bool {
    true
}

#[derive(Debug, Deserialize)]
struct TaskToolInput {
    #[serde(default)]
    prompt: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    subagent_type: String,
    #[serde(default = "default_true")]
    run_in_background: bool,
    #[serde(default)]
    resume_from: Option<String>,
    #[serde(default)]
    reload_roster: bool,
    /// Accepted but not advertised: a server-side id override.
    #[serde(default)]
    task_id: Option<String>,
    /// 同组的孩子之间能直接 `send_message`。
    #[serde(default)]
    team: Option<String>,
    /// `fork` / `empty`（docs/SUBAGENT-FORK.md 第 2 节）。不写：`self` 是 fork，角色是 empty。
    #[serde(default)]
    context: Option<String>,
    /// 分成独立会话（docs/SUBAGENT-FORK.md 第 3 节）：平级的新会话，不交回；要用户确认。
    #[serde(default)]
    detach: bool,
    /// 把这个停下的子代理转成独立会话（升格）；要用户确认。
    #[serde(default)]
    promote: Option<String>,
}

pub(super) async fn run_task(ctx: &cordis::Context, sub: &Subagents, call: ToolCall) -> ToolResult {
    let input: TaskToolInput = match serde_json::from_str(&call.arguments) {
        Ok(v) => v,
        Err(e) => return tool_result(call, format!("Error: invalid task arguments: {e}")),
    };
    // 预设按页：工具体捕获的是根 ctx，名册 / 默认角色要看**发起调用的那一页**
    // （`exec_ctx`）的预设，否则第 2 页会拿第 1 页的角色表派活。
    let caller = crate::tools::registry::exec_ctx().unwrap_or_else(|| ctx.clone());
    if input.reload_roster {
        let Some(presets) = caller.get::<AgentPresets>(AGENT_PRESETS) else {
            return tool_result(call, "Error: agentPresets is not mounted");
        };
        return tool_result(call, presets.reload_roster_report());
    }
    if let Some(agent_id) = input
        .promote
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return promote(&caller, call, agent_id).await;
    }
    if input.prompt.trim().is_empty() {
        return tool_result(call, "Error: prompt is required");
    }
    let description = {
        let t = input.description.trim();
        if t.is_empty() {
            return tool_result(call, "Error: description is required");
        }
        t.to_string()
    };

    let subagent_type = {
        let t = input.subagent_type.trim();
        if !t.is_empty() {
            t.to_string()
        } else {
            default_type(&caller)
        }
    };
    if subagent_type.is_empty() {
        let (agents, presets_root) = caller
            .get::<AgentPresets>(AGENT_PRESETS)
            .map(|p| (p.workspace_agents_dir(), p.workspace_presets_dir()))
            .unwrap_or_else(|| (".dock/presets/<mode>/agents".into(), ".dock/presets".into()));
        return tool_result(
            call,
            format!(
                "Error: this Agent mode has no subagents. Add agents/<type>.yml under {agents} (not ~/.dock unless the user asked to save globally). To add a new Agent mode, follow references/presets.md of the dock-harness skill (confirm the draft with the user, then write {presets_root}/<id>/agent.yml, id [a-z0-9][a-z0-9-]*), then /preset apply that id."
            ),
        );
    }

    // 出生方式（docs/SUBAGENT-FORK.md 第 2 节）：`self` 沿用自己，默认带上整段对话；
    // 角色默认空白起步（照旧派发），写了 `context: fork` 就是预设叠加。
    let is_self = subagent_type == SELF_AGENT;
    let context = match input.context.as_deref().map(str::trim) {
        None | Some("") => {
            if is_self {
                Seed::Fork
            } else {
                Seed::Empty
            }
        }
        Some("fork") => Seed::Fork,
        Some("empty") => Seed::Empty,
        Some(other) => {
            return tool_result(
                call,
                format!("Error: context 只能是 fork 或 empty，收到 {other:?}"),
            );
        }
    };

    let depth = current_depth();
    // 嵌套深度跟发起调用的那一页的预设走（`subagents.max_depth`，子代理继承所属预设的）。
    let max_depth = caller
        .get::<AgentPresets>(AGENT_PRESETS)
        .map_or(MAX_SUBAGENT_DEPTH, |p| {
            p.current().subagent_policy().max_depth()
        });
    if depth >= max_depth {
        return tool_result(
            call,
            format!(
                "Subagent depth limit exceeded (current depth: {depth}, max: {max_depth}). \
                 Cannot spawn further nested subagents."
            ),
        );
    }

    let resume_from = input.resume_from.and_then(|s| {
        let trimmed = s.trim();
        is_valid_resume_id(trimmed).then(|| trimmed.to_string())
    });
    if let Some(ref src) = resume_from {
        if let Some(snap) = sub.snapshot(src) {
            if !snap.done {
                return tool_result(
                    call,
                    format!(
                        "subagent {src} has not been disposed; resume_from is for a disposed agent_id. \
                         Continue it with send_message."
                    ),
                );
            }
        }
    }

    // 用父会话的请求头出生（`self`，或角色 + fork）：派活这一刻拍下来，后台排队稍后才跑也不变。
    let fork = if is_self || context == Seed::Fork {
        if resume_from.is_some() {
            return tool_result(
                call,
                "Error: resume_from 接的是那个子代理自己的对话，不能和 self / context: fork 一起用",
            );
        }
        let head = caller
            .get::<crate::session::log::Sessions>(crate::names::SESSIONS)
            .and_then(|s| s.fork_head());
        let Some(head) = head else {
            return tool_result(
                call,
                "Error: 这个会话还没有发出过请求，没有可以分叉的上下文；换一个角色并用 context: empty",
            );
        };
        Some(ForkSeed {
            system: head.system,
            tools: head.tools,
            history: if context == Seed::Fork {
                head.history
            } else {
                Vec::new()
            },
            context,
            self_identity: is_self,
        })
    } else {
        None
    };

    if input.detach {
        return detach(&caller, call, fork, is_self, &description, &input.prompt).await;
    }

    let team = match input.team.as_deref().map(str::trim) {
        None | Some("") => None,
        Some(t) if t.chars().count() > MAX_TEAM_CHARS => {
            return tool_result(call, format!("Error: team 名字最长 {MAX_TEAM_CHARS} 个字"));
        }
        Some(t) => Some(t.to_string()),
    };
    // 预设里声明了这个角色在哪一组：自动入组；传了别的组就拒（系统提示里讲给它的是
    // 声明的那一组，跑在另一组会对不上）。没声明的角色照旧只认参数。
    let declared = caller
        .get::<AgentPresets>(AGENT_PRESETS)
        .and_then(|p| p.declared_team(&subagent_type));
    let team = match (declared, team) {
        (Some(d), Some(t)) if d != t => {
            return tool_result(
                call,
                format!(
                    "Error: {subagent_type} 在预设里属于组「{d}」，不能派进「{t}」；省掉 team 就会自动进「{d}」"
                ),
            );
        }
        (Some(d), _) => Some(d),
        (None, t) => t,
    };

    spawn_child(
        sub,
        call,
        &caller,
        input.prompt,
        description,
        subagent_type,
        input.run_in_background,
        resume_from,
        input.task_id,
        team,
        fork,
    )
    .await
}

/// 发起这次 `task` 调用的会话身份。
///
/// 工具体是全局注册一次、捕获根 ctx 的，所以要问**执行期** ctx
/// （`tools::exec_ctx`，`Tools::execute_on` 用 task-local 递下来的那个）。
/// 只认主线身份：分页是并列主线（`main#2`…），各自记账；子代理再 spawn 的
/// 孙代理照旧挂在 `main` 上，不动既有的取消语义。
fn caller_session_id() -> String {
    crate::tools::registry::exec_ctx()
        .and_then(|c| c.get::<crate::session::log::Sessions>(crate::names::SESSIONS))
        .map(|s| s.identity().to_string())
        .filter(|id| crate::session::log::is_main_identity(id))
        .unwrap_or_else(|| PARENT_SESSION_ID.to_string())
}

#[allow(clippy::too_many_arguments)]
// 参数天然多，抽结构体只是把参数搬个家，留给需要时再拆
async fn spawn_child(
    sub: &Subagents,
    call: ToolCall,
    caller_ctx: &cordis::Context,
    prompt: String,
    description: String,
    subagent_type: String,
    run_in_background: bool,
    resume_from: Option<String>,
    task_id: Option<String>,
    team: Option<String>,
    fork: Option<ForkSeed>,
) -> ToolResult {
    let parent_session_id = caller_session_id();
    // `self` 不在名册上：它就是发起调用的这一页自己。
    let outcome = if subagent_type == SELF_AGENT {
        SubagentValidateTypeOutcome::Ok
    } else {
        sub.backend()
            .validate_type(&subagent_type, &parent_session_id, caller_ctx)
            .await
    };
    match outcome {
        SubagentValidateTypeOutcome::Ok => {}
        SubagentValidateTypeOutcome::Unknown { available } => {
            let suffix = if available.is_empty() {
                String::new()
            } else {
                format!(". Available types: {}", available.join(", "))
            };
            return tool_result(
                call,
                format!("Unknown subagent type: {}{suffix}", subagent_type),
            );
        }
        SubagentValidateTypeOutcome::ValidationUnavailable => {
            return tool_result(
                call,
                format!(
                    "Cannot validate subagent type '{}': the subagent coordinator is \
                     unreachable. Retry shortly or notify ops.",
                    subagent_type
                ),
            );
        }
    }

    let id = task_id
        .filter(|s| super::types::is_not_sentinel(s))
        .unwrap_or_else(|| uuid::Uuid::now_v7().to_string());
    // `exec_ctx` is the calling page (or the child, for a grandchild). The
    // runner was built on the root and would otherwise isolate from page 1.
    if let Some(parent) = crate::tools::registry::exec_ctx() {
        sub.note_spawn_parent(&id, parent);
    }
    sub.remember(
        &id,
        description.clone(),
        subagent_type.clone(),
        SubagentOwner::Task,
        &parent_session_id,
        super::keep_alive_of(caller_ctx, &subagent_type),
    );
    sub.note_spawn_call(&id, &call.id);
    if team.is_some() {
        sub.store.set_team(&id, team);
    }

    let request = SubagentRequest {
        id: id.clone(),
        prompt,
        description: description.clone(),
        subagent_type: subagent_type.clone(),
        parent_session_id,
        resume_from,
        runtime_overrides: SubagentRuntimeOverrides::default(),
        run_in_background,
        surface_completion: true,
        await_to_completion: false,
        owner: SubagentOwner::Task,
        cancel_token: tokio_util::sync::CancellationToken::new(),
        revive: false,
        fork,
    };

    if run_in_background {
        let bg_backend = sub.backend().clone();
        let bg_id = id.clone();
        let bg_type = subagent_type.clone();
        tokio::spawn(async move {
            match bg_backend.spawn(request).await {
                Err(e) => {
                    tracing::error!(
                        subagent_id = %bg_id,
                        subagent_type = %bg_type,
                        "background spawn transport error: {e:#}",
                    );
                }
                Ok(r) if !r.success => {
                    tracing::error!(
                        subagent_id = %bg_id,
                        subagent_type = %bg_type,
                        error = ?r.error,
                        "background spawn rejected by coordinator",
                    );
                }
                Ok(_) => {}
            }
        });
        return tool_result(
            call,
            format_subagent_started_background(&id, &subagent_type, &description),
        );
    }

    let result = match sub.backend().spawn(request).await {
        Ok(r) => r,
        Err(e) => return tool_result(call, format!("{e}")),
    };

    if result.backgrounded {
        return tool_result(
            call,
            format_subagent_auto_backgrounded(&id, &subagent_type, &description),
        );
    }

    // The parent has the result in hand, so drop the queued turn-end notice
    // the child pushed when this turn finished.
    sub.consume_completion(&id);
    // 结果作为这次 `task` 的工具结果并进发起调用的那一页：记一笔回流。
    if let Some(sessions) = caller_ctx.get::<crate::session::log::Sessions>(crate::names::SESSIONS)
    {
        sub.record_result_merge(&id, &sessions);
    }

    if result.success {
        let body = format_subagent_completed(
            &result.output,
            &result.subagent_id,
            &subagent_type,
            result.tool_calls,
            result.turns,
            result.duration_ms,
        );
        tool_result(call, body)
    } else {
        tool_result(
            call,
            result
                .error
                .unwrap_or_else(|| "Unknown subagent error".to_string()),
        )
    }
}

/// `promote: <agent_id>`：模型提议把一个子代理转成独立会话，先让用户点头（过权限门）。
async fn promote(caller: &cordis::Context, call: ToolCall, agent_id: &str) -> ToolResult {
    let Some(perms) =
        caller.get::<crate::host::permissions::Permissions>(crate::names::PERMISSIONS)
    else {
        return tool_result(call, "Error: 没有权限门，转成独立会话要用户确认");
    };
    let summary = format!("把子代理 {agent_id} 转成独立会话");
    if !perms.request_strict("task", &summary, None).await {
        return tool_result(
            call,
            "The user declined to turn that subagent into an independent session.",
        );
    }
    match super::detach::promote(caller, agent_id).await {
        Ok(page) => {
            let id = page
                .get::<crate::session::log::Sessions>(crate::names::SESSIONS)
                .map(|s| s.live_session_id())
                .unwrap_or_default();
            tool_result(
                call,
                format!(
                    "Subagent {agent_id} is now independent session {id}. It no longer reports back; the user follows up there."
                ),
            )
        }
        Err(e) => tool_result(call, format!("Error: {e}")),
    }
}

/// `detach: true`：先让用户点头（过权限门，自动批准不算数），再分出独立会话。
async fn detach(
    caller: &cordis::Context,
    call: ToolCall,
    fork: Option<ForkSeed>,
    is_self: bool,
    description: &str,
    prompt: &str,
) -> ToolResult {
    if !is_self {
        return tool_result(
            call,
            "Error: 独立会话只能分出自己（subagent_type: self）：角色是子代理定义，不是一份完整的预设",
        );
    }
    let Some(seed) = fork else {
        return tool_result(call, "Error: 没有可以分叉的请求头");
    };
    let Some(perms) =
        caller.get::<crate::host::permissions::Permissions>(crate::names::PERMISSIONS)
    else {
        return tool_result(call, "Error: 没有权限门，分独立会话要用户确认");
    };
    let summary = format!("分出一个独立会话：{description}");
    if !perms.request_strict("task", &summary, None).await {
        return tool_result(
            call,
            "The user declined to split off an independent session.",
        );
    }
    match super::detach::spawn_independent(
        caller,
        seed,
        description,
        prompt,
        Some(call.id.clone()),
    )
    .await
    {
        Ok(id) => tool_result(
            call,
            format!(
                "Started independent session {id} (\"{description}\"). It runs on its own page and does not report back; the user follows up there."
            ),
        ),
        Err(e) => tool_result(call, format!("Error: {e}")),
    }
}

fn default_type(ctx: &cordis::Context) -> String {
    let Some(presets) = ctx.get::<AgentPresets>(AGENT_PRESETS) else {
        return String::new();
    };
    let roster = presets.current_roster();
    if roster.contains_key("general-purpose") {
        return "general-purpose".into();
    }
    roster.keys().next().cloned().unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::names::SESSIONS;
    use crate::session::log::Sessions;
    use crate::tools::registry::{ToolBody, Tools};
    use dock_base::types::ToolSpec;
    use std::sync::{Arc, Mutex};

    fn spec() -> ToolSpec {
        ToolSpec {
            name: "probe-caller".into(),
            description: "test".into(),
            parameters_json: "{}".into(),
        }
    }

    /// 子代理的 spawn 要绑到**发起调用的那一页**上，而不是写死 `main`。
    /// 工具体捕获的是根 ctx，身份只能从执行期 ctx 拿（`Tools::execute_on` 的
    /// task-local）—— 这条测的就是那条通路。
    #[tokio::test]
    async fn spawns_bind_to_the_calling_page() {
        let root = cordis::Context::new();
        let tools = Tools::echo(root.clone());
        let seen = Arc::new(Mutex::new(Vec::<String>::new()));
        let body: ToolBody = {
            let seen = seen.clone();
            Arc::new(move |call| {
                let seen = seen.clone();
                Box::pin(async move {
                    seen.lock().unwrap().push(caller_session_id());
                    crate::tools::registry::tool_result(call, "ok")
                })
            })
        };
        let _hold = tools.register(spec(), body).unwrap();
        let call = || ToolCall {
            id: "1".into(),
            name: "probe-caller".into(),
            arguments: "{}".into(),
        };

        // 第 2 页：身份 main#2，spawn 该记在它自己名下。
        let tab = root.isolate("sessions");
        let _tab_sessions = tab
            .provide(SESSIONS, Sessions::tab(tab.clone(), 2))
            .unwrap();
        tools.execute_on(&tab, call()).await;

        // 子代理（child-…）不是主线：孙代理照旧挂在 main 上，语义不动。
        let child = root.isolate("sessions");
        let _child_sessions = child
            .provide(SESSIONS, Sessions::isolated_as(child.clone(), "child-7"))
            .unwrap();
        tools.execute_on(&child, call()).await;

        // 没有会话时退回 main。
        tools.execute_on(&root, call()).await;

        assert_eq!(
            seen.lock().unwrap().as_slice(),
            ["main#2", PARENT_SESSION_ID, PARENT_SESSION_ID]
        );
    }
}
