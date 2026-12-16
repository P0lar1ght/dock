//! 自动沉淀（`[memory] auto_deposit`，默认关）：一页的一轮跑完，自上次 flush 以来攒够了
//! 对话就在后台 flush 一次；
//! 收件箱攒够了（`[memory.dream]` 的 `min_sessions` 篇、距上次整理过了 `min_hours`
//! 小时）就自动整理。都用 flush / dream 的同一条路（`flush_model`、记进 `/usage`），
//! 不阻塞这一页，失败只记日志、冷却一阵再试。
//!
//! 只看常驻分页（主代理）：子代理的结论回到父页的对话里，跟着父页沉淀；`/btw` 旁问页
//! 种的是父页的快照，也不单独沉淀。

use std::collections::hash_map::DefaultHasher;
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use cordis::Context;
use dock_base::types::LogEvent;
use dock_memory::dream::{auto_dream_eligibility, DreamEligibility};
use dock_memory::layout::MemoryScope;
use dock_memory::state;

use super::{ops, Memory};
use crate::host::tabs::TabKind;
use crate::names::{SESSIONS, TABS};
use crate::session::log::Sessions;

/// 自上次 flush 以来新增多少字的对话（按 flush 实际会看的算：截短后）才自动 flush。
/// 没配 `flush_model` 时用的是这一页的模型，一次 flush 最多送 12 万字：门槛太低每轮都 flush，太贵。
pub(crate) const AUTO_FLUSH_MIN_CHARS: usize = 20_000;
/// 整理认领的有效期（秒）：持有的进程崩了，过了这么久别的进程可以接手。
pub(crate) const DREAM_CLAIM_TTL_SECS: i64 = 15 * 60;
/// 自动 flush 失败后多久再试（上游一直出错时不每轮都调一次模型）。
const FLUSH_RETRY_AFTER: Duration = Duration::from_secs(10 * 60);
/// 自动整理失败后多久再试。
const DREAM_RETRY_AFTER: Duration = Duration::from_secs(30 * 60);
/// 进度指纹看进度点之前的几条。
const ANCHOR_EVENTS: usize = 4;

/// 自动沉淀在本进程里记的状态：每段会话（按 live session id）flush 到哪了、
/// 各范围自动整理失败后的冷却。
#[derive(Default)]
pub(crate) struct AutoMarks {
    pages: Mutex<HashMap<String, Mark>>,
    dream_failed: Mutex<HashMap<PathBuf, Instant>>,
}

#[derive(Clone, Copy)]
struct Mark {
    /// 日志里从第几条往后还没 flush 过。
    since: usize,
    /// 进度点之前几条的指纹：撤回会截短日志（会话 id 不变），对不上就说明下标作废了。
    anchor: u64,
    /// 正在 flush（同一段会话不叠着 flush）。
    busy: bool,
    /// 上次失败后到这个时刻之前不再试。
    retry_at: Option<Instant>,
}

impl AutoMarks {
    /// flush 过了（自动、手动、压缩前都算）：`seen` 是看过的那一截日志（从头算）。
    pub(crate) fn flushed(&self, session: &str, seen: &[LogEvent]) {
        let mut pages = self.pages.lock().unwrap();
        let mark = pages.entry(session.to_string()).or_insert(Mark {
            since: 0,
            anchor: 0,
            busy: false,
            retry_at: None,
        });
        mark.since = seen.len();
        mark.anchor = anchor(seen);
        mark.retry_at = None;
    }

    /// 开始一次自动 flush，回从第几条往后算；正在 flush、在冷却期里回 `None`。
    /// 第一次见到这段会话、或进度点对不上了（撤回截短了日志），从这一轮开头算。
    fn begin(&self, session: &str, events: &[LogEvent]) -> Option<usize> {
        let mut pages = self.pages.lock().unwrap();
        let fresh = || {
            let since = turn_start(events);
            Mark {
                since,
                anchor: anchor(events.get(..since).unwrap_or(&[])),
                busy: false,
                retry_at: None,
            }
        };
        let mark = pages.entry(session.to_string()).or_insert_with(fresh);
        if mark.busy || mark.retry_at.is_some_and(|at| Instant::now() < at) {
            return None;
        }
        let valid = events
            .get(..mark.since)
            .is_some_and(|seen| anchor(seen) == mark.anchor);
        if !valid {
            let retry_at = mark.retry_at;
            *mark = fresh();
            mark.retry_at = retry_at;
        }
        mark.busy = true;
        Some(mark.since)
    }

    fn end(&self, session: &str, failed: bool) {
        if let Some(mark) = self.pages.lock().unwrap().get_mut(session) {
            mark.busy = false;
            if failed {
                mark.retry_at = Some(Instant::now() + FLUSH_RETRY_AFTER);
            }
        }
    }

    /// 只留还开着的会话（`/new`、恢复、关页之后旧的不再用）。
    pub(crate) fn retain(&self, live: &HashSet<String>) {
        self.pages.lock().unwrap().retain(|id, _| live.contains(id));
    }

    #[cfg(test)]
    pub(crate) fn tracked(&self) -> usize {
        self.pages.lock().unwrap().len()
    }

