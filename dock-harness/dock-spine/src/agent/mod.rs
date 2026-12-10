//! Agent 循环与一轮的生命周期。
//!
//! 「出了文本但还不该收尾」「跑到一半要提醒」「原地打转要停下」这类扩展走 waterfall
//! （`agent/pre-step`、`agent/step-start`、`agent/step-end`、`agent/turn-end`），不在这里
//! 加 `if`。循环只数事实，默认策略是自带插件（`dynamic_runner/builtin/loop-guard`）。

pub mod agents;
pub mod capability;
pub mod collab;
pub mod loop_plugin;
pub mod presets;
pub mod runtime;
mod stationarity;
pub mod turn;
