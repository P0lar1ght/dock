use cordis::{Context, Fiber, Result};

use crate::agent::agents::agents;
use crate::agent::loop_plugin::agent_loop;
use crate::agent::presets::agent_presets;
use crate::agent::turn::turn;
use crate::auth::{auth_commands, auth_manager, chatgpt_auth, grok_auth};
use crate::host::approval::approval_judge;
use crate::host::hooks_bridge::{hooks_bridge, hooks_command};
use crate::host::mcp_app_context::mcp_app_context;
use crate::host::mcp_app_views::mcp_app_views;
use crate::host::permissions::permissions;
use crate::host::plugin_settings::plugin_settings;
use crate::host::sandbox::sandbox;
use crate::host::settings::settings;
use crate::host::settings_commands::settings_commands;
use crate::host::slash::slash;
use crate::host::status_items::status_items;
use crate::host::tool_views::tool_views;
use crate::host::tui_slots::tui_slots;
use crate::host::turn_cards::turn_cards;
use crate::host::turn_changes::turn_changes;
use crate::host::user_edits::user_edits;
use crate::llm::compact::{compact, compact_command};
use crate::llm::sampler::{llm, LlmConfig, LlmMode};
use crate::names::DYNAMIC_CORDIS_RUNNER;
use crate::prompt::assemble::system_prompt;
use crate::prompt::context_book::context;
use crate::session::commands::session_commands;
use crate::session::log::sessions;
use crate::session::roster::roster;
use crate::tools::ask_user::tool_ask_user;
use crate::tools::browser::tool_browser;
use crate::tools::canvas::tool_canvas;
use crate::tools::computer::tool_computer;
use crate::tools::cron::cron;
use crate::tools::dynamic_runner::{dynamic_runner, DynamicRunner};
use crate::tools::goal::{goal_command, goal_service, goal_tool_registration};
use crate::tools::jobs::{job_notify, jobs, tool_jobs};
use crate::tools::lsp::tool_lsp;
use crate::tools::mcp::mcp_client;
use crate::tools::memory::tool_memory;
use crate::tools::monitor::tool_monitor;
use crate::tools::registry::{tools, workspace_tools};
use crate::tools::sched::{loop_command, tool_scheduler};
use crate::tools::skills::{skills, tool_skills};
use crate::tools::task::{tool_task, TaskConfig};
use crate::tools::todo_write::{todo_service, todo_tool_registration};
use crate::tools::tool_cordis::tool_cordis;
use crate::tools::web_fetch::{tool_web, web_fetch_params};
use crate::tools::workflow::{tool_workflow, workflow_command};

/// Sessions / context / systemPrompt / agents. No `llm` or `tools` — the harness mounts those.
pub async fn install_core(ctx: &Context) -> Result<()> {
    let fibers = [
        ctx.plugin(sessions(), ())?,
        ctx.plugin(context(), ())?,
        // 只读视图（`host.view`）。各视图按页 live-lookup 自己的服务，挂在最前不依赖谁。
        ctx.plugin(crate::host::views::views(), ())?,
        ctx.plugin(system_prompt(), ())?,
        ctx.plugin(agents(), ())?,
        // Rhai 宿主的扩展点（spine 之外的 crate 往插件的 `host` 上加函数）。
        ctx.plugin(crate::tools::dynamic_runner::extend::rhai_extensions(), ())?,
    ];
    for fiber in fibers {
        fiber.wait().await?;
    }
    Ok(())
}

/// Core + echo `"tools"`. No `llm` — the harness mounts that plugin.
pub async fn install_without_llm(ctx: &Context) -> Result<()> {
    install_core(ctx).await?;
    // 测试树的占位基座（产品的基座是自带插件 `system-prompt` 给的）。
    ctx.plugin(crate::prompt::assemble::fake_base(), ())?
        .wait()
        .await?;
    ctx.plugin(tools(), ())?.wait().await?;
    Ok(())
}

async fn mount_five(ctx: &Context, llm_cfg: LlmConfig) -> Result<()> {
    install_without_llm(ctx).await?;
    ctx.plugin(llm(), llm_cfg)?.wait().await?;
    Ok(())
}

