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
//!
//! 跨会话的能力归 Orchestration：这颗工具是模型的入口，和插件的 `host.session_*` 同在
//! `dock-orchestrator`（原在 `dock-spine/src/tools/project_task/`）。认项目的规矩在 spine 的
//! [`dock_spine::resolve_project`] 一份，聊天页的背景提醒在 spine 的 `chat` 视图。

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use cordis::{plugin, Context, Inject, Plugin};
use dock_spine::lineage::{now_ms, ForkPoint, Lineage, Origin, Seed};
use dock_spine::{
    exec_ctx, is_chat_dir, is_main_identity, job_route as route, own_registered, page_sessions,
    project_name, resolve_project, session_home, AgentPresets, JobRoute, LogEvent, PageClosed,
    PageTurnEnd, PermissionFn, Roster, SessionRef, Sessions, Subagents, Tabs, ToolBody, ToolCall,
    ToolResult, ToolSpec, Tools, TurnEndStatus, AGENT_PRESETS, PROJECT_TASK, ROSTER, SESSIONS,
    SESSION_PORT, SESSION_TURN_END, SUBAGENTS, TABS, TABS_PAGE_CLOSED, TOOLS,
};
use serde_json::Value;

const MAX_REPLY_CHARS: usize = 12_000;

const DESCRIPTION: &str = "Start or continue work in a project: opens a new Dock session in that project directory (it shows up in the user's sidebar under that project), or continues an existing session, sends it `prompt`, and returns right away with the session's thread_id. When that session's turn ends, its final reply is delivered back here as a notification and wakes this conversation -- do not poll or wait for it, and do not repeat the work yourself.\n\n\
Use it when the user asks to actually do something in one of their projects (\"go run X in the dock project\", \"fix this in my blog repo\") while talking here. The other session starts with no memory of this conversation: write `prompt` as a complete, self-contained brief (goal, relevant decisions from this chat, constraints, what to report back).\n\n\
- list: true to see what is going on instead of sending anything: recent sessions per project with their thread_id, whether they are running, and which ones you started (read-only, no prompt needed; narrow it with project)\n\
- project: a project name the user has used Dock in (matched against the folder name of known projects), or an absolute path / ~/ path to a directory\n\
- thread_id: send to an existing session (one from list, or one you started earlier) instead of opening a new one; project can then be omitted. Refused while that session is still running.\n\
- The new session inherits this page's model and permission mode; its edits and commands go through its own permission prompts, shown on that session.";

const PARAMS: &str = r#"{"type":"object","properties":{"list":{"type":"boolean","description":"true = list recent sessions per project (thread_id, running or not, which ones you started) instead of sending anything. Read-only."},"project":{"type":"string","description":"Project name (folder name of a project the user has used Dock in) or an absolute / ~/ path to a directory. With list: only that project."},"prompt":{"type":"string","description":"The task, as a complete self-contained brief: the other session has none of this conversation. Required unless list is true."},"title":{"type":"string","description":"Short title for the new session (shown in the sidebar)."},"preset":{"type":"string","description":"Agent preset id for the new session. Omit to inherit this page's."},"thread_id":{"type":"string","description":"Send to an existing session (from list, or one you started) instead of opening a new one."}}}"#;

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
        ctx.effect("project-task", |scope| {
            scope.own(ended);
            scope.own(closed);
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
            vec![tools.register_with_permission(
                ToolSpec {
                    name: PROJECT_TASK.into(),
                    description: DESCRIPTION.into(),
                    parameters_json: PARAMS.into(),
                },
                body,
                // 派活按项目过门：对一个项目「始终允许」不覆盖别的项目。
                // 只列出状态（list）不改任何东西：不过门。
                Arc::new(|exec: &Context, args: &str| {
                    let v: Value = serde_json::from_str(args).unwrap_or(Value::Null);
                    (!is_list(&v)).then(|| permission_request(exec, args))
                }) as PermissionFn,
            )?],
        )?;
        Ok(None)
    })
}