    fn dream_cooling(&self, scope: &PathBuf) -> bool {
        self.dream_failed
            .lock()
            .unwrap()
            .get(scope)
            .is_some_and(|at| at.elapsed() < DREAM_RETRY_AFTER)
    }

    fn dream_result(&self, scope: &PathBuf, failed: bool) {
        let mut map = self.dream_failed.lock().unwrap();
        if failed {
            map.insert(scope.clone(), Instant::now());
        } else {
            map.remove(scope);
        }
    }
}

/// 进度点之前最后几条的指纹（用户消息正文、模型回复、工具调用 id……）。
fn anchor(seen: &[LogEvent]) -> u64 {
    let mut hasher = DefaultHasher::new();
    let from = seen.len().saturating_sub(ANCHOR_EVENTS);
    for event in seen.get(from..).unwrap_or(&[]) {
        match event {
            LogEvent::User(u) => ("u", u.to_string()).hash(&mut hasher),
            LogEvent::LlmStream(o) => {
                let head: String = o.text.chars().take(200).collect();
                ("a", head).hash(&mut hasher);
                for call in &o.tool_calls {
                    call.id.hash(&mut hasher);
                }
            }
            LogEvent::ToolExecute { id, .. } => ("t", id).hash(&mut hasher),
            other => other.kind().hash(&mut hasher),
        }
    }
    seen.len().hash(&mut hasher);
    hasher.finish()
}

/// 这一轮从日志第几条开始：最近一条用户消息之前的最后一条 `TurnEnd` 之后。
/// 不靠「最后一条 `TurnEnd` 是这一轮的」——被撤回的那一轮结束时不记 `TurnEnd`。
fn turn_start(events: &[LogEvent]) -> usize {
    let Some(last_user) = events.iter().rposition(|e| matches!(e, LogEvent::User(_))) else {
        return events.len();
    };
    events
        .get(..last_user)
        .and_then(|before| {
            before
                .iter()
                .rposition(|e| matches!(e, LogEvent::TurnEnd(_)))
        })
        .map_or(0, |i| i + 1)
}

/// `session/turn-end` 报的那一页（按身份在常驻分页里找；旁问页不算）。
pub(crate) fn page_of(root: &Context, identity: &str) -> Option<Context> {
    root.get::<crate::Tabs>(TABS)?
        .pages()
        .into_iter()
        .filter(|(_, kind)| *kind == TabKind::Normal)
        .map(|(ctx, _)| ctx)
        .find(|p| {
            p.get::<Sessions>(SESSIONS)
                .is_some_and(|s| s.identity() == identity)
        })
}

/// 还开着的会话 id（进度表只留这些）。
pub(crate) fn live_sessions(root: &Context) -> HashSet<String> {
    root.get::<crate::Tabs>(TABS)
        .map(|tabs| {
            tabs.pages()
                .into_iter()
                .filter_map(|(ctx, _)| ctx.get::<Sessions>(SESSIONS))
                .map(|s| s.live_session_id())
                .collect()
        })
        .unwrap_or_default()
}

/// 一轮跑完之后：攒够了就 flush，收件箱攒够了就整理。在那一页的执行上下文里跑
/// （记忆根按那一页的工作目录取）。
pub(crate) async fn after_turn(page: &Context, memory: &Memory) {
    let cfg = memory.config();
    // 默认关：会在后台调模型、花钱（`[memory] auto_deposit = true` 打开）。
    if !memory.enabled() || !cfg.auto_deposit {
        return;
    }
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
    let mut failed = false;
    if ops::new_talk_chars(fresh) >= AUTO_FLUSH_MIN_CHARS {
        // 进度按这份快照的末尾推进：flush 跑着时新追加的（下一轮）还没送过。
        match ops::flush_from(page, false, Some(fresh), Some(events.len())).await {
            Ok(msg) => tracing::info!(target: "dock_memory", %msg, "auto flush"),
            Err(e) => {
                failed = true;
                tracing::warn!(target: "dock_memory", error = %e, "auto flush failed");
            }
        }
    }
    memory.marks().end(&key, failed);
}

async fn dream_if_due(page: &Context, memory: &Memory) {
    let cfg = memory.config();
    let root = memory.root();
    let now = chrono::Utc::now().timestamp();
    for (scope, which) in [
        (&root.workspace, MemoryScope::Workspace),
        (&root.global, MemoryScope::Global),
    ] {
        if memory.marks().dream_cooling(&scope.root) {
            continue;
        }
        let pending = state::pending_observations(scope) as u64;
        let hours = state::last_dream_at(scope).map(|at| ((now - at).max(0) / 3600) as u64);
        if auto_dream_eligibility(hours, pending, &cfg.dream) != DreamEligibility::Ready {
            continue;
        }
        let Some(claim) = state::try_claim_dream(scope, now, DREAM_CLAIM_TTL_SECS) else {
            continue;
        };
        let result = ops::dream_one(page, scope, which).await;
        state::release_dream_claim(scope, &claim);
        match result {
            Ok(msg) => {
                memory.marks().dream_result(&scope.root, false);
                tracing::info!(target: "dock_memory", %msg, "auto dream");
            }
            Err(e) => {
                memory.marks().dream_result(&scope.root, true);
                tracing::warn!(target: "dock_memory", error = %e, "auto dream failed");
            }
        }
    }
}
