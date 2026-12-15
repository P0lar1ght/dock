//! 上下文条目的解析：`agent/step-start` 上各插件排进来的 [`ContextItem`]，循环在
//! 采样前按 [`Refresh`] 对照**模型看得到的历史**决定哪些真的进历史，再分成前导与
//! 尾部（docs/HARNESS-POLICY.md 第 3 节）。
//!
//! 「标记开头 + 找历史里最近一份 + 不一样才注」以前每颗插件各写一份（规约、记忆、
//! 两份目录、名册、组员名册、日常聊天），这里是唯一的一份：插件只渲染正文、说清
//! `refresh`，重不重发、压缩后补、`/resume` 回放旧版都在这里判。

use cordis::Context;
use dock_base::types::{ContextItem, ContextPlace, LogEvent, Refresh, StepStart};

use crate::names::STEP_START;
use crate::session::log::Sessions;

/// 解析好的一步：`(前导, 尾部)`，各自按槽位排（同槽按放进来的先后）。
pub type Resolved = (Vec<String>, Vec<String>);

/// 按 [`Refresh`] 过滤条目，再按位置分开、按槽位排。
///
/// 历史只读一次：一步里所有要对照的条目共用同一份 `model_history`。同一步里两条
/// 共用标记的条目各判各的（都对照这一步开始时的历史）。
pub fn resolve(sessions: &Sessions, items: Vec<ContextItem>) -> Resolved {
    let needs_history = items
        .iter()
        .any(|i| matches!(i.refresh, Refresh::Changed | Refresh::Replace));
    let history = needs_history.then(|| sessions.model_history());
    let mut preamble = Vec::new();
    let mut tail = Vec::new();
    for item in items {
        let keep = match item.refresh {
            Refresh::Every => true,
            Refresh::Changed => {
                latest_copy(history.as_deref().unwrap_or_default(), &item)
                    != Some(item.body.as_str())
            }
            Refresh::Replace => latest_copy(history.as_deref().unwrap_or_default(), &item)
                .is_some_and(|latest| latest != item.body),
            Refresh::Once => {
                let markers = item.effective_markers();
                !sessions.with_log(|events, _| {
                    events.iter().any(
                        |e| matches!(e, LogEvent::SystemReminder(t) if starts_with_any(t, &markers)),
                    )
                })
            }
        };
        if !keep || item.body.trim().is_empty() {
            continue;
        }
        match item.place {
            ContextPlace::Preamble => preamble.push(item),
            ContextPlace::Tail => tail.push(item),
        }
    }
    (bodies(preamble), bodies(tail))
}

/// 跑一次 `agent/step-start` 再解析。`exec` 是正在跑的这个 agent 的 ctx（子代理是它
/// 自己的隔离 ctx）；调用方负责把它挂成 task-local（[`crate::tools::registry::with_exec_ctx`]），
/// handler 才拿得到它。
pub fn step_start(exec: &Context, sessions: &Sessions, step: usize) -> Resolved {
    let start = StepStart::new(step, sessions.identity());
    let seed = start.clone();
    let items = exec.waterfall(STEP_START, start, move || seed).into_items();
    resolve(sessions, items)
}

/// [`step_start`] 的前导 + 尾部连在一起，挂好 task-local 再跑——给只关心「这一步会
/// 注哪些」的调用方（测试、预览）。
pub fn step_start_reminders(exec: &Context, step: usize) -> Vec<String> {
    let Some(sessions) = exec.get::<Sessions>(crate::names::SESSIONS) else {
        return Vec::new();
    };
    let (mut all, tail) =
        crate::tools::registry::with_exec_ctx(exec, || step_start(exec, &sessions, step));
    all.extend(tail);
    all
}

/// 历史里 `item` 最近的一份副本（认 [`ContextItem::markers`]）。
pub fn latest_copy<'a>(history: &'a [LogEvent], item: &ContextItem) -> Option<&'a str> {
    // 标记只算一次：没写 `markers` 时默认标记要从正文里截，逐条历史重算就是逐条分配。
    let markers = item.effective_markers();
    history.iter().rev().find_map(|e| match e {
        LogEvent::SystemReminder(text) if starts_with_any(text, &markers) => Some(text.as_str()),
        _ => None,
    })
}

