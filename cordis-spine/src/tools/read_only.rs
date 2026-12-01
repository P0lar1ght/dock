//! 只读场景里的 bash。
//!
//! 只读场景 = 计划模式开着，或子会话的能力档位是只读，或当前角色的预设标了 `read_only`
//! （explore、plan、旁问页）。这些场景都给 bash——没有 shell 的只读代理查东西太笨——
//! 但它不走普通的计划门 / 权限门，而是这里的规矩：
//!
//! - 只读命令（[`cordis_base::read_only_shell::is_read_only_command`]）直接跑，不问；
//! - 别的一律问用户（[`crate::Permissions::request_strict`]），自动批准也不算数。

use cordis::Context;

use crate::agent::capability::CapabilityMode;
use crate::agent::presets::AgentPresets;
use crate::names::{AGENT_PRESETS, CAPABILITY, PLAN_MODE};
use crate::tools::plan_mode::PlanMode;

/// 这个会话此刻是不是只读场景。
pub fn in_read_only_scene(exec: &Context) -> bool {
    exec.get::<PlanMode>(PLAN_MODE).is_some_and(|p| p.gated())
        || exec
            .get::<CapabilityMode>(CAPABILITY)
            .is_some_and(|m| *m == CapabilityMode::ReadOnly)
        || exec
            .get::<AgentPresets>(AGENT_PRESETS)
            .is_some_and(|p| p.current().read_only)
}

/// bash 调用参数里的命令文本；解不出来当空（空命令不算只读，会去问用户）。
pub fn bash_command(arguments: &str) -> String {
    serde_json::from_str::<serde_json::Value>(arguments)
        .ok()
        .and_then(|v| {
            v.get("command")
                .and_then(|c| c.as_str())
                .map(str::to_string)
        })
        .unwrap_or_default()
}

/// 这条 bash 调用不用问人：只读命令（同只读场景的判定），而且不在智能授权的硬清单上
/// （碰 `~/.ssh` / `.env` 这类，读也要问）。任何权限档位都适用——`ls` / `find` / `rg`
/// 弹窗问人只是打断；`glob` / `list_dir` 删掉之后，看目录就靠它们。
pub fn quiet_bash(arguments: &str) -> bool {
    let command = bash_command(arguments);
    cordis_base::read_only_shell::is_read_only_command(&command)
        && cordis_base::risky_shell::risky_reason(&command).is_none()
}

/// 用户没批准时回给模型的话：说清楚为什么，也告诉它哪些能直接跑。
pub const DENIED: &str = "只读模式：这条命令可能改动文件或环境，用户没有批准。\
只读命令（ls、cat、grep/rg、find、git status/log/diff/show 等，不带重定向）可以直接跑。";

#[cfg(test)]
mod tests {
    use super::quiet_bash;

    /// 描述里教模型用的那几条看目录的命令都得免问；改东西、碰密钥的照问。
    #[test]
    fn listing_commands_are_quiet_and_the_rest_are_not() {
        let args = |c: &str| serde_json::json!({ "command": c }).to_string();
        for quiet in [
            "ls -la src",
            "rg --files -g '*.rs'",
            "git ls-files",
            "find . -name '*.toml' -not -path './target/*'",
            "git status",
        ] {
            assert!(quiet_bash(&args(quiet)), "{quiet}");
        }
        for loud in [
            "ls > out.txt",
            "find . -delete",
            "cat ~/.ssh/id_rsa",
            "rm -rf build",
            "",
        ] {
            assert!(!quiet_bash(&args(loud)), "{loud}");
        }
    }
}