fn tool_result(call: ToolCall, content: impl Into<String>) -> ToolResult {
    ToolResult {
        call_id: call.id,
        name: call.name,
        content: content.into(),
        ..Default::default()
    }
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
    let sessions = page_sessions(&exec)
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
    let caller = match caller(root) {
        Ok(c) => c,
        Err(e) => return failed(call, e),
    };
    if is_list(&args) {
        return match list_sessions(root, &caller, text_arg(&args, "project")) {
            Ok(text) => tool_result(call, text),
            Err(e) => failed(call, e),
        };
    }
    let Some(prompt) = text_arg(&args, "prompt").map(str::to_string) else {
        return failed(
            call,
            "prompt 不能为空（只想看看各项目的会话就传 list: true）",
        );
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
        // 来源：谁派的（模型、这次调用），Spatial / 侧栏按它把派出去的会话连回派活的那段。
        sessions.set_lineage(Some(dispatch_lineage(&caller, &page, &call.id)));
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

fn is_list(v: &Value) -> bool {
    v.get("list").and_then(Value::as_bool).unwrap_or(false)
}

/// 新开的会话的来源：父会话 = 派活的那段，从它此刻分出（空白起步，只带任务），`by: model`，
/// `task` 记这次调用的 id；`agent` 是新会话用的预设（和派活那段一样就记 `self`）。
fn dispatch_lineage(caller: &Caller, page: &Context, call_id: &str) -> Lineage {
    let parent = caller.sessions.live_session_id();
    let events = caller.sessions.events();
    let turns = events
        .iter()
        .filter(|e| matches!(e, LogEvent::User(_)))
        .count();
    let preset = |ctx: &Context| {
        ctx.get::<AgentPresets>(AGENT_PRESETS)
            .map(|p| p.current_id())
    };
    let agent = match (preset(page), preset(&caller.page)) {
        (Some(mine), Some(theirs)) if mine != theirs => mine,
        _ => "self".to_string(),
    };
    Lineage {
        root: Lineage::root_of(&parent, caller.sessions.lineage().as_ref()),
        parent,
        at: ForkPoint {
            events: events.len(),
            turn: turns.checked_sub(1),
        },
        context: Seed::Empty,
        agent,
        by: Origin::Model,
        task: Some(call_id.to_string()),
        time: now_ms(),
        ..Lineage::default()
    }
}

/// 列出时每个项目最多列几个会话、一共最多列几个。
const LIST_PER_PROJECT: usize = 8;
const LIST_TOTAL: usize = 40;

/// `list: true`：最近的会话按项目分组（新到旧），带 thread_id、在不在跑、是不是你派的、
/// 最后一句。日常聊天的会话和这段会话自己不列。
fn list_sessions(root: &Context, caller: &Caller, project: Option<&str>) -> Result<String, String> {
    let only = project.map(|raw| resolve_project(root, raw)).transpose()?;
    let roster = root.get::<Roster>(ROSTER).ok_or("会话名册没有挂载")?;
    let tabs = root.get::<Tabs>(TABS);
    let me = caller.sessions.live_session_id();
    let mut groups: Vec<(PathBuf, Vec<String>)> = Vec::new();
    let mut total = 0;
    for entry in roster.list() {
        if total >= LIST_TOTAL {
            break;
        }
        if entry.id == me || entry.cwd.as_os_str().is_empty() || is_chat_dir(&entry.cwd) {
            continue;
        }
        // 名册里的 cwd 已是真实路径（开页时 enter_workspace 规范过），和 resolve_project 的结果直接比。
        if only.as_ref().is_some_and(|p| p != &entry.cwd) {
            continue;
        }
        let at = match groups.iter().position(|(p, _)| p == &entry.cwd) {
            Some(i) => i,
            None => {
                groups.push((entry.cwd.clone(), Vec::new()));
                groups.len() - 1
            }
        };
        if groups[at].1.len() >= LIST_PER_PROJECT {
            continue;
        }
        let page = tabs.as_ref().and_then(|t| page_of_session(t, &entry.id));
        let port = page
            .as_ref()
            .and_then(|p| p.get::<SessionRef>(SESSION_PORT));
        let status = match port {
            Some(p) if p.working() => "在跑",
            Some(p) if p.has_queued() => "排着消息",
            Some(_) => "开着、闲着",
            None => "关着",
        };
        let title = if entry.title.trim().is_empty() {
            "（没有标题）".to_string()
        } else {
            entry.title.clone()
        };
        let mine = entry
            .lineage
            .as_ref()
            .is_some_and(|l| l.parent == me && l.by == Origin::Model);
        let mut line = format!(
            "- 「{title}」 thread_id: {} · {status} · {}{}",
            entry.id,
            ago(entry.updated),
            if mine { " · 你派的" } else { "" }
        );
        let summary = entry
            .summary
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        if !summary.is_empty() {
            let short: String = summary.chars().take(80).collect();
            let more = if summary.chars().count() > 80 {
                "…"
            } else {
                ""
            };
            line.push_str(&format!("\n  最后：{short}{more}"));
        }
        groups[at].1.push(line);
        total += 1;
    }
    if groups.is_empty() {
        return Ok(match only {
            Some(p) => format!("项目 {}（{}）里还没有会话。", project_name(&p), p.display()),
            None => "还没有任何项目里的会话。".to_string(),
        });
    }
    let mut out = String::from("最近的会话（按项目，新到旧）。接着某个会话说：project_task 带上它的 thread_id；在跑的等它的结果送回来再发。\n");
    for (path, lines) in groups {
        out.push_str(&format!(
            "\n项目 {}（{}）\n",
            project_name(&path),
            path.display()
        ));
        for line in lines {
            out.push_str(&line);
            out.push('\n');
        }
    }
    Ok(out.trim_end().to_string())
}

/// 「3 分钟前」「2 小时前」「5 天前」。
fn ago(at: std::time::SystemTime) -> String {
    let secs = at.elapsed().map(|d| d.as_secs()).unwrap_or(0);
    match secs {
        0..=59 => "刚刚".into(),
        60..=3599 => format!("{} 分钟前", secs / 60),
        3600..=86_399 => format!("{} 小时前", secs / 3600),
        _ => format!("{} 天前", secs / 86_400),
    }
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
        let project = session_home(&page);
        only_projects(thread, &project)?;
        return Ok((page, project, false));
    }
    let cwd = thread_cwd(root, thread)?;
    only_projects(thread, &cwd)?;
    let page = tabs.open_session(thread, &cwd).await?;
    Ok((page, cwd, false))
}

/// 只派到项目里的会话：不绑项目的会话（另一段 Master / 日常聊天）、记不出目录的都拒，
/// 和 `list` 列出来的范围一致。
fn only_projects(thread: &str, cwd: &std::path::Path) -> Result<(), String> {
    if cwd.as_os_str().is_empty() || is_chat_dir(cwd) {
        return Err(format!(
            "会话 {thread} 是一段不绑项目的会话，project_task 只派到项目里的会话"
        ));
    }
    Ok(())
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

/// 权限请求：键按项目记（对一个项目「始终允许」不覆盖别的项目），摘要写明项目和任务。
/// 项目解析不出来时按工具名问（反正执行时会报错）。
fn permission_request(exec: &Context, arguments: &str) -> (String, String) {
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
                    .map(|p| session_home(&p))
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
    use std::path::Path;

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
        sessions.append(LogEvent::LlmStream(dock_spine::LlmOutput {
            text: "上次的结论".into(),
            ..Default::default()
        }));
        let from = sessions.with_log(|events, _| events.len());
        sessions.append(LogEvent::User("这次".into()));
        assert_eq!(reply_since(&sessions, from), None);
        sessions.append(LogEvent::LlmStream(dock_spine::LlmOutput {
            text: "这次的结论".into(),
            ..Default::default()
        }));
        assert_eq!(reply_since(&sessions, from).as_deref(), Some("这次的结论"));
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
