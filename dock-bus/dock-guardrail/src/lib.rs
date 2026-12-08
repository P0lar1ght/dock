//! Dock 的 guardrail 引擎：权限门、智能授权、hooks。**不含插件**，不依赖内核 `cordis`；
//! spine 的 `host::permissions`、`host::approval`、`host::hooks_bridge` 把它们接成插件。
//!
//! - [`permissions`]：按页一份的权限队列（始终允许 / 拒绝、子代理单独档位、无人值守超时、
//!   等的一方没了就撤出队列）。宿主经 [`permissions::GateHost`] 接进来。
//! - [`approval`]：智能授权（固定规则 + 判断模型 + 按页记住的结论）。判断模型怎么采样由
//!   宿主实现 [`approval::Judge`]。
//! - [`hooks`]：Claude Code 式 hooks 的配置、执行、项目文件信任。

pub mod approval;
pub mod hooks;
pub mod permissions;

pub use permissions::{
    Decision, GateHost, PermissionMode, PermissionPrompt, Permissions, RunApproval,
};
