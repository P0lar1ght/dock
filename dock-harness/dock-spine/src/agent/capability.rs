//! 子会话的能力档位：按工具**种类**收窄一个子代理能碰什么。
//!
//! 这不是预设工具集的替代品，而是压在它上面的第二道闸：预设说「这个角色平时
//! 能用哪些」，能力档位说「这一次委派允许到哪一层」。两道**取交集**，而且能力
//! 档位管得到 MCP 与动态插件工具——那两类按设计绕过预设允许名单
//! （`Tools::bypasses_allowlist`），却照样能写盘、能执行。
//!
//! 档位语义与 grok 的 `CapabilityMode` 对齐：`ReadOnly < ReadWrite < All`、
//! `ReadOnly < Execute < All`，**`ReadWrite` 与 `Execute` 互不包含**（一个能改
//! 文件不能跑命令，一个能跑命令不能改文件）。
//!
//! 分类按**工具名**做，并且**默认关闭**：认不出来的名字只有 `All` 放行。新工具
//! 忘了归类时，代价是它在受限子代理里不可用，而不是悄悄带着写盘能力溜进只读
//! 会话。

/// 一次委派允许到哪一层。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CapabilityMode {
    /// 只读与检索。不能改文件、不能跑命令、不能起后台任务。
    ReadOnly,
    /// 读 + 改文件。不能跑命令。
    ReadWrite,
    /// 读 + 跑命令 + 管后台任务。不能改文件。
    Execute,
    /// 不设限。主会话恒为这一档。
    #[default]
    All,
}

impl CapabilityMode {
    /// 解析工作流脚本 / 工具参数里写的档位名。
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().replace('_', "-").as_str() {
            "read-only" | "readonly" => Some(Self::ReadOnly),
            "read-write" | "readwrite" => Some(Self::ReadWrite),
            "execute" => Some(Self::Execute),
            "all" => Some(Self::All),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::ReadOnly => "read-only",
            Self::ReadWrite => "read-write",
            Self::Execute => "execute",
            Self::All => "all",
        }
    }

    /// 两档的交集：两边都放行的才放行。`ReadWrite` 与 `Execute` 互不包含，交集只剩读。
    pub fn intersect(self, other: Self) -> Self {
        match (self, other) {
            (a, b) if a == b => a,
            (Self::All, x) | (x, Self::All) => x,
            _ => Self::ReadOnly,
        }
    }

    /// 能盖住这串工具的最窄一档：有改文件的要 `ReadWrite`、有执行的要 `Execute`，
    /// 两样都有（或认不出来的、能派发的）就是 `All`。
    pub fn covering<'a>(tools: impl IntoIterator<Item = &'a str>) -> Self {
        let (mut edit, mut exec) = (false, false);
        for tool in tools {
            match class_of(tool) {
                Class::Meta | Class::Read | Class::Search | Class::Inspect => {}
                Class::Edit => edit = true,
                Class::Execute => exec = true,
                Class::Dispatch | Class::Unknown => return Self::All,
            }
        }
        match (edit, exec) {
            (false, false) => Self::ReadOnly,
            (true, false) => Self::ReadWrite,
            (false, true) => Self::Execute,
            (true, true) => Self::All,
        }
    }

    /// 这一档放不放行这颗工具。
    pub fn allows(self, tool: &str) -> bool {
        if matches!(self, Self::All) {
            return true;
        }
        // 只读档也给 bash：没有 shell 的只读代理查东西太笨。给了不等于放开——执行时
        // 按只读场景把关（`tools::read_only`）：只读命令直接跑，别的一律问用户。
        if tool == "bash" && matches!(self, Self::ReadOnly) {
            return true;
        }
        match class_of(tool) {
            // 元工具：问用户、上报、计划、技能发现，任何档位都得留着，
            // 否则受限子代理连"我做不到"都说不出口。
            Class::Meta => true,
            Class::Read | Class::Search | Class::Inspect => {
                matches!(self, Self::ReadOnly | Self::ReadWrite | Self::Execute)
            }
            Class::Edit => matches!(self, Self::ReadWrite),
            // bash、桌面操作、后台任务与再委派同属"能让事情发生"。
            Class::Execute => matches!(self, Self::Execute),
            // `use_tool` 只是派发口，本身不决定能力；但它能派发到按需工具，
            // 所以只读档不给。
            Class::Dispatch => matches!(self, Self::ReadWrite | Self::Execute),
            // 认不出来的一律按最危险处理。
            Class::Unknown => false,
        }
    }
}

