//! 分出独立会话（docs/SUBAGENT-FORK.md 第 3 节，P3）：和发起调用的那一页平级的新会话，
//! 不交回结果，用户在它自己的页面里接着推进。来源照记（`by: model`、哪次调用），没有 owner。
//!
//! 只分得出「自己」（`subagent_type: self`）：角色是子代理定义，不是一份完整的预设。
//! 要不要分由用户点头——`task` 那边先过权限门，再调这里。

use cordis::Context;

use crate::agent::presets::AgentPresets;
use crate::host::session_port::SessionRef;
use crate::host::tabs::Tabs;
use crate::names::{AGENT_PRESETS, SESSIONS, SESSION_PORT, TABS};
use crate::session::lineage::{now_ms, ForkPoint, Lineage, Origin, Seed};
use crate::session::log::{ForkSnapshot, Sessions};

use super::types::ForkSeed;

/// 从 `caller` 那一页分出一个独立会话，送去第一条消息，回新会话的 id。
///
/// `seed.context` 是 fork 时新会话带着 `caller` 最近一次请求的历史；`empty` 时空白起步。
/// 新会话在 `caller` 的工作目录下、用它此刻的预设。`task` 是那次工具调用的 id（记进来源）。
pub async fn spawn_independent(
    caller: &Context,
    seed: ForkSeed,
    description: &str,
    prompt: &str,
    task: Option<String>,
) -> Result<String, String> {
    let tabs = caller
        .get::<Tabs>(TABS)
        .ok_or("没有分页服务，分不出独立会话")?;
    let sessions = caller.get::<Sessions>(SESSIONS).ok_or("这一页没有会话")?;
    let source = sessions.live_session_id();
    if source.is_empty() {
        return Err("这个会话还没落盘，分不出独立会话".into());
    }
    let cwd = crate::session::cwd::session_cwd(caller);
    let source_lineage = sessions.lineage();
    let lineage = Lineage {
        root: Lineage::root_of(&source, source_lineage.as_ref()),
        parent: source.clone(),
        at: ForkPoint {
            events: sessions.events().len(),
            turn: None,
        },
        context: seed.context,
        agent: "self".into(),
        by: Origin::Model,
        task,
        time: now_ms(),
    };
    let page = match seed.context {
        Seed::Fork => {
            let cut = seed.history.len();
            tabs.fork_session(
                &source,
                &cwd,
                ForkSnapshot {
                    events: seed.history,
                    times: Vec::new(),
                    compact_prefix: None,
                    compact_from: 0,
                    whole: false,
                    title: Some(description.to_string()),
                    cut,
                    through_user: None,
                    source_lineage,
                    lineage: Some(lineage),
                },
            )
            .await?
        }
        Seed::Empty => {
            let preset = caller
                .get::<AgentPresets>(AGENT_PRESETS)
                .map(|p| p.current_id());
            let page = tabs
                .open_new_session_from(caller.clone(), &cwd, preset.as_deref())
                .await?;
            if let Some(s) = page.get::<Sessions>(SESSIONS) {
                s.set_lineage(Some(lineage));
            }
            page
        }
    };
    let new = page.get::<Sessions>(SESSIONS).ok_or("新会话没有会话服务")?;
    new.set_live_title(description.to_string());
    let port = page
        .get::<SessionRef>(SESSION_PORT)
        .ok_or("新会话没有会话入口")?;
    port.submit(first_message(seed.context, prompt), true);
    Ok(new.live_session_id())
}

/// 独立会话收到的第一条消息：说明它从哪来、不用交回，再接任务。
fn first_message(context: Seed, prompt: &str) -> String {
    let note = match context {
        Seed::Fork => "This session was forked from another one: everything above is that conversation so far. Continue with the task below on your own; you do not report back, the user follows up here.",
        Seed::Empty => "This session was split off from another one and starts blank. Work on the task below on your own; you do not report back, the user follows up here.",
    };
    format!("{note}\n\n{prompt}")
}
