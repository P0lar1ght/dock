//! `project_task`：在某个项目里开一个会话跑任务，跑完把结果送回派活的那一页。
//!
//! 日常聊天（不选项目的会话）是想清楚之前的头脑风暴入口；想清楚之后让聊天里的 agent
//! 去某个项目真的动手。它不是子代理：开出来的是那个项目下一份普通会话（落盘、进侧栏、
//! 用户能点进去接着聊），设置（模型、权限档位、预设）从派活那一页继承。
//!
//! 异步：调用马上返回会话 id。那个会话这一轮结束（跑完、出错、被停下、页被关掉）时，
//! 这一轮最后的回复作为通知进派活那段会话的信箱（和后台任务、子代理回报同一个信箱），
//! 闲着就叫醒它；那段会话眼下没有页显示时替它收着，回到某一页再送。
//!
//! 权限：派活本身按项目过门（键 `project_task:<项目目录>`，「始终允许」按项目记），
//! 智能授权下归硬清单（跨项目，一定问人）。开出来的会话里改文件、跑命令照那个会话
//! 自己的权限门走。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use cordis::{plugin, Context, Inject, Plugin};
use serde_json::Value;

use crate::agent::presets::AgentPresets;
use crate::host::tabs::{PageClosed, Tabs};
use crate::names::{
    AGENT_PRESETS, ROSTER, SESSIONS, SESSION_PORT, SESSION_TURN_END, STEP_START, SUBAGENTS, TABS,
    TABS_PAGE_CLOSED, TOOLS,
};
use crate::session::log::{PageTurnEnd, Sessions, TurnEndStatus};
use crate::session::roster::Roster;
use crate::tools::jobs::{route, JobRoute};
use crate::tools::registry::{exec_ctx, own_registered, tool_result, ToolBody, Tools};
use crate::tools::task::Subagents;
use crate::SessionRef;
use dock_base::types::{
    is_main_identity, ContextItem, LogEvent, Refresh, StepStart, ToolCall, ToolResult, ToolSpec,
};

pub const PROJECT_TASK: &str = "project_task";

/// 带回去的回复最多这么多字；再长的截掉并说明。
const MAX_REPLY_CHARS: usize = 12_000;

/// 列「认识的项目」时最多列几个。
const MAX_LISTED_PROJECTS: usize = 20;

/// 日常聊天的背景提醒排在 `agent/step-start` 的这个槽位：名册（13）之后、目标（20）之前。
const ORDER_STEP_START_CHAT: i32 = 14;

/// 日常聊天背景提醒的开头；历史里有它就不再发。
const CHAT_MARKER: &str = "<system-reminder>\n这是日常聊天";

const DESCRIPTION: &str = "Start a task in another project: opens a new Dock session in that project directory (it shows up in the user's sidebar under that project), sends it `prompt`, and returns right away with the session's thread_id. When that session's turn ends, its final reply is delivered back here as a notification and wakes this conversation -- do not poll or wait for it, and do not repeat the work yourself.\n\n\
Use it when the user asks to actually do something in one of their projects (\"go run X in the dock project\", \"fix this in my blog repo\") while talking here. The other session starts with no memory of this conversation: write `prompt` as a complete, self-contained brief (goal, relevant decisions from this chat, constraints, what to report back).\n\n\
- project: a project name the user has used Dock in (matched against the folder name of known projects), or an absolute path / ~/ path to a directory\n\
- thread_id: continue a session you started earlier (from a previous result) instead of opening a new one; project can then be omitted. Refused while that session is still running.\n\
- The new session inherits this page's model and permission mode; its edits and commands go through its own permission prompts, shown on that session.";

const PARAMS: &str = r#"{"type":"object","properties":{"project":{"type":"string","description":"Project name (folder name of a project the user has used Dock in) or an absolute / ~/ path to a directory."},"prompt":{"type":"string","description":"The task, as a complete self-contained brief: the other session has none of this conversation."},"title":{"type":"string","description":"Short title for the new session (shown in the sidebar)."},"preset":{"type":"string","description":"Agent preset id for the new session. Omit to inherit this page's."},"thread_id":{"type":"string","description":"Continue an earlier session started with project_task instead of opening a new one."}},"required":["prompt"]}"#;

