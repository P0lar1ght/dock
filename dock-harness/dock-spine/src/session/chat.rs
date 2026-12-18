//! 日常聊天页（不绑项目的会话）的背景：`host.view("chat")`。
//!
//! 告诉模型这里没有项目、要在某个项目里动手就用 `project_task`，并列出认识的项目——
//! 不说的话模型不知道有这颗按需工具，会拿 bash 直接跨目录去改别的项目（实测）。
//! 怎么进对话是自带插件 `chat` 的策略（前导 14、`once`：这段会话里发过就不再发）。
//! `project_task` 本身在 `dock-orchestrator`（跨会话的能力归 Orchestration），这里只认名字。

use std::path::{Path, PathBuf};

use cordis::Context;

use crate::names::{SESSIONS, TOOLS};
use crate::session::log::Sessions;
use crate::session::projects::{is_chat_dir, known_projects, list_projects};
use crate::tools::registry::Tools;

/// 跨项目派活的那颗工具的名字（工具由 `dock-orchestrator` 登记）。
pub const PROJECT_TASK: &str = "project_task";

/// 日常聊天背景提醒的开头；历史里有它就不再发。
const CHAT_MARKER: &str = "<system-reminder>\n这是日常聊天";

/// 日常聊天这一页的背景说明。不是主会话、不是日常聊天、叫不到 `project_task` 都是 `None`。
fn chat_body(exec: &Context) -> Option<String> {
    let sessions = exec.get::<Sessions>(SESSIONS)?;
    if !sessions.is_main() {
        return None;
    }
    let home = crate::session::cwd::session_home(exec);
    if !is_chat_dir(&home) {
        return None;
    }
    if !exec
        .get::<Tools>(TOOLS)
        .is_some_and(|t| t.reachable_on(exec, PROJECT_TASK))
    {
        return None;
    }
    Some(render_chat_reminder(&home, &known_projects(exec)))
}

/// `host.view("chat")`：`chat` = 这一页是不是日常聊天；`body` = 背景提醒（`null` =
/// 不适用）；`marker` = 认副本用的开头；`projects` = 认识的项目。
pub(crate) fn view(exec: &Context) -> Option<serde_json::Value> {
    let home = crate::session::cwd::session_home(exec);
    let chat = is_chat_dir(&home);
    // 每一步、每一页都会走到：不是日常聊天页就不去翻项目名册、不拼正文。
    let (body, projects) = if chat {
        let projects: Vec<String> = known_projects(exec)
            .iter()
            .map(|p| p.display().to_string())
            .collect();
        (chat_body(exec), projects)
    } else {
        (None, Vec::new())
    };
    Some(serde_json::json!({
        "marker": CHAT_MARKER,
        "chat": chat,
        "home": home.display().to_string(),
        "body": body,
        "projects": projects,
    }))
}

fn render_chat_reminder(home: &Path, known: &[PathBuf]) -> String {
    format!(
        "{CHAT_MARKER}：没有绑定项目，工作目录 {} 只是这段聊天自己的空目录。用户要在某个项目里真的动手（改代码、跑命令、查仓库）时，用 project_task 在那个项目里开一个会话去做（按需工具：先用 search_tool 按名字拿到它），结果会自动送回这里；不要在这里用 bash 或文件工具跨目录直接去动别的项目。\n{}\n</system-reminder>",
        home.display(),
        list_projects(known)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 日常聊天的提醒点名 project_task、列出认识的项目；以标记开头，发过一次就认得出来。
    #[test]
    fn the_chat_reminder_names_the_tool_and_the_projects() {
        let text = render_chat_reminder(
            Path::new("/home/me/.dock/chats/x"),
            &[PathBuf::from("/work/dock")],
        );
        assert!(text.starts_with(CHAT_MARKER), "{text}");
        assert!(text.contains("project_task"), "{text}");
        assert!(text.contains("dock（/work/dock）"), "{text}");
        assert!(text.ends_with("</system-reminder>"), "{text}");
        let none = render_chat_reminder(Path::new("/c"), &[]);
        assert!(none.contains("还没有用 Dock 打开过任何项目"), "{none}");
    }
}