/// 同一次回复里能和别的调用一起跑的工具调用：只读、只查（读文件、搜索、看目录、查网页、
/// 读记忆、LSP、读技能、搜按需工具），以及只读的 bash 命令（`git status`、`rg`、`ls`…，
/// 判断同只读场景，见 [`dock_base::read_only_shell::is_read_only_command`]；每次调用
/// 都是新起的 shell，互不影响）。参考 Codex 的 `supports_parallel_tool_calls`（它的 shell
/// 命令也能并行）。
/// 改动、别的命令、问用户、计划、子代理、浏览器都一颗一颗跑：前后有依赖（先改再读、同一个
/// 标签页的先点再看），或者要人参与。认不出来的（MCP、动态包）按不能并行处理。
pub fn parallel_safe(tool: &str, arguments: &str) -> bool {
    if tool.starts_with(crate::tools::browser::BROWSER_MCP_PREFIX) || tool.starts_with("browser_") {
        return false;
    }
    if tool == "bash" {
        let background = serde_json::from_str::<serde_json::Value>(arguments)
            .ok()
            .and_then(|v| v.get("is_background").and_then(|b| b.as_bool()))
            .unwrap_or(false);
        let command = crate::tools::read_only::bash_command(arguments);
        return !background && dock_base::read_only_shell::is_read_only_command(&command);
    }
    matches!(tool, "skill" | "search_tool")
        || matches!(class_of(tool), Class::Read | Class::Search | Class::Inspect)
}

/// 这次调用可能动工作区的文件，又看不出要动哪个：跑之前、跑完要各看一眼盘上变了什么
/// （`host::turn_changes`）。只列**肯定不会**的，认不出来的（MCP、插件工具）都算可能。
/// 编辑工具不在这里管：改哪个文件写在参数里。
pub fn may_touch_files(tool: &str, arguments: &str) -> bool {
    if parallel_safe(tool, arguments) {
        return false;
    }
    // 只是转手：派出去的子代理、按需工具自己的每次调用各看各的。
    let hands_over = matches!(
        tool,
        "task" | "workflow" | "project_task" | "interrupt_agent" | "kill_task"
    ) || tool.starts_with("scheduler_");
    // 写的是 Dock 自己的记忆，界面另有地方看。
    let own_store = tool == "memory_write";
    !hands_over
        && !own_store
        && !matches!(
            class_of(tool),
            Class::Meta | Class::Read | Class::Search | Class::Inspect | Class::Dispatch
        )
}

enum Class {
    Meta,
    Read,
    Search,
    Inspect,
    Edit,
    Execute,
    Dispatch,
    Unknown,
}