/// Mount the five fake services and wait until they have provided.
/// The loop is not included so it can be swapped.
pub async fn install_fakes(ctx: &Context) -> Result<()> {
    mount_five(ctx, LlmConfig::default()).await
}

/// DSH spine-demo style bundle: fakes + the default loop.
pub async fn install_spine(ctx: &Context) -> Result<Fiber> {
    install_fakes(ctx).await?;
    let fiber = ctx.plugin(agent_loop(), ())?;
    fiber.wait().await?;
    Ok(fiber)
}

/// Foundation harness: stub `llm` (no tools) + the five seams + loop.
/// Swap `"tools"` later; do not fork the loop.
pub async fn install_foundation(ctx: &Context) -> Result<Fiber> {
    mount_five(
        ctx,
        LlmConfig {
            mode: LlmMode::Text,
            ..LlmConfig::default()
        },
    )
    .await?;
    let fiber = ctx.plugin(agent_loop(), ())?;
    fiber.wait().await?;
    Ok(fiber)
}

/// 离线的一棵树，给 `dock check` 这类一次性检查用：真实的工具表、预设、技能、工作流、
/// 插件宿主都在，但**不碰外部**——不连 MCP、不拉浏览器 / 桌面控制、不装磁盘插件、
/// 不起定时任务（`"cron"` 是内存里的一份）、不跑 hooks，模型是不出网的假模型。
/// 工具名单因此少了 MCP 的、桌面控制的（它们本来就不进预设的允许名单）。
pub async fn install_offline(ctx: &Context) -> Result<()> {
    install_core(ctx).await?;
    ctx.plugin(settings(), ())?.wait().await?;
    ctx.plugin(turn(), ())?.wait().await?;
    ctx.plugin(permissions(), ())?.wait().await?;
    ctx.plugin(roster(), ())?.wait().await?;
    ctx.plugin(jobs(), ())?.wait().await?;
    ctx.plugin(slash(), ())?.wait().await?;
    ctx.provide(crate::names::CRON, crate::tools::cron::Cron::new())?;
    ctx.plugin(skills(), ())?.wait().await?;
    ctx.plugin(tui_slots(), ())?.wait().await?;
    ctx.plugin(status_items(), ())?.wait().await?;
    ctx.plugin(tool_views(), ())?.wait().await?;
    ctx.plugin(turn_cards(), ())?.wait().await?;
    ctx.plugin(plugin_settings(), ())?.wait().await?;
    ctx.plugin(agent_presets(), ())?.wait().await?;
    ctx.plugin(workspace_tools(), ())?.wait().await?;
    ctx.plugin(tool_web(), web_fetch_params())?.wait().await?;
    ctx.plugin(todo_service(), ())?.wait().await?;
    ctx.plugin(todo_tool_registration(), ())?.wait().await?;
    ctx.plugin(tool_ask_user(), ())?.wait().await?;
    ctx.plugin(tool_jobs(), ())?.wait().await?;
    ctx.plugin(tool_scheduler(), ())?.wait().await?;
    ctx.plugin(tool_task(), TaskConfig::default())?
        .wait()
        .await?;
    ctx.plugin(tool_memory(), ())?.wait().await?;
    ctx.plugin(tool_monitor(), ())?.wait().await?;
    ctx.plugin(crate::tools::project_task::tool_project_task(), ())?
        .wait()
        .await?;
    ctx.plugin(goal_service(), ())?.wait().await?;
    ctx.plugin(goal_tool_registration(), ())?.wait().await?;
    ctx.plugin(crate::session::page::page_service(), ())?
        .wait()
        .await?;
    ctx.plugin(tool_canvas(), ())?.wait().await?;
    ctx.plugin(tool_lsp(), ())?.wait().await?;
    ctx.plugin(tool_skills(), ())?.wait().await?;
    ctx.plugin(tool_workflow(), ())?.wait().await?;
    ctx.plugin(dynamic_runner(), ())?.wait().await?;
    ctx.plugin(tool_cordis(), ())?.wait().await?;
    ctx.plugin(llm(), LlmConfig::default())?.wait().await?;
    Ok(())
}

