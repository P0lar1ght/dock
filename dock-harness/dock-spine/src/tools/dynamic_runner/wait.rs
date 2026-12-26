//! 插件代码里会等的地方：问模型、调工具、发 HTTP。
//!
//! 脚本是同步的，`max_operations` 只管它算多少步，管不到它等多久；而流程钩子就跑在回合
//! 里，它一等整轮都跟着卡住——按停止也没用，因为停止要等这个钩子先返回。所以等都走
//! [`block`]：
//!
//! - 一次钩子里总共最多等 [`hook_limit`]（几次等待加在一起），到了就抛错；
//! - 这一轮被用户停了，立刻抛 [`STOPPED`]；
//! - 等用户点批准、回答问题的时间不算。

use std::cell::Cell;
use std::future::Future;
use std::time::{Duration, Instant};

use cordis::Context;

use crate::agent::turn::TurnControl;
use crate::host::permissions::Permissions;
use crate::names::{ASK, PERMISSIONS, TURN, TURN_END};
use crate::tools::ask_user::Ask;

/// 一次钩子调用里一共最多等多久。`agent/turn-end` 宽一些：在那里跑验收（测试、平台检查）
/// 是正经用法；别的钩子每一步、每次调用都跑，等久了就是卡。
pub(super) fn hook_limit(hook: &str) -> Duration {
    Duration::from_secs(if hook == TURN_END { 600 } else { 60 })
}

/// 用户停了这一轮。不是插件的错：不记进插件的报错。
pub(super) const STOPPED: &str = "这一轮已停止";

/// 多久看一眼是不是在等用户。
const TICK: Duration = Duration::from_millis(200);

thread_local! {
    /// 正在跑的这次钩子还能等多久；不在钩子里是 `None`。
    static LEFT: Cell<Option<Duration>> = const { Cell::new(None) };
}

/// 在这个线程上跑一次钩子期间开始计时；出作用域（含 panic 展开）恢复原样。钩子里调的工具
/// 又触发别的钩子时，里面那次不会比外面剩的更长。
pub(super) struct HookClock(Option<Duration>);

impl HookClock {
    pub(super) fn start(limit: Duration) -> Self {
        LEFT.with(|left| {
            let outer = left.get();
            left.set(Some(outer.map_or(limit, |o| o.min(limit))));
            Self(outer)
        })
    }
}

impl Drop for HookClock {
    fn drop(&mut self) {
        LEFT.with(|left| left.set(self.0));
    }
}

/// 在当前线程上等 `fut`。`what` 是给人看的名字（报错里用），`own` 是这件事自己的上限；
/// 在钩子里还要受 [`HookClock`] 剩下的时间约束，取短的那个。
pub(crate) fn block<T>(
    page: &Context,
    what: &str,
    own: Option<Duration>,
    fut: impl Future<Output = T>,
) -> Result<T, String> {
    let handle = tokio::runtime::Handle::try_current().map_err(|e| e.to_string())?;
    let hook = LEFT.with(Cell::get);
    let limit = match (own, hook) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (a, b) => a.or(b),
    };
    let (out, spent) =
        tokio::task::block_in_place(|| handle.block_on(wait(page, what, limit, fut)));
    // 等过的都从这次钩子里扣掉。
    if let Some(left) = hook {
        LEFT.with(|l| l.set(Some(left.saturating_sub(spent))));
    }
    out
}

async fn wait<T>(
    page: &Context,
    what: &str,
    limit: Option<Duration>,
    fut: impl Future<Output = T>,
) -> (Result<T, String>, Duration) {
    let stop = page.get::<TurnControl>(TURN).and_then(|t| t.stop_token());
    let stopped = async {
        match &stop {
            Some(token) => token.cancelled().await,
            None => std::future::pending().await,
        }
    };
    tokio::pin!(fut);
    tokio::pin!(stopped);
    let mut spent = Duration::ZERO;
    loop {
        let left = limit.map(|l| l.saturating_sub(spent));
        if left.is_some_and(|l| l.is_zero()) {
            let secs = limit.unwrap_or_default().as_secs_f64().round();
            return (Err(format!("{what} 等了 {secs} 秒还没回，不等了")), spent);
        }
        let from = Instant::now();
        let done = tokio::select! {
            // 恰好同时好了就收结果。
            biased;
            out = &mut fut => Some(Ok(out)),
            _ = &mut stopped => Some(Err(STOPPED.to_string())),
            _ = tokio::time::sleep(left.map_or(TICK, |l| l.min(TICK))) => None,
        };
        if !waiting_for_user(page) {
            spent += from.elapsed();
        }
        if let Some(out) = done {
            return (out, spent);
        }
    }
}

/// 这一页正等着用户点批准或回答问题。
fn waiting_for_user(page: &Context) -> bool {
    page.get::<Permissions>(PERMISSIONS)
        .is_some_and(|p| p.front_seq().is_some())
        || page
            .get::<Ask>(ASK)
            .is_some_and(|a| a.front_seq().is_some())
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn page() -> Context {
        let ctx = Context::new();
        ctx.plugin(crate::agent::turn::turn(), ())
            .unwrap()
            .wait()
            .await
            .unwrap();
        ctx
    }

    async fn never() {
        std::future::pending::<()>().await
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn waits_in_one_hook_share_one_budget() {
        let page = page().await;
        let _clock = HookClock::start(Duration::from_millis(300));
        let nap = tokio::time::sleep(Duration::from_millis(200));
        assert_eq!(block(&page, "a", None, nap), Ok(()));
        let from = Instant::now();
        let e = block(&page, "问模型", None, never()).unwrap_err();
        assert!(e.contains("问模型") && e.contains("不等了"), "{e}");
        assert!(
            from.elapsed() < Duration::from_millis(250),
            "第二次只剩零头"
        );
        // 用完了：再等直接不等。
        assert!(block(&page, "b", None, never()).is_err());
    }

    /// 自己的上限更短就用自己的；钩子外面只看自己的。
    #[tokio::test(flavor = "multi_thread")]
    async fn own_limit_applies_outside_hooks_too() {
        let page = page().await;
        let from = Instant::now();
        assert!(block(&page, "x", Some(Duration::from_millis(100)), never()).is_err());
        assert!(from.elapsed() < Duration::from_secs(1));
        assert_eq!(block(&page, "x", None, async { 7 }), Ok(7));
    }

    /// 停止立刻生效；上一轮留下的停止不算数（面板按钮、斜杠不在一轮里跑）。
    #[tokio::test(flavor = "multi_thread")]
    async fn stopping_the_turn_ends_the_wait_at_once() {
        let page = page().await;
        let turn = page.require::<TurnControl>(TURN).unwrap();
        turn.begin();
        let stopper = turn.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(50)).await;
            stopper.cancel();
        });
        let from = Instant::now();
        assert_eq!(
            block(&page, "x", None, never()),
            Err::<(), _>(STOPPED.to_string())
        );
        assert!(from.elapsed() < Duration::from_secs(2));

        turn.finish();
        assert_eq!(block(&page, "x", None, async { 1 }), Ok(1));
        let nap = tokio::time::sleep(Duration::from_millis(30));
        assert_eq!(block(&page, "x", None, nap), Ok(()));
    }

    #[test]
    fn a_nested_hook_never_gets_more_than_the_outer_one_has_left() {
        let outer = HookClock::start(Duration::from_secs(5));
        {
            let _inner = HookClock::start(hook_limit(TURN_END));
            assert_eq!(LEFT.with(Cell::get), Some(Duration::from_secs(5)));
        }
        drop(outer);
        assert_eq!(LEFT.with(Cell::get), None);
    }
}