/// 一次派出去、还没跑完的任务。按开出来那一页的身份（`main#N`）记。
#[derive(Clone, Debug)]
struct Dispatch {
    /// 会话 id（网关的 threadId）。
    thread: String,
    project: PathBuf,
    /// 派活的那段会话：通知跟着它走。
    owner_page: String,
    owner_session: String,
    /// 送出任务前那一页日志的长度：只在这之后找这一轮的回复。
    log_len: usize,
}

type Pending = Arc<Mutex<HashMap<String, Dispatch>>>;

pub fn tool_project_task() -> Plugin {
    plugin("tool-project-task", Inject::from([TOOLS]), |ctx, _: &()| {
        let pending: Pending = Arc::default();
        let ended = {
            let root = ctx.clone();
            let pending = pending.clone();
            ctx.on(SESSION_TURN_END, move |end: &PageTurnEnd| {
                let taken = pending.lock().unwrap().remove(end.page.as_ref());
                if let Some(dispatch) = taken {
                    finish(&root, &end.page, &dispatch, Ended::Turn(end.status.clone()));
                }
            })?
        };
        let closed = {
            let root = ctx.clone();
            let pending = pending.clone();
            ctx.on(TABS_PAGE_CLOSED, move |closed: &PageClosed| {
                let taken = pending.lock().unwrap().remove(&closed.identity);
                if let Some(dispatch) = taken {
                    finish(&root, &closed.identity, &dispatch, Ended::Closed);
                }
            })?
        };
        // 日常聊天：告诉模型这里没有项目、动手去项目里用 project_task，并列出认识的项目。
        // 不说的话它不知道有这颗按需工具，会拿 bash 直接跨目录去改别的项目（实测）。
        let reminded = {
            let root = ctx.clone();
            ctx.on_waterfall(STEP_START, move |start: StepStart, args| {
                let mut next = args.next::<StepStart>().unwrap_or(start);
                if !is_main_identity(&next.identity) {
                    return next;
                }
                if let Some(exec) = exec_ctx() {
                    if let Some(item) = chat_item(&root, &exec) {
                        next.put(item);
                    }
                }
                next
            })?
        };
        ctx.effect("project-task", |scope| {
            scope.own(ended);
            scope.own(closed);
            scope.own(reminded);
            Ok(())
        })?;
        let tools = ctx.require::<Tools>(TOOLS)?;
        let body: ToolBody = {
            let ctx = ctx.clone();
            Arc::new(move |call| {
                let ctx = ctx.clone();
                let pending = pending.clone();
                Box::pin(async move { run(&ctx, &pending, call).await })
            })
        };
        own_registered(
            ctx,
            vec![tools.register(
                ToolSpec {
                    name: PROJECT_TASK.into(),
                    description: DESCRIPTION.into(),
                    parameters_json: PARAMS.into(),
                },
                body,
            )?],
        )?;
        Ok(None)
    })
}

/// 日常聊天背景条目的 id（docs/HARNESS-POLICY.md 第 7 节）。
pub const ITEM_ID: &str = "chat.projects";

/// 日常聊天这一页的背景条目（`once`：这段会话里发过就不再发，由循环判）。不是日常
/// 聊天、叫不到 `project_task` 都是 `None`。
fn chat_item(root: &Context, exec: &Context) -> Option<ContextItem> {
    let sessions = exec.get::<Sessions>(SESSIONS)?;
    if !sessions.is_main() {
        return None;
    }
    let home = crate::session::cwd::session_home(exec);
    if !is_chat_dir(&home) {
        return None;
    }
    if !root
        .get::<Tools>(TOOLS)
        .is_some_and(|t| t.reachable_on(exec, PROJECT_TASK))
    {
        return None;
    }
    Some(
        ContextItem::preamble(
            ITEM_ID,
            ORDER_STEP_START_CHAT,
            render_chat_reminder(&home, &known_projects(root)),
        )
        .refresh(Refresh::Once)
        .marker(CHAT_MARKER),
    )
}

