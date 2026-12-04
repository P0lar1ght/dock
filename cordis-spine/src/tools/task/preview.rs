//! 子代理第一次采样长什么样（预设编辑器的「首次采样上下文」）：按 `task` 派它时的
//! 那套搭一个孩子——角色预设（[`super::runner::role_preset`]）、组员的那一档能力、
//! 「做完要回报」那句——再走 [`crate::agent::runtime::preview_first_request`]。不登记、
//! 不起跑、不落盘。

use cordis::Context;

use super::runner::{child_prompt, role_ceiling, role_preset};
use super::{current_depth, DEPTH};
use crate::agent::presets::AgentPresets;
use crate::agent::runtime::{preview_first_request, FirstRequest};
use crate::names::{AGENT_PRESETS, CAPABILITY, SESSIONS};
use crate::session::log::Sessions;

/// 预览时孩子的身份（真孩子是 `agent-<随机>`）。只在这一次预览里用。
const PREVIEW_AGENT_ID: &str = "agent-preview";
/// 预览时 `[角色] 描述` 那一行的描述。
const PREVIEW_DESCRIPTION: &str = "预览";

/// `page` 上的预设派 `role` 去做 `prompt` 时，它第一次采样的请求。`page` 同
/// [`preview_first_request`]：一张临时页。
pub fn preview_role_request(
    page: &Context,
    role: &str,
    prompt: &str,
) -> Result<FirstRequest, String> {
    let presets = page
        .get::<AgentPresets>(AGENT_PRESETS)
        .ok_or_else(|| "预设服务没有挂载".to_string())?;
    let def = presets
        .current()
        .agents
        .get(role)
        .cloned()
        .ok_or_else(|| format!("这个预设没有子代理 {role}"))?;
    let preset = role_preset(&def, role, Some(&presets));
    // 组员挂着它自己那一档（见 runner）；不在组里的孩子不挂。
    let team_mode = presets.declared_team(role).map(|_| role_ceiling(&preset));
    let mut child = page.isolate("sessions").isolate("agentPresets");
    if team_mode.is_some() {
        child = child.isolate(CAPABILITY);
    }
    let parent = page.get::<Sessions>(SESSIONS);
    let parent_id = parent
        .as_ref()
        .map(|s| s.identity().to_string())
        .unwrap_or_default();
    let sessions = Sessions::isolated_as(child.clone(), PREVIEW_AGENT_ID);
    if let Some(parent) = &parent {
        if let Some(space) = parent.pinned_space() {
            sessions.pin_space(space);
        }
        if let Some(cwd) = parent.workspace_cwd() {
            sessions.pin_workspace_cwd(cwd);
        }
    }
    let order = presets.universal_tools();
    let mut hold = Vec::new();
    let provide = || -> Result<(), String> {
        hold.push(
            child
                .provide(SESSIONS, sessions)
                .map_err(|e| e.to_string())?,
        );
        if let Some(mode) = team_mode {
            hold.push(child.provide(CAPABILITY, mode).map_err(|e| e.to_string())?);
        }
        hold.push(
            child
                .provide(
                    AGENT_PRESETS,
                    AgentPresets::overlay_with_order(preset, order),
                )
                .map_err(|e| e.to_string())?,
        );
        Ok(())
    };
    let provided = provide();
    let out = provided.and_then(|()| {
        let mut text = child_prompt(role, PREVIEW_DESCRIPTION, prompt);
        if child
            .get::<AgentPresets>(AGENT_PRESETS)
            .is_some_and(|p| p.allows(super::control::SEND_TOOL_NAME))
        {
            super::format::append_reply_instruction(&mut text, &parent_id);
        }
        DEPTH
            .sync_scope(current_depth() + 1, || preview_first_request(&child, &text))
            .map_err(|e| e.to_string())
    });
    for d in hold {
        d.dispose_sync();
    }
    out
}