/// 与 [`ContextItem::is_copy`] 同一判法，标记由调用方先算好。
fn starts_with_any(text: &str, markers: &[String]) -> bool {
    markers
        .iter()
        .any(|m| !m.is_empty() && text.starts_with(m.as_str()))
}

/// 历史里以 `markers` 之一开头的最近一条（`/context` 报「实际注入的那份」用）。
pub fn latest_with_markers(history: &[LogEvent], markers: &[&str]) -> Option<String> {
    history.iter().rev().find_map(|e| match e {
        LogEvent::SystemReminder(text) if markers.iter().any(|m| text.starts_with(m)) => {
            Some(text.clone())
        }
        _ => None,
    })
}

fn bodies(mut items: Vec<ContextItem>) -> Vec<String> {
    items.sort_by_key(|i| i.order);
    items.into_iter().map(|i| i.body).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sessions_with(history: Vec<LogEvent>) -> Sessions {
        let sessions = Sessions::new(Context::new());
        sessions.seed(history);
        sessions
    }

    fn item(refresh: Refresh, body: &str) -> ContextItem {
        ContextItem::preamble("x", 5, body)
            .refresh(refresh)
            .marker("<system-reminder>\n# 标题")
    }

    const V1: &str = "<system-reminder>\n# 标题\nv1\n</system-reminder>";
    const V2: &str = "<system-reminder>\n# 标题\nv2\n</system-reminder>";

    #[tokio::test]
    async fn changed_injects_when_missing_or_different_and_skips_when_equal() {
        let empty = sessions_with(vec![]);
        assert_eq!(resolve(&empty, vec![item(Refresh::Changed, V1)]).0, [V1]);
        let same = sessions_with(vec![LogEvent::SystemReminder(V1.into())]);
        assert!(resolve(&same, vec![item(Refresh::Changed, V1)])
            .0
            .is_empty());
        let older = sessions_with(vec![LogEvent::SystemReminder(V2.into())]);
        assert_eq!(resolve(&older, vec![item(Refresh::Changed, V1)]).0, [V1]);
    }

    /// 最近一份才算：v1 → v2 → 又改回 v1，要再发一次 v1。
    #[tokio::test]
    async fn changed_compares_against_the_latest_copy_only() {
        let s = sessions_with(vec![
            LogEvent::SystemReminder(V1.into()),
            LogEvent::SystemReminder(V2.into()),
        ]);
        assert_eq!(resolve(&s, vec![item(Refresh::Changed, V1)]).0, [V1]);
    }

    #[tokio::test]
    async fn replace_needs_a_previous_copy() {
        let empty = sessions_with(vec![]);
        assert!(resolve(&empty, vec![item(Refresh::Replace, V1)])
            .0
            .is_empty());
        let older = sessions_with(vec![LogEvent::SystemReminder(V2.into())]);
        assert_eq!(resolve(&older, vec![item(Refresh::Replace, V1)]).0, [V1]);
        let same = sessions_with(vec![LogEvent::SystemReminder(V1.into())]);
        assert!(resolve(&same, vec![item(Refresh::Replace, V1)])
            .0
            .is_empty());
    }

    #[tokio::test]
    async fn once_looks_at_the_whole_log() {
        let s = sessions_with(vec![LogEvent::SystemReminder(V2.into())]);
        assert!(resolve(&s, vec![item(Refresh::Once, V1)]).0.is_empty());
        let empty = sessions_with(vec![]);
        assert_eq!(resolve(&empty, vec![item(Refresh::Once, V1)]).0, [V1]);
    }

    #[tokio::test]
    async fn places_split_and_sort_by_slot_keeping_put_order_on_ties() {
        let s = sessions_with(vec![]);
        let (pre, tail) = resolve(
            &s,
            vec![
                ContextItem::tail("b", 13, "team"),
                ContextItem::tail("c", 13, "checkin"),
                ContextItem::tail("a", 10, "todo"),
                ContextItem::preamble("m", 7, "memory"),
                ContextItem::preamble("r", 5, "rules"),
            ],
        );
        assert_eq!(pre, ["rules", "memory"]);
        assert_eq!(tail, ["todo", "team", "checkin"]);
    }

    #[tokio::test]
    async fn blank_bodies_never_land() {
        let s = sessions_with(vec![]);
        let (pre, tail) = resolve(&s, vec![ContextItem::tail("x", 1, "  \n")]);
        assert!(pre.is_empty() && tail.is_empty());
    }
}
