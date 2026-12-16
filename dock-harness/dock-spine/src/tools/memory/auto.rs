//! 自动沉淀：一页的一轮跑完，自上次 flush 以来攒够了对话就在后台 flush 一次；
//! 收件箱攒够了（`[memory.dream]` 的 `min_sessions` 篇、距上次整理过了 `min_hours`
//! 小时）就自动整理。都用 flush / dream 的同一条路（`flush_model`、记进 `/usage`），
//! 不阻塞这一页，失败只记日志。
//!
//! 只看分页（主代理）：子代理的结论回到父页的对话里，跟着父页沉淀。

use std::collections::HashMap;
use std::sync::Mutex;

use cordis::Context;
use dock_base::types::LogEvent;
use dock_memory::dream::{auto_dream_eligibility, DreamEligibility};
use dock_memory::layout::MemoryScope;
use dock_memory::state;

use super::{ops, Memory};
use crate::names::{SESSIONS, TABS};
use crate::session::log::Sessions;

/// 自上次 flush 以来新增多少字的对话（按 flush 实际会看的算：工具输出截短后）才自动 flush。
/// 没配 `flush_model` 时用的是这一页的模型，一次 flush 最多送 12 万字：门槛太低每轮都 flush，太贵。
pub(crate) const AUTO_FLUSH_MIN_CHARS: usize = 20_000;
/// 整理认领的有效期（秒）：持有的进程崩了，过了这么久别的进程可以接手。
const DREAM_CLAIM_TTL_SECS: i64 = 15 * 60;

/// 每段会话（按 live session id）自动 flush 的进度：日志里从第几条往后还没 flush 过、
/// 是不是正在 flush（同一段会话不叠着 flush）。只在本进程里记。
#[derive(Default)]
pub(crate) struct AutoMarks {
    pages: Mutex<HashMap<String, Mark>>,
}

#[derive(Clone, Copy)]
struct Mark {
    since: usize,
    busy: bool,
}

impl AutoMarks {
    /// flush 过了（自动、手动、压缩前都算）：日志前 `len` 条都算看过。
    pub(crate) fn flushed(&self, session: &str, len: usize) {
        let mut pages = self.pages.lock().unwrap();
        let mark = pages.entry(session.to_string()).or_insert(Mark {
            since: len,
            busy: false,
        });
        mark.since = mark.since.max(len);
    }

    /// 开始一次自动 flush：正在 flush 就 `None`；第一次见到这段会话从这一轮开头算
    /// （恢复出来的会话，以前的部分可能早就 flush 过了）。
    fn begin(&self, session: &str, events: &[LogEvent]) -> Option<usize> {
        let mut pages = self.pages.lock().unwrap();
        let mark = pages.entry(session.to_string()).or_insert(Mark {
            since: turn_start(events),
            busy: false,
        });
        if mark.busy {
            return None;
        }
        mark.busy = true;
        Some(mark.since)
    }

    fn end(&self, session: &str) {
        if let Some(mark) = self.pages.lock().unwrap().get_mut(session) {
            mark.busy = false;
        }
    }
}

/// 这一轮从日志第几条开始：上一条 `TurnEnd` 之后（最后一条是这一轮自己的）。
fn turn_start(events: &[LogEvent]) -> usize {
    let ends: Vec<usize> = events
        .iter()
        .enumerate()
        .filter(|(_, e)| matches!(e, LogEvent::TurnEnd(_)))
        .map(|(i, _)| i)
        .collect();
    match ends.len() {
        0 | 1 => 0,
        n => ends.get(n - 2).map_or(0, |i| i + 1),
    }
}

/// `session/turn-end` 报的那一页（按身份在分页里找）。
pub(crate) fn page_of(root: &Context, identity: &str) -> Option<Context> {
    root.get::<crate::Tabs>(TABS)?
        .contexts()
        .into_iter()
        .find(|p| {
            p.get::<Sessions>(SESSIONS)
                .is_some_and(|s| s.identity() == identity)
        })
}

/// 一轮跑完之后：攒够了就 flush，收件箱攒够了就整理。在那一页的执行上下文里跑
/// （记忆根按那一页的工作目录取）。
pub(crate) async fn after_turn(page: &Context, memory: &Memory) {
    if !memory.enabled() {
        return;
    }
    let cfg = memory.config();
    if cfg.flush.enabled {
        flush_if_enough(page, memory).await;
    }
    if cfg.dream.enabled {
        dream_if_due(page, memory).await;
    }
}

async fn flush_if_enough(page: &Context, memory: &Memory) {
    let Some(sessions) = page.get::<Sessions>(SESSIONS) else {
        return;
    };
    let key = sessions.live_session_id();
    let events = sessions.events();
    let Some(since) = memory.marks().begin(&key, &events) else {
        return;
    };
    let fresh = events.get(since..).unwrap_or(&[]);
    if ops::new_talk_chars(fresh) >= AUTO_FLUSH_MIN_CHARS {
        match ops::flush_from(page, false, Some(fresh)).await {
            Ok(msg) => tracing::info!(target: "dock_memory", %msg, "auto flush"),
            Err(e) => tracing::warn!(target: "dock_memory", error = %e, "auto flush failed"),
        }
    }
    memory.marks().end(&key);
}

async fn dream_if_due(page: &Context, memory: &Memory) {
    let cfg = memory.config();
    let root = memory.root();
    let now = chrono::Utc::now().timestamp();
    for (scope, which) in [
        (&root.workspace, MemoryScope::Workspace),
        (&root.global, MemoryScope::Global),
    ] {
        let pending = state::pending_observations(scope) as u64;
        let hours = state::last_dream_at(scope).map(|at| ((now - at).max(0) / 3600) as u64);
        if auto_dream_eligibility(hours, pending, &cfg.dream) != DreamEligibility::Ready {
            continue;
        }
        if !state::try_claim_dream(scope, now, DREAM_CLAIM_TTL_SECS) {
            continue;
        }
        match ops::dream_one(page, scope, which).await {
            Ok(msg) => tracing::info!(target: "dock_memory", %msg, "auto dream"),
            Err(e) => tracing::warn!(target: "dock_memory", error = %e, "auto dream failed"),
        }
        state::release_dream_claim(scope);
    }
}
