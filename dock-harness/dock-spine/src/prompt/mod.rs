//! 系统提示的装配，与窗口占用的核算。
//!
//! [`assemble`] 跑 `system-prompt/assemble` waterfall；[`context_book`] 是各插件
//! 登记提示段落的名册；[`listing`] 给技能 / 工作流目录算预算；[`context_usage`]
//! 反过来数各段与目录各占多少窗口。[`project_instructions`] 是个例外——`AGENTS.md`
//! 走历史里的 `<system-reminder>`，**不进系统提示**；技能 / 工作流目录与子代理
//! 名册同样走 reminder，只是渲染仍复用这里的预算逻辑。[`items`] 是这些 reminder
//! 的统一解析：插件在 `agent/step-start` 上排带 id 的条目，注不注、放哪在这里判。

pub mod assemble;
pub mod context_book;
pub mod context_usage;
pub mod items;
pub mod listing;
pub mod project_instructions;
