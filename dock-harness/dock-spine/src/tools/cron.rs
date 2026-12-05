//! 定时任务：把 dock-triggers 的 [`Cron`] 挂成 named service `"cron"`。
//! 引擎（调度、watch、文件触发、落盘）在 `dock-orchestration/dock-triggers`；
//! `/loop` 与 `scheduler_*` 工具在 [`crate::tools::sched`]。

pub use dock_triggers::*;

use cordis::{plugin, Inject, Plugin};

use crate::names::CRON;

/// 挂在 `$DOCK_HOME/schedules.json` 上的 `"cron"`。
pub fn cron() -> Plugin {
    plugin("cron", Inject::new(), |ctx, _: &()| {
        let path = dock_base::config::dock_home().join(SCHEDULES_FILE);
        Ok(Some(ctx.provide(CRON, Cron::at(path))?))
    })
}
