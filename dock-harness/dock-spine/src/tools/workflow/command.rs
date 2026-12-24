//! 人用的 `/workflow <名字> [参数]`：在会话里开一轮，直接跑 `workflow` 工具（不经模型）。
//! 看运行、暂停 / 恢复 / 停止 / 保存要用终端里的运行面板。

use cordis::{plugin, Inject, Plugin};
use dock_base::types::PreStep;

use super::{workflow_command_arguments, WORKFLOW_TOOL_NAME};
use crate::host::slash::{
    command_call, parse_command_line, register_commands, slash_handler, SlashCommand, SlashOutcome,
};
use crate::names::{PRE_STEP, SLASH};

/// `/workflow` 后面不是工作流名字，而是要开运行面板的那几种。
fn opens_panel(args: &str) -> bool {
    let first = args.split_whitespace().next().unwrap_or("");
    args.is_empty()
        || args.eq_ignore_ascii_case("runs")
        || matches!(first, "pause" | "resume" | "stop" | "save")
}

pub fn workflow_command() -> Plugin {
    plugin("command-workflow", Inject::from([SLASH]), |ctx, _: &()| {
        let run = slash_handler(|_, args| {
            let args = args.trim();
            if opens_panel(args) {
                return SlashOutcome::TerminalOnly("workflow".into());
            }
            match workflow_command_arguments(args) {
                Ok(_) => SlashOutcome::submit(format!("/workflow {args}"), None),
                Err(body) => SlashOutcome::notice("工作流", body),
            }
        });
        let _ = ctx.on_waterfall(PRE_STEP, |step: PreStep, args| {
            let mut next = args.next::<PreStep>().unwrap_or(step);
            if next.enter && next.is_main_session() && next.command.is_none() {
                next.command = parse_command_line(&next.user)
                    .filter(|(name, args)| *name == "workflow" && !opens_panel(args))
                    .and_then(|(_, args)| workflow_command_arguments(args).ok())
                    .map(|(_, arguments)| command_call(WORKFLOW_TOOL_NAME, arguments));
            }
            next
        });
        register_commands(
            ctx,
            vec![SlashCommand::host("workflow", "查看工作流运行", run).takes_args(true)],
        )?;
        Ok(None)
    })
}