/// 工具名 → 能力种类。**新工具默认 `Unknown`（只有 `All` 放行）**。
fn class_of(tool: &str) -> Class {
    // 内置浏览器 MCP 的工具按本名归类（`mcp_browser__browser_click` → `browser_click`）；
    // 别的 MCP 仍不归类。
    let tool = match tool.strip_prefix(crate::tools::browser::BROWSER_MCP_PREFIX) {
        Some(raw) if raw.starts_with("browser_") => raw,
        _ => tool,
    };
    match tool {
        "ask_user_question" | "todo_write" | "skill" | "search_tool" | "update_goal" => Class::Meta,

        // 子代理回报父级走的就是它，只读子代理也得能用。放开是安全的：受限
        // 子代理派不出孙代理，服务层的相邻授权又只认父子这一条边，兄弟之间
        // 发不了、打断不了。
        "send_message" => Class::Meta,

        // 请用户在浏览器面板里接手：就是一道提问，和 ask_user_question 同类。
        "handoff_to_user" => Class::Meta,

        "read_file" | "memory_get" | "memory_search" | "list_resources" | "read_resource" => {
            Class::Read
        }

        "grep" | "web_search" | "x_search" | "web_fetch" => Class::Search,

        "lsp" | "list_agents" | "cordis_inspect" => Class::Inspect,

        "search_replace" | "write_file" | "memory_write" => Class::Edit,

        "bash" | "monitor" | "task" | "interrupt_agent" | "kill_task" | "workflow"
        | "scheduler_create" | "scheduler_delete" | "scheduler_list" => Class::Execute,

        // 在别的项目里开会话跑任务：那边能改文件、跑命令，和派子代理同级。
        "project_task" => Class::Execute,

        // 以宿主权限跑插件代码，对所有会话生效：和 bash 同级。
        "cordis_plugin" => Class::Execute,

        "use_tool" => Class::Dispatch,

        // 浏览器分两半：看页面的算检索，动页面 / 跑 JS 的算执行。
        "browser_open"
        | "browser_snapshot"
        | "browser_screenshot"
        | "browser_tabs"
        | "browser_console_messages"
        | "browser_network_requests"
        | "browser_close" => Class::Search,
        name if name.starts_with("browser_") => Class::Execute,

        // 本机桌面操作与动态 Cordis 包：不归类，只有 `All` 放行。
        // MCP（`mcp_*__*`）同理——服务端能做什么这边看不出来。
        _ => Class::Unknown,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 交集：同档不变，`All` 让位，`ReadWrite` 与 `Execute` 互不包含只剩读。
    #[test]
    fn intersect_keeps_only_what_both_allow() {
        use CapabilityMode::*;
        for m in [ReadOnly, ReadWrite, Execute, All] {
            assert_eq!(m.intersect(m), m);
            assert_eq!(m.intersect(All), m);
            assert_eq!(All.intersect(m), m);
            assert_eq!(m.intersect(ReadOnly), ReadOnly);
        }
        assert_eq!(ReadWrite.intersect(Execute), ReadOnly);
        assert_eq!(Execute.intersect(ReadWrite), ReadOnly);
    }

    /// 按工具集算最窄一档：只读的工具只要读；改文件 / 跑命令各要一档；认不出来的要全部。
    #[test]
    fn covering_picks_the_narrowest_mode_for_a_tool_set() {
        use CapabilityMode::*;
        assert_eq!(CapabilityMode::covering(["read_file", "grep"]), ReadOnly);
        assert_eq!(
            CapabilityMode::covering(["read_file", "write_file"]),
            ReadWrite
        );
        assert_eq!(CapabilityMode::covering(["read_file", "bash"]), Execute);
        assert_eq!(CapabilityMode::covering(["search_replace", "bash"]), All);
        assert_eq!(CapabilityMode::covering(["mcp_x__do_it"]), All);
        assert_eq!(CapabilityMode::covering([]), ReadOnly);
    }

    /// 认不出来的工具按「可能动文件」算；只读的命令、转手的、问人的不算。
    #[test]
    fn anything_not_known_to_be_harmless_may_touch_files() {
        for yes in [
            "mcp_fs__write",
            "my_plugin_tool",
            "browser_js",
            "cordis_plugin",
        ] {
            assert!(may_touch_files(yes, "{}"), "{yes}");
        }
        assert!(may_touch_files("bash", r#"{"command":"cargo fmt"}"#));
        assert!(may_touch_files(
            "bash",
            r#"{"command":"ls","is_background":true}"#
        ));
        for no in [
            "read_file",
            "grep",
            "task",
            "use_tool",
            "todo_write",
            "ask_user_question",
            "scheduler_create",
            "browser_snapshot",
        ] {
            assert!(!may_touch_files(no, "{}"), "{no}");
        }
        assert!(!may_touch_files("bash", r#"{"command":"git status"}"#));
    }

    #[test]
    fn only_reading_tools_run_in_parallel() {
        for yes in [
            "read_file",
            "grep",
            "web_search",
            "x_search",
            "web_fetch",
            "lsp",
            "memory_search",
            "memory_get",
            "skill",
            "search_tool",
            "list_resources",
            "read_resource",
            "cordis_inspect",
        ] {
            assert!(parallel_safe(yes, "{}"), "{yes} 该能并行");
        }
        for no in [
            "bash",
            "search_replace",
            "write_file",
            "use_tool",
            "task",
            "ask_user_question",
            "todo_write",
            "send_message",
            "mcp_browser__browser_snapshot",
            "mcp_other__read",
            "cordis_plugin",
        ] {
            assert!(!parallel_safe(no, "{}"), "{no} 不该并行");
        }
        // bash 看命令：只读的能并行，改东西的、放后台的不行。
        assert!(parallel_safe("bash", r#"{"command":"git status"}"#));
        assert!(parallel_safe("bash", r#"{"command":"rg -n TODO src"}"#));
        assert!(!parallel_safe("bash", r#"{"command":"cargo test"}"#));
        assert!(!parallel_safe("bash", r#"{"command":"ls > out.txt"}"#));
        assert!(!parallel_safe(
            "bash",
            r#"{"command":"git status","is_background":true}"#
        ));
    }

    #[test]
    fn parses_the_names_scripts_write() {
        assert_eq!(
            CapabilityMode::parse("read-only"),
            Some(CapabilityMode::ReadOnly)
        );
        assert_eq!(
            CapabilityMode::parse("read_only"),
            Some(CapabilityMode::ReadOnly)
        );
        assert_eq!(
            CapabilityMode::parse(" Execute "),
            Some(CapabilityMode::Execute)
        );
        assert_eq!(CapabilityMode::parse("all"), Some(CapabilityMode::All));
        assert_eq!(CapabilityMode::parse("readonlyish"), None);
    }

    #[test]
    fn read_only_keeps_reading_and_drops_everything_that_acts() {
        let m = CapabilityMode::ReadOnly;
        for allowed in [
            "read_file",
            "grep",
            "web_search",
            "x_search",
            "web_fetch",
            "lsp",
            "memory_search",
            "ask_user_question",
            "send_message",
            "skill",
            "list_resources",
            "read_resource",
            // bash 放进工具表，执行时再按只读命令把关（`tools::read_only` 的测试管那一半）。
            "bash",
        ] {
            assert!(m.allows(allowed), "只读档不该挡 {allowed}");
        }
        for denied in [
            "write_file",
            "search_replace",
            "task",
            "interrupt_agent",
            "monitor",
            "kill_task",
            "mcp_browser__browser_js",
            "mcp_browser__browser_click",
            "mcp_other__browser_snapshot",
            "use_tool",
        ] {
            assert!(!m.allows(denied), "只读档必须挡 {denied}");
        }
        // 内置浏览器 MCP 看页面的那一半仍算检索。
        assert!(m.allows("mcp_browser__browser_snapshot"));
    }

    /// `workflow` 归执行类：只读子代理起不了新的工作流 run。
    #[test]
    fn read_only_cannot_launch_another_workflow() {
        assert!(!CapabilityMode::ReadOnly.allows("workflow"));
        assert!(!CapabilityMode::ReadWrite.allows("workflow"));
        assert!(CapabilityMode::Execute.allows("workflow"));
        assert!(CapabilityMode::All.allows("workflow"));
    }

    /// 读写与执行互不包含：一个能改文件不能跑命令，一个反过来。
    #[test]
    fn read_write_and_execute_are_incomparable() {
        assert!(CapabilityMode::ReadWrite.allows("write_file"));
        assert!(!CapabilityMode::ReadWrite.allows("bash"));
        assert!(CapabilityMode::Execute.allows("bash"));
        assert!(!CapabilityMode::Execute.allows("write_file"));
    }

    /// 认不出来的名字默认关闭——新工具忘了归类时是不可用，不是悄悄放行。
    #[test]
    fn unknown_tools_are_denied_outside_all() {
        for mode in [
            CapabilityMode::ReadOnly,
            CapabilityMode::ReadWrite,
            CapabilityMode::Execute,
        ] {
            assert!(!mode.allows("mcp_acme__deploy"));
            assert!(!mode.allows("cordis_install"));
            assert!(!mode.allows("computer_click"));
            assert!(!mode.allows("a_tool_added_next_week"));
        }
        assert!(CapabilityMode::All.allows("mcp_acme__deploy"));
    }
}