/// `host.view("chat")`：日常聊天背景这一项的现状。`chat` = 这一页是不是日常聊天；
/// `body` 是内置会注入的那份（`null` = 不适用：不是日常聊天、不是主会话、叫不到
/// `project_task`）；`projects` 是认识的项目。
pub(crate) fn view(exec: &Context) -> Option<serde_json::Value> {
    let home = crate::session::cwd::session_home(exec);
    let projects: Vec<String> = known_projects(exec)
        .iter()
        .map(|p| p.display().to_string())
        .collect();
    Some(serde_json::json!({
        "id": ITEM_ID,
        "order": ORDER_STEP_START_CHAT,
        "marker": CHAT_MARKER,
        "chat": is_chat_dir(&home),
        "home": home.display().to_string(),
        "body": chat_item(exec, exec).map(|i| i.body),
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

fn failed(call: ToolCall, msg: impl std::fmt::Display) -> ToolResult {
    ToolResult {
        is_error: true,
        ..tool_result(call, format!("Error: {msg}"))
    }
}

fn text_arg<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    v.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

/// 派活的那段会话：调用者那一页的主会话（子代理派的也算在它的页上）。
struct Caller {
    page: Context,
    sessions: Arc<Sessions>,
}

fn caller(root: &Context) -> Result<Caller, String> {
    let exec = exec_ctx().unwrap_or_else(|| root.clone());
    let sessions = crate::session::page::page_sessions(&exec)
        .filter(|s| s.is_main() && !s.live_session_id().is_empty())
        .ok_or_else(|| "要在一个已经落盘的会话里调用".to_string())?;
    let id = sessions.live_session_id();
    let page = root
        .get::<Tabs>(TABS)
        .and_then(|tabs| {
            tabs.contexts().into_iter().find(|p| {
                p.get::<Sessions>(SESSIONS)
                    .is_some_and(|s| s.live_session_id() == id)
            })
        })
        .unwrap_or(exec);
    Ok(Caller { page, sessions })
}

async fn run(root: &Context, pending: &Pending, call: ToolCall) -> ToolResult {
    let args: Value = match serde_json::from_str(&call.arguments) {
        Ok(v) => v,
        Err(e) => return failed(call, format!("参数不是 JSON：{e}")),
    };
    let Some(prompt) = text_arg(&args, "prompt").map(str::to_string) else {
        return failed(call, "prompt 不能为空");
    };
    let caller = match caller(root) {
        Ok(c) => c,
        Err(e) => return failed(call, e),
    };
    let Some(tabs) = root.get::<Tabs>(TABS) else {
        return failed(call, "没有分页服务，开不了别的会话");
    };
    let opened = match text_arg(&args, "thread_id") {
        Some(thread) => continue_session(root, &tabs, &caller, thread).await,
        None => open_session(root, &tabs, &caller, &args).await,
    };
    let (page, project, fresh) = match opened {
        Ok(v) => v,
        Err(e) => return failed(call, e),
    };
    let (Some(sessions), Some(port)) = (
        page.get::<Sessions>(SESSIONS),
        page.get::<SessionRef>(SESSION_PORT),
    ) else {
        return failed(call, "开出来的那一页没有会话入口");
    };
    let thread = sessions.live_session_id();
    if fresh {
        if let Some(title) = text_arg(&args, "title") {
            sessions.set_live_title(title);
        }
    }
    let from = caller
        .sessions
        .live_title()
        .filter(|t| !t.trim().is_empty())
        .unwrap_or_else(|| caller.sessions.live_session_id());
    sessions.arm_user_addon(prompt.clone(), brief_note(&from));
    // 先登记再送：这一轮可能在 submit 返回前就跑完（假模型）。
    pending.lock().unwrap().insert(
        sessions.identity().to_string(),
        Dispatch {
            thread: thread.clone(),
            project: project.clone(),
            owner_page: caller.sessions.identity().to_string(),
            owner_session: caller.sessions.live_session_id(),
            log_len: sessions.with_log(|events, _| events.len()),
        },
    );
    port.submit(prompt, false);
    let how = if fresh {
        format!(
            "已在项目 {} 开了新会话，任务已发出。",
            project_name(&project)
        )
    } else {
        format!(
            "已把任务发进项目 {} 的会话（接着之前的对话）。",
            project_name(&project)
        )
    };
    tool_result(
        call,
        format!(
            "{how}\nproject: {}\nthread_id: {thread}\n那个会话这一轮结束后，它最后的回复会作为通知送回这里并叫醒你，不用轮询、不用等；要接着在同一个会话里说，再调 project_task 带上这个 thread_id。那边需要批准的操作会在那个会话上问用户。",
            project.display()
        ),
    )
}

/// 给被派会话的提醒：从哪来、做完怎么交代。
fn brief_note(from: &str) -> String {
    format!(
        "这个任务是用户在另一个会话（「{from}」）里让那边的 agent 用 project_task 派过来的。用户不一定在看这个会话；做完时最后一条回复要能单独读懂（做了什么、结论、没做完或需要用户决定的），它会原样带回那个会话。"
    )
}

/// 开新会话：解析项目、校验预设、从调用者那一页继承设置开页。
async fn open_session(
    root: &Context,
    tabs: &Tabs,
    caller: &Caller,
    args: &Value,
) -> Result<(Context, PathBuf, bool), String> {
    let raw = text_arg(args, "project").ok_or("project 和 thread_id 至少给一个")?;
    let project = resolve_project(root, raw)?;
    let preset = text_arg(args, "preset");
    if let Some(id) = preset {
        let presets = root
            .get::<AgentPresets>(AGENT_PRESETS)
            .ok_or("预设服务没有挂载")?;
        if presets.get_at(&project, id).is_none() {
            return Err(format!("没有预设 {id}"));
        }
    }
    let page = tabs
        .open_new_session_from(caller.page.clone(), &project, preset)
        .await?;
    Ok((page, project, true))
}

/// 接着已有的会话说：开着就用那一页（在跑就拒），关着就按名册把它开出来。
async fn continue_session(
    root: &Context,
    tabs: &Tabs,
    caller: &Caller,
    thread: &str,
) -> Result<(Context, PathBuf, bool), String> {
    if thread == caller.sessions.live_session_id() {
        return Err("不能派给自己所在的这个会话".into());
    }
    if let Some(page) = page_of_session(tabs, thread) {
        let busy = page
            .get::<SessionRef>(SESSION_PORT)
            .is_some_and(|p| p.working() || p.has_queued());
        if busy {
            return Err(format!("会话 {thread} 还在跑，等它这一轮的结果送回来再发"));
        }
        let project = crate::session::cwd::session_home(&page);
        return Ok((page, project, false));
    }
    let cwd = thread_cwd(root, thread)?;
    let page = tabs.open_session(thread, &cwd).await?;
    Ok((page, cwd, false))
}

fn page_of_session(tabs: &Tabs, thread: &str) -> Option<Context> {
    tabs.contexts().into_iter().find(|p| {
        p.get::<Sessions>(SESSIONS)
            .is_some_and(|s| s.live_session_id() == thread)
    })
}

/// 落盘会话 `thread` 的项目目录（名册里记的）。
fn thread_cwd(root: &Context, thread: &str) -> Result<PathBuf, String> {
    root.get::<Roster>(ROSTER)
        .ok_or("会话名册没有挂载")?
        .list()
        .into_iter()
        .find(|e| e.id == thread)
        .map(|e| e.cwd)
        .ok_or_else(|| format!("找不到会话 {thread}"))
}

/// 用户在里面用过 Dock 的项目目录（名册里的 cwd，去重、新到旧；日常聊天的目录不算）。
fn known_projects(root: &Context) -> Vec<PathBuf> {
    let Some(roster) = root.get::<Roster>(ROSTER) else {
        return Vec::new();
    };
    let mut seen = Vec::<PathBuf>::new();
    for entry in roster.list() {
        if entry.cwd.as_os_str().is_empty() || is_chat_dir(&entry.cwd) || !entry.cwd.is_dir() {
            continue;
        }
        if !seen.contains(&entry.cwd) {
            seen.push(entry.cwd);
        }
    }
    seen
}

/// 日常聊天自己的目录（`$DOCK_HOME/chats/` 的直接子目录），不当项目。
fn is_chat_dir(cwd: &Path) -> bool {
    let root = dock_base::config::dock_home().join("chats");
    let root = root.canonicalize().unwrap_or(root);
    cwd.parent() == Some(root.as_path())
}

fn home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .filter(|h| !h.is_empty())
        .map(PathBuf::from)
}

/// `project` 参数 → 项目目录：路径（绝对 / `~/`）直接认，否则按名字在认识的项目里找。
pub(crate) fn resolve_project(root: &Context, raw: &str) -> Result<PathBuf, String> {
    let raw = raw.trim();
    let path = if raw == "~" {
        home_dir()
    } else if let Some(rest) = raw.strip_prefix("~/") {
        home_dir().map(|h| h.join(rest))
    } else if Path::new(raw).is_absolute() {
        Some(PathBuf::from(raw))
    } else {
        None
    };
    if let Some(path) = path {
        let dir = path
            .canonicalize()
            .map_err(|e| format!("项目目录 {} 打不开：{e}", path.display()))?;
        if !dir.is_dir() {
            return Err(format!("{} 不是目录", dir.display()));
        }
        if dir.parent().is_none() || home_dir().is_some_and(|h| h == dir) {
            return Err(format!("{} 太宽了，不能当项目", dir.display()));
        }
        if is_chat_dir(&dir) {
            return Err("那是一个日常聊天的目录，不是项目".into());
        }
        return Ok(dir);
    }
    let known = known_projects(root);
    let want = raw.to_lowercase();
    let hits: Vec<&PathBuf> = known
        .iter()
        .filter(|p| project_name(p).to_lowercase() == want)
        .collect();
    match hits.as_slice() {
        [one] => Ok((*one).clone()),
        [] => Err(format!(
            "不认识项目 {raw}。{}也可以直接给绝对路径。",
            list_projects(&known)
        )),
        many => Err(format!(
            "有 {} 个项目都叫 {raw}：{}。用绝对路径指定是哪一个。",
            many.len(),
            many.iter()
                .map(|p| p.display().to_string())
                .collect::<Vec<_>>()
                .join("、")
        )),
    }
}

fn list_projects(known: &[PathBuf]) -> String {
    if known.is_empty() {
        return "还没有用 Dock 打开过任何项目。".into();
    }
    let shown: Vec<String> = known
        .iter()
        .take(MAX_LISTED_PROJECTS)
        .map(|p| format!("{}（{}）", project_name(p), p.display()))
        .collect();
    format!("认识的项目：{}。", shown.join("、"))
}

fn project_name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string())
}

/// 权限请求：键按项目记（对一个项目「始终允许」不覆盖别的项目），摘要写明项目和任务。
/// 项目解析不出来时按工具名问（反正执行时会报错）。
pub(crate) fn permission_request(exec: &Context, arguments: &str) -> (String, String) {
    let v: Value = serde_json::from_str(arguments).unwrap_or(Value::Null);
    let prompt = text_arg(&v, "prompt")
        .map(|p| p.split_whitespace().collect::<Vec<_>>().join(" "))
        .unwrap_or_default();
    let prompt: String = if prompt.chars().count() > 300 {
        format!("{}…", prompt.chars().take(300).collect::<String>())
    } else {
        prompt
    };
    let root = exec;
    let target = match text_arg(&v, "thread_id") {
        Some(thread) => thread_cwd(root, thread)
            .or_else(|e| {
                root.get::<Tabs>(TABS)
                    .and_then(|tabs| page_of_session(&tabs, thread))
                    .map(|p| crate::session::cwd::session_home(&p))
                    .ok_or(e)
            })
            .map(|cwd| (cwd, format!("接着会话 {thread} 说"))),
        None => text_arg(&v, "project")
            .ok_or_else(String::new)
            .and_then(|raw| resolve_project(root, raw))
            .map(|cwd| (cwd, "开新会话跑".to_string())),
    };
    match target {
        Ok((cwd, how)) => (
            format!("{PROJECT_TASK}:{}", cwd.display()),
            format!(
                "在项目 {}（{}）{how}：{prompt}\n那个会话里的改动和命令照它自己的权限门走\n选「始终允许」= 以后派任务到这个项目不再问（别的项目照样问）",
                project_name(&cwd),
                cwd.display()
            ),
        ),
        Err(_) => (PROJECT_TASK.to_string(), format!("派任务到别的项目：{prompt}")),
    }
}

/// 派出去的那一轮怎么收的尾。
enum Ended {
    Turn(TurnEndStatus),
    Closed,
}

/// 这一轮结束了：取回这一轮的回复，送进派活那段会话的信箱。
fn finish(root: &Context, page: &str, dispatch: &Dispatch, ended: Ended) {
    let target = root.get::<Tabs>(TABS).and_then(|tabs| {
        tabs.contexts().into_iter().find(|p| {
            p.get::<Sessions>(SESSIONS)
                .is_some_and(|s| s.identity() == page)
        })
    });
    let sessions = target.as_ref().and_then(|p| p.get::<Sessions>(SESSIONS));
    // 那一页换了会话（不该发生：开出来的页不会被 /new 换走），回复就不是这份的了。
    let sessions = sessions.filter(|s| s.live_session_id() == dispatch.thread);
    let reply = sessions
        .as_ref()
        .and_then(|s| reply_since(s, dispatch.log_len));
    let title = sessions
        .as_ref()
        .and_then(|s| s.live_title())
        .filter(|t| !t.trim().is_empty());
    let text = render_notice(dispatch, title.as_deref(), &ended, reply.as_deref());
    let Some(sub) = root.get::<Subagents>(SUBAGENTS) else {
        return;
    };
    let id = format!("{PROJECT_TASK}:{}", dispatch.thread);
    match route(
        root,
        Some(&dispatch.owner_page),
        Some(&dispatch.owner_session),
    ) {
        JobRoute::Page(to) => {
            let wakes = is_main_identity(&to);
            sub.notify_job_done(&to, &id, text, wakes);
        }
        JobRoute::Held(session) => sub.hold_job_notice(root, &session, &id, text),
        JobRoute::Nowhere => {}
    }
}

/// 日志第 `from` 条之后最后一条有正文的模型回复（只调工具的步骤跳过）。日志被压缩
/// 改短了就退回整份里找。
fn reply_since(sessions: &Sessions, from: usize) -> Option<String> {
    sessions.with_log(|events, _| {
        let start = if from <= events.len() { from } else { 0 };
        events[start..].iter().rev().find_map(|event| match event {
            LogEvent::LlmStream(out) if !out.text.trim().is_empty() => Some(out.text.clone()),
            _ => None,
        })
    })
}

fn render_notice(
    dispatch: &Dispatch,
    title: Option<&str>,
    ended: &Ended,
    reply: Option<&str>,
) -> String {
    let name = project_name(&dispatch.project);
    let session = match title {
        Some(t) => format!("「{t}」（thread_id: {}）", dispatch.thread),
        None => format!("thread_id: {}", dispatch.thread),
    };
    let how = match ended {
        Ended::Turn(TurnEndStatus::Completed) => "这一轮跑完了".to_string(),
        Ended::Turn(TurnEndStatus::Cancelled) => "这一轮被用户停下了，没有跑完".to_string(),
        Ended::Turn(TurnEndStatus::Failed(e)) => format!("这一轮出错停下了：{e}"),
        Ended::Closed => "那个会话被关掉了，这一轮没有跑完".to_string(),
    };
    let mut text = format!(
        "你用 project_task 派到项目 {name}（{}）的会话 {session}：{how}。这是派出去的任务的结果通知，不是用户发的消息。",
        dispatch.project.display()
    );
    match reply {
        Some(reply) => {
            let total = reply.chars().count();
            if total > MAX_REPLY_CHARS {
                let head: String = reply.chars().take(MAX_REPLY_CHARS).collect();
                text.push_str(&format!(
                    "\n它最后的回复（共 {total} 字，下面是前 {MAX_REPLY_CHARS} 字，全文在那个会话里）：\n{head}"
                ));
            } else {
                text.push_str(&format!("\n它最后的回复：\n{reply}"));
            }
        }
        None => text.push_str("\n这一轮没有留下文字回复。"),
    }
    text.push_str("\n要接着在那个会话里说，用 project_task 带上这个 thread_id。");
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dispatch() -> Dispatch {
        Dispatch {
            thread: "t-1".into(),
            project: PathBuf::from("/work/dock"),
            owner_page: "main#2".into(),
            owner_session: "s-chat".into(),
            log_len: 0,
        }
    }

    /// 通知要说清哪个项目、哪个会话、怎么收的尾、它的回复，并说明不是用户的话。
    #[test]
    fn the_notice_names_the_project_the_session_and_the_reply() {
        let text = render_notice(
            &dispatch(),
            Some("跑测试"),
            &Ended::Turn(TurnEndStatus::Completed),
            Some("测试都过了"),
        );
        assert!(text.contains("项目 dock（/work/dock）"), "{text}");
        assert!(text.contains("「跑测试」（thread_id: t-1）"), "{text}");
        assert!(text.contains("这一轮跑完了"), "{text}");
        assert!(text.contains("不是用户发的消息"), "{text}");
        assert!(
            text.ends_with("用 project_task 带上这个 thread_id。"),
            "{text}"
        );
        assert!(text.contains("它最后的回复：\n测试都过了"), "{text}");
    }

    #[test]
    fn a_cut_short_run_says_so() {
        let stopped = render_notice(
            &dispatch(),
            None,
            &Ended::Turn(TurnEndStatus::Cancelled),
            None,
        );
        assert!(stopped.contains("被用户停下了"), "{stopped}");
        assert!(stopped.contains("没有留下文字回复"), "{stopped}");
        let closed = render_notice(&dispatch(), None, &Ended::Closed, None);
        assert!(closed.contains("被关掉了"), "{closed}");
        let long = "字".repeat(MAX_REPLY_CHARS + 5);
        let cut = render_notice(
            &dispatch(),
            None,
            &Ended::Turn(TurnEndStatus::Completed),
            Some(&long),
        );
        assert!(
            cut.contains(&format!("共 {} 字", MAX_REPLY_CHARS + 5)),
            "{cut}"
        );
    }

    /// 只拿这一轮的回复：派活之前的旧回复不算。
    #[test]
    fn the_reply_is_taken_from_this_turn_only() {
        let sessions = Sessions::isolated_as(Context::new(), "probe");
        sessions.append(LogEvent::User("上次".into()));
        sessions.append(LogEvent::LlmStream(crate::LlmOutput {
            text: "上次的结论".into(),
            ..Default::default()
        }));
        let from = sessions.with_log(|events, _| events.len());
        sessions.append(LogEvent::User("这次".into()));
        assert_eq!(reply_since(&sessions, from), None);
        sessions.append(LogEvent::LlmStream(crate::LlmOutput {
            text: "这次的结论".into(),
            ..Default::default()
        }));
        assert_eq!(reply_since(&sessions, from).as_deref(), Some("这次的结论"));
    }

    /// 路径直接认；家目录、根、不存在的目录都拒；名字在不认识时列出认识的项目。
    #[test]
    fn projects_resolve_from_paths_and_refuse_too_wide_ones() {
        let root = Context::new();
        let dir = std::env::temp_dir().join(format!("dock-project-task-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let canonical = dir.canonicalize().unwrap();
        assert_eq!(
            resolve_project(&root, dir.to_str().unwrap()).unwrap(),
            canonical
        );
        assert!(resolve_project(&root, "/").unwrap_err().contains("太宽"));
        if home_dir().is_some() {
            assert!(resolve_project(&root, "~").unwrap_err().contains("太宽"));
        }
        assert!(resolve_project(&root, "/no/such/dir/dock-x")
            .unwrap_err()
            .contains("打不开"));
        let err = resolve_project(&root, "没有这个项目").unwrap_err();
        assert!(err.contains("不认识项目 没有这个项目"), "{err}");
        let _ = std::fs::remove_dir_all(&dir);
    }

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

    /// 权限键按项目分：对一个项目点的「始终允许」不覆盖别的项目；摘要写项目和任务。
    #[test]
    fn the_permission_key_is_per_project() {
        let root = Context::new();
        let a = std::env::temp_dir().join(format!("dock-pt-a-{}", std::process::id()));
        let b = std::env::temp_dir().join(format!("dock-pt-b-{}", std::process::id()));
        std::fs::create_dir_all(&a).unwrap();
        std::fs::create_dir_all(&b).unwrap();
        let args =
            |p: &Path| serde_json::json!({ "project": p, "prompt": "跑一下\n测试" }).to_string();
        let (key_a, summary) = permission_request(&root, &args(&a));
        let (key_b, _) = permission_request(&root, &args(&b));
        assert_eq!(
            key_a,
            format!("project_task:{}", a.canonicalize().unwrap().display())
        );
        assert_ne!(key_a, key_b);
        assert!(summary.contains("开新会话跑：跑一下 测试"), "{summary}");
        assert!(summary.contains("始终允许"), "{summary}");
        let (unknown, _) = permission_request(&root, r#"{"project":"不认识","prompt":"x"}"#);
        assert_eq!(unknown, "project_task");
        let _ = std::fs::remove_dir_all(&a);
        let _ = std::fs::remove_dir_all(&b);
    }
}
