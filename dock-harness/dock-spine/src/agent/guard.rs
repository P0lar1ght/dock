//! 内置的循环守卫（`loop-guard`）：`agent/step-end` 上的默认策略
//! （docs/HARNESS-POLICY.md P4）。
//!
//! 循环只数事实（连着几次空采样、连着几步一模一样，见 [`super::stationarity`]），
//! 这里决定提醒什么、到几次停下：
//!
//! - `loop.empty`：只给了推理、没有正文也没有工具调用。前两次提醒接着做，第 3 次停下。
//! - `loop.stationary`：原地打转。一步里全是 `read_file` / `todo_write` 的第 4 次提醒、
//!   第 8 次停；别的第 8 次提醒、第 12 次停；只有一颗 `bash true` 的第 4 次直接停。
//!
//! 插件按 id `suppress` 掉它们、换自己的阈值和文案。全被压掉时循环还有一道压不掉的
//! 兜底（[`crate::agent::runtime`] 里的上限），不会无限空转。
//!
//! 无状态：每次只看载荷里的事实。所以挂在根上一份就够，分页、子代理都经它
//! （waterfall 穿透各个隔离页）。

use cordis::{plugin, Inject, Plugin};
use dock_base::types::{ContextItem, RepeatClass, StepEnd, StepKind, ORDER_STEP_END_GUARD};

use crate::agent::stationarity::Repeat;
use crate::names::STEP_END;

/// 空采样的提醒 / 停下票 id。
pub const ITEM_EMPTY: &str = "loop.empty";
/// 原地打转的提醒 / 停下票 id。
pub const ITEM_STATIONARY: &str = "loop.stationary";

/// 连着几次空采样就停下。
pub const MAX_EMPTY_SAMPLES: u32 = 3;
const NUDGE_TIGHT: u32 = 4;
const STOP_TIGHT: u32 = 8;
const NUDGE: u32 = 8;
const STOP: u32 = 12;
const STOP_TRUE_NOOP: u32 = 4;
const _: () = assert!(NUDGE_TIGHT < STOP_TIGHT);
const _: () = assert!(NUDGE < STOP);

pub(crate) const EMPTY_SAMPLE_REMINDER: &str = "<system-reminder>\n上一步只有推理，没有正文也没有工具调用，什么都没有交出来。接着做你打算做的下一步：要调用工具就用工具调用发出来（不要写在推理里）；已经做完了就直接回复。\n</system-reminder>";

/// 空采样停下时给用户看的说明。
pub(crate) fn empty_stop_reason(streak: u32) -> String {
    format!("模型连续 {streak} 次只给了推理，没有正文也没有工具调用，已停下。发一条新消息可继续。")
}

/// 原地打转停下时给用户看的说明（和 [`crate::Error::Stationary`] 的文案是同一句）。
pub(crate) fn stationary_stop_reason(tool: &str, run: u32) -> String {
    crate::Error::Stationary {
        tool: tool.to_string(),
        run,
    }
    .to_string()
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Verdict {
    Go,
    /// 落这条 `<system-reminder>` 再接着跑。同一串重复只提醒一次。
    Nudge(String),
    /// 停下这一轮。
    Stop {
        tool: String,
        run: u32,
    },
}

/// 内置的原地打转策略。重复数每步加一，所以「等于门槛」那一步正好提醒一次。
pub(crate) fn stationary_verdict(repeat: &Repeat) -> Verdict {
    let (nudge, stop) = match repeat.class {
        RepeatClass::Noop => (None, STOP_TRUE_NOOP),
        RepeatClass::Tight => (Some(NUDGE_TIGHT), STOP_TIGHT),
        RepeatClass::Normal => (Some(NUDGE), STOP),
    };
    if repeat.run >= stop {
        return Verdict::Stop {
            tool: repeat.tool.clone(),
            run: repeat.run,
        };
    }
    if nudge == Some(repeat.run) {
        return Verdict::Nudge(nudge_reminder(&repeat.tool, repeat.run));
    }
    Verdict::Go
}

fn nudge_reminder(tool: &str, run: u32) -> String {
    format!(
        "<system-reminder>\n你已经连着 {run} 步用完全相同的参数调用 `{tool}`，看起来卡在了循环里。\
         别再重复这一步。在等后台命令或任务的话，它跑完会自动通知你，不用反复查。没法推进就停下，\
         告诉用户你在等什么。同样的调用再重复下去，这一轮会被自动停下。\n</system-reminder>"
    )
}

/// 把内置策略的结论写进载荷：提醒是条目，停下是票，都带 id。
pub(crate) fn apply(end: &mut StepEnd) {
    match end.kind {
        StepKind::Empty => {
            if end.empty_streak >= MAX_EMPTY_SAMPLES {
                end.stop(
                    ITEM_EMPTY,
                    ORDER_STEP_END_GUARD,
                    empty_stop_reason(end.empty_streak),
                );
            } else {
                end.put(ContextItem::tail(
                    ITEM_EMPTY,
                    ORDER_STEP_END_GUARD,
                    EMPTY_SAMPLE_REMINDER,
                ));
            }
        }
        StepKind::Tools => {
            let repeat = Repeat {
                run: end.repeat_run,
                tool: end.repeat_tool.clone(),
                class: end.repeat_class,
            };
            match stationary_verdict(&repeat) {
                Verdict::Go => {}
                Verdict::Nudge(body) => {
                    end.put(ContextItem::tail(
                        ITEM_STATIONARY,
                        ORDER_STEP_END_GUARD,
                        body,
                    ));
                }
                Verdict::Stop { tool, run } => {
                    end.stop(
                        ITEM_STATIONARY,
                        ORDER_STEP_END_GUARD,
                        stationary_stop_reason(&tool, run),
                    );
                }
            }
        }
    }
}

pub fn loop_guard() -> Plugin {
    plugin("loop-guard", Inject::new(), |ctx, _: &()| {
        let handle = ctx.on_waterfall(STEP_END, |end: StepEnd, args| {
            let mut next = args.next::<StepEnd>().unwrap_or(end);
            apply(&mut next);
            next
        })?;
        Ok(Some(handle))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn empty(streak: u32) -> StepEnd {
        StepEnd::new(
            0,
            "main",
            StepKind::Empty,
            Vec::new(),
            streak,
            0,
            "",
            RepeatClass::Normal,
        )
    }

    #[test]
    fn empty_samples_are_nudged_twice_then_stopped() {
        for streak in 1..MAX_EMPTY_SAMPLES {
            let mut end = empty(streak);
            apply(&mut end);
            assert_eq!(end.decision(), None);
            assert_eq!(end.items().len(), 1);
            assert_eq!(end.items()[0].body, EMPTY_SAMPLE_REMINDER);
        }
        let mut end = empty(MAX_EMPTY_SAMPLES);
        apply(&mut end);
        let (id, reason) = end.decision().expect("第 3 次停下");
        assert_eq!(id, ITEM_EMPTY);
        assert!(reason.contains("连续 3 次只给了推理"), "{reason}");
        assert!(end.items().is_empty(), "停下的那一步不再提醒");
    }

    #[test]
    fn suppressing_the_ids_silences_the_builtin_policy() {
        let mut end = empty(MAX_EMPTY_SAMPLES);
        apply(&mut end);
        end.suppress("loop.*");
        assert_eq!(end.decision(), None);
    }
}