/// 装上 harness 的策略：自带的策略插件（系统提示、规约、记忆、目录、名册、循环守卫、
/// 工作区，docs/HARNESS-POLICY.md）。没挂插件运行器就先挂上。[`install_app`] 自己会装；
/// 别的树（测试、精简的 harness）要产品同款的行为就调它。
pub async fn install_policies(ctx: &Context) -> Result<()> {
    if ctx.get::<DynamicRunner>(DYNAMIC_CORDIS_RUNNER).is_none() {
        ctx.plugin(dynamic_runner(), ())?.wait().await?;
    }
    if let Some(runner) = ctx.get::<DynamicRunner>(DYNAMIC_CORDIS_RUNNER) {
        runner.boot_bundled().await;
    }
    Ok(())
}

/// App bundle: workspace tools + capability plugins that `register` into `"tools"`.
/// Settings + cron are live-looked-up; the loop is not included so the harness can swap it.
pub async fn install_app(ctx: &Context) -> Result<()> {
    // 工具落盘副本（`use_tool` / `grep` 的溢出、超预算 bash 的完整输出）没有
    // 自然的删除时机：写它们的那一轮结束后没人再负责。只在启动扫一次——此刻
    // 本进程一个文件都还没写，删不到正在用的；会话中途跑才有那个风险。
    tokio::task::spawn_blocking(dock_base::tool_output::gc_spill_dir);
    install_core(ctx).await?;
    ctx.plugin(settings(), ())?.wait().await?;
    // 鉴权服务 + 订阅通道的 provider（ChatGPT、Grok）+ `/auth` 命令组。
    ctx.plugin(auth_manager(), ())?.wait().await?;
    ctx.plugin(chatgpt_auth(), ())?.wait().await?;
    ctx.plugin(grok_auth(), ())?.wait().await?;
    ctx.plugin(turn(), ())?.wait().await?;
    ctx.plugin(permissions(), ())?.wait().await?;
    // 智能授权的判断模型（权限门 live-lookup；没挂时拿不准的一律问人）。
    ctx.plugin(approval_judge(), ())?.wait().await?;
    ctx.plugin(cron(), ())?.wait().await?;
    ctx.plugin(roster(), ())?.wait().await?;
    ctx.plugin(jobs(), ())?.wait().await?;
    ctx.plugin(slash(), ())?.wait().await?;
    // `/auth` 登记进 `"slash"`——要等 slash 服务在（它 inject 了 slash）。
    ctx.plugin(auth_commands(), ())?.wait().await?;
    // 人用的斜杠命令跟着各自的功能登记进 `"slash"`；命令体在调用页上 live-lookup，
    // 所以这里不必等功能服务先挂好。
    ctx.plugin(session_commands(), ())?.wait().await?;
    ctx.plugin(settings_commands(), ())?.wait().await?;
    // 命令沙箱：按 `[sandbox] enabled` 给第 1 页播种开关，挂 `/sandbox`。
    ctx.plugin(sandbox(), ())?.wait().await?;
    ctx.plugin(skills(), ())?.wait().await?;
    // 用户在文件面板里改的文件：下一步提醒 agent（网关写盘后记一条）。
    ctx.plugin(user_edits(), ())?.wait().await?;
    // 每轮改了哪些文件（编辑工具前存原文）：对话流里的改动卡、审查、撤销。
    ctx.plugin(turn_changes(), ())?.wait().await?;
    // 审计（默认关）：开了的页记工具调用、命令和出网，命令的出网走出口代理。
    ctx.plugin(crate::host::audit::audit(), ())?.wait().await?;
    // MCP App 界面交来的状态（网关 `mcp/app/context`）：下一步提醒 agent。
    ctx.plugin(mcp_app_context(), ())?.wait().await?;
    // MCP App 界面自己的工具（网关 `mcp/app/view/expose`）：界面开着时经 use_tool 交给模型。
    ctx.plugin(mcp_app_views(), ())?.wait().await?;
    ctx.plugin(tui_slots(), ())?.wait().await?;
    ctx.plugin(status_items(), ())?.wait().await?;
    ctx.plugin(tool_views(), ())?.wait().await?;
    ctx.plugin(turn_cards(), ())?.wait().await?;
    // Claude Code / Codex 格式的 command hook（没有配置就什么都不做）。
    ctx.plugin(hooks_bridge(), ())?.wait().await?;
    ctx.plugin(hooks_command(), ())?.wait().await?;
    ctx.plugin(plugin_settings(), ())?.wait().await?;
    ctx.plugin(agent_presets(), ())?.wait().await?;
    ctx.plugin(workspace_tools(), ())?.wait().await?;
    ctx.plugin(tool_web(), web_fetch_params())?.wait().await?;
    // 根会话的 todos 服务（`TODOS` 按页隔离：分页各自挂 todo_service）。
    ctx.plugin(todo_service(), ())?.wait().await?;
    // todo_write 工具只在全局工具表注册一份，靠执行期 ctx 派发到调用页。
    ctx.plugin(todo_tool_registration(), ())?.wait().await?;
    ctx.plugin(tool_ask_user(), ())?.wait().await?;
    ctx.plugin(tool_jobs(), ())?.wait().await?;
    // 后台任务跑完：通知进起它的那一页的信箱，闲着就叫醒那一页（复用子代理信箱）。
    ctx.plugin(job_notify(), ())?.wait().await?;
    ctx.plugin(tool_scheduler(), ())?.wait().await?;
    ctx.plugin(loop_command(), ())?.wait().await?;
    ctx.plugin(tool_task(), TaskConfig::default())?
        .wait()
        .await?;
    ctx.plugin(tool_memory(), ())?.wait().await?;
    ctx.plugin(tool_monitor(), ())?.wait().await?;
    // 在别的项目里开会话跑任务，结果回派活的那一页（日常聊天驱动项目）。
    ctx.plugin(crate::tools::project_task::tool_project_task(), ())?
        .wait()
        .await?;
    // 根会话的 goal 服务（`GOAL` 按页隔离：分页各自挂 goal_service）。
    ctx.plugin(goal_service(), ())?.wait().await?;
    // update_goal 工具只在全局工具表注册一份，靠执行期 ctx 派发到调用页。
    ctx.plugin(goal_tool_registration(), ())?.wait().await?;
    ctx.plugin(goal_command(), ())?.wait().await?;
    // 根会话的 `"page"`（分页各自挂一份）：子代理经它找回所在那一页。
    ctx.plugin(crate::session::page::page_service(), ())?
        .wait()
        .await?;
    // 画布：模型写 HTML，桌面端在会话旁渲染；落在会话目录 `canvas/` 下。
    ctx.plugin(tool_canvas(), ())?.wait().await?;
    ctx.plugin(tool_lsp(), ())?.wait().await?;
    ctx.plugin(tool_skills(), ())?.wait().await?;
    ctx.plugin(tool_workflow(), ())?.wait().await?;
    ctx.plugin(workflow_command(), ())?.wait().await?;
    ctx.plugin(mcp_client(), ())?.wait().await?;
    ctx.plugin(tool_computer(), ())?.wait().await?;
    // 浏览器驾驶舱：工具在内置 MCP `browser` 里，这里只看它的状态。
    ctx.plugin(tool_browser(), ())?.wait().await?;
    ctx.plugin(dynamic_runner(), ())?.wait().await?;
    if let Some(runner) = ctx.get::<DynamicRunner>(DYNAMIC_CORDIS_RUNNER) {
        // harness 的策略（系统提示、规约、记忆、目录、名册、循环守卫）是自带插件给的：
        // 等它们装好再往下走，第一轮之前一定就位。其余插件在后台装。
        runner.boot_bundled().await;
        tokio::spawn(async move {
            runner.boot_disk().await;
        });
    }
    ctx.plugin(tool_cordis(), ())?.wait().await?;
    ctx.plugin(llm(), LlmConfig::from_env())?.wait().await?;
    ctx.plugin(compact(), ())?.wait().await?;
    ctx.plugin(compact_command(), ())?.wait().await?;
    Ok(())
}
