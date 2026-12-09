//! 子代理到点提醒（P4，docs/SUBAGENT-FORK.md 第 5 节第 4 条）：不止损。这一轮的步数、用时、
//! token 任一项过了预设 `subagents.checkin` 的间隔，就在下一次采样前追加一条提醒：写明当前
//! 三项的值，让它有进展先汇报、没做完先简短汇报再接着做、做完把剩下的补上。之后每再过一个
//! 间隔提醒一次。每一轮（`step == 0`）重新计。

use std::time::{Duration, Instant};

use crate::agent::presets::CheckIn;

/// 一个孩子这一轮的计数。
#[derive(Clone, Debug)]
pub(crate) struct Clock {
    start: Instant,
    tokens0: u64,
    next_steps: Option<u64>,
    next_time: Option<Duration>,
    next_tokens: Option<u64>,
}

/// 这一刻的三项。
#[derive(Clone, Copy, Debug)]
pub(crate) struct Progress {
    pub steps: u64,
    pub elapsed: Duration,
    pub tokens: u64,
}

fn interval(v: Option<u64>) -> Option<u64> {
    v.filter(|n| *n > 0)
}

impl Clock {
    pub(crate) fn start(cfg: &CheckIn, now: Instant, tokens: u64) -> Self {
        Self {
            start: now,
            tokens0: tokens,
            next_steps: interval(cfg.steps),
            next_time: interval(cfg.minutes).map(|m| Duration::from_secs(m * 60)),
            next_tokens: interval(cfg.tokens),
        }
    }

    /// 走到第 `step` 步（这一轮已经采样过的次数）、累计用掉 `tokens` 时，该不该提醒。
    /// 该提醒就把每一项的下一个点挪到当前值之后，回这一刻的三项。
    pub(crate) fn tick(
        &mut self,
        cfg: &CheckIn,
        step: u64,
        now: Instant,
        tokens: u64,
    ) -> Option<Progress> {
        let p = Progress {
            steps: step,
            elapsed: now.saturating_duration_since(self.start),
            tokens: tokens.saturating_sub(self.tokens0),
        };
        let due = self.next_steps.is_some_and(|n| p.steps >= n)
            || self.next_time.is_some_and(|t| p.elapsed >= t)
            || self.next_tokens.is_some_and(|n| p.tokens >= n);
        if !due {
            return None;
        }
        if let Some(i) = interval(cfg.steps) {
            self.next_steps = Some((p.steps / i + 1) * i);
        }
        if let Some(m) = interval(cfg.minutes) {
            let i = m * 60;
            self.next_time = Some(Duration::from_secs((p.elapsed.as_secs() / i + 1) * i));
        }
        if let Some(i) = interval(cfg.tokens) {
            self.next_tokens = Some((p.tokens / i + 1) * i);
        }
        Some(p)
    }
}

/// 提醒正文。`parent` 是汇报对象的 agent id；拿不到 `send_message` 时（`can_send = false`）
/// 只能写进最后的回复。
pub(crate) fn reminder(p: Progress, parent: &str, can_send: bool) -> String {
    let mins = p.elapsed.as_secs() / 60;
    let secs = p.elapsed.as_secs() % 60;
    let head = format!(
        "Check-in: this turn has run {} steps, {mins}m{secs:02}s and about {} tokens so far. This is not a stop signal.",
        p.steps,
        format_tokens(p.tokens)
    );
    if can_send {
        format!(
            "{head} If you already have findings or partial results, send them to your parent now with send_message (agent_id \"{parent}\"). If the task is not finished, send a short progress note (what is done, what is left, what you are doing next), then keep working until it is done and report the rest at the end. Keep each report self-contained."
        )
    } else {
        format!(
            "{head} Keep working until the task is done; avoid repeating work you already did. Your final reply should state what was done and what is left, if anything."
        )
    }
}

fn format_tokens(n: u64) -> String {
    if n >= 1_000_000 {
        format!("{:.1}M", n as f64 / 1_000_000.0)
    } else if n >= 1_000 {
        format!("{}k", n / 1_000)
    } else {
        n.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg(steps: u64, minutes: u64, tokens: u64) -> CheckIn {
        CheckIn {
            steps: Some(steps),
            minutes: Some(minutes),
            tokens: Some(tokens),
        }
    }

    #[test]
    fn reminds_once_per_interval_of_whichever_comes_first() {
        let c = cfg(10, 0, 0);
        let t0 = Instant::now();
        let mut clock = Clock::start(&c, t0, 0);
        let hits: Vec<u64> = (1..=35)
            .filter(|s| clock.tick(&c, *s, t0, 0).is_some())
            .collect();
        assert_eq!(hits, vec![10, 20, 30]);
    }

    #[test]
    fn time_and_tokens_count_from_the_start_of_the_turn() {
        let c = cfg(0, 5, 1000);
        let t0 = Instant::now();
        let mut clock = Clock::start(&c, t0, 5_000);
        assert!(clock.tick(&c, 1, t0, 5_900).is_none(), "这一轮才用了 900");
        let p = clock.tick(&c, 2, t0, 6_100).expect("过了 1000");
        assert_eq!(p.tokens, 1_100);
        assert!(clock.tick(&c, 3, t0, 6_500).is_none(), "下一个点是 2000");
        let later = t0 + Duration::from_secs(5 * 60);
        assert!(clock.tick(&c, 4, later, 6_500).is_some(), "到了 5 分钟");
        assert!(
            clock
                .tick(&c, 5, later + Duration::from_secs(60), 6_500)
                .is_none(),
            "下一个是 10 分钟"
        );
    }

    #[test]
    fn zero_turns_an_item_off() {
        let c = cfg(0, 0, 0);
        let t0 = Instant::now();
        let mut clock = Clock::start(&c, t0, 0);
        assert!(clock
            .tick(&c, 1000, t0 + Duration::from_secs(36_000), u64::MAX / 2)
            .is_none());
    }

    #[test]
    fn the_reminder_asks_for_a_report_and_to_keep_going() {
        let p = Progress {
            steps: 30,
            elapsed: Duration::from_secs(615),
            tokens: 1_250_000,
        };
        let text = reminder(p, "main", true);
        assert!(
            text.contains("30 steps") && text.contains("10m15s") && text.contains("1.2M"),
            "{text}"
        );
        assert!(
            text.contains("send_message") && text.contains("\"main\""),
            "{text}"
        );
        assert!(text.contains("keep working"), "{text}");
        assert!(!reminder(p, "main", false).contains("send_message"));
    }
}
