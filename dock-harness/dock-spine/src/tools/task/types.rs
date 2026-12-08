//! Copied from grok-build xai-grok-tools grok_build/task/types.rs.
//! `register_resource!` / `educe` / `xai_tool_types` stripped; local enums kept.

#![allow(dead_code)] // Grok-copied API kept for later wiring.

use std::sync::Arc;
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

pub fn is_not_sentinel(s: &str) -> bool {
    let t = s.trim();
    !t.is_empty()
        && !t.eq_ignore_ascii_case("null")
        && !t.eq_ignore_ascii_case("none")
        && !t.eq_ignore_ascii_case("undefined")
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum SubagentOwner {
    #[default]
    Task,
    Workflow {
        run_id: String,
    },
}

impl SubagentOwner {
    pub fn workflow(run_id: impl Into<String>) -> Self {
        Self::Workflow {
            run_id: run_id.into(),
        }
    }

    pub fn workflow_run_id(&self) -> Option<&str> {
        match self {
            Self::Task => None,
            Self::Workflow { run_id } => Some(run_id),
        }
    }

    pub fn is_workflow(&self) -> bool {
        matches!(self, Self::Workflow { .. })
    }
}

// Request / Response

/// Plain spawn request emitted by `TaskTool`.
#[derive(Debug, Clone)]
pub struct SubagentRequest {
    /// Subagent ID (UUID v7). Same as `TaskToolInput.task_id`; becomes the child session ID.
    pub id: String,
    pub prompt: String,
    pub description: String,
    pub subagent_type: String,
    pub parent_session_id: String,
    /// Resume from a previously completed subagent's conversation.
    /// Inherits the raw transcript from the in-process child store. System
    /// prompt is freshly rendered.
    pub resume_from: Option<String>,
    /// Runtime overrides for the child agent.
    pub runtime_overrides: SubagentRuntimeOverrides,
    /// Whether this subagent was launched with `run_in_background: true`.
    ///
    /// Controls immediate handle delivery: a background child returns a
    /// `subagent_id` right away and pushes a turn-end notice when its turn
    /// finishes. A foreground child is awaited inline, and the caller drops
    /// the queued notice once it has the result.
    pub run_in_background: bool,
    /// When false, the subagent's turn-end notice is NOT queued for the
    /// parent — used by harness-internal subagents like the goal planner that
    /// the model must never see.
    pub surface_completion: bool,
    pub await_to_completion: bool,
    pub owner: SubagentOwner,
    pub cancel_token: CancellationToken,
    /// 用户在界面上接着跟一个已经收掉的子代理聊：**同一个 id** 重新起。协调器放行
    /// 已结束的同名 id（排队 / 在跑的照旧拒绝），任务原文不加 `[type] 描述` 开头。
    pub revive: bool,
    /// fork 出生（docs/SUBAGENT-FORK.md 第 2 节）：用父会话的请求头，可能带着父会话的历史。
    /// `None` = 照旧派发（换角色、空白起步、自己拼系统提示）。
    pub fork: Option<ForkSeed>,
}

/// fork 的种子：派活那一刻从父会话拍下来（后台排队稍后才跑也不会变）。
#[derive(Debug, Clone)]
pub struct ForkSeed {
    /// 父会话最近一次请求实际发出的系统提示和工具表：子代理一生都用它，前缀才和父会话一致。
    pub system: String,
    pub tools: Vec<dock_base::types::ToolSpec>,
    /// `context: fork` 时是父会话那次请求带的历史；`empty` 时为空。
    pub history: Vec<dock_base::types::LogEvent>,
    pub context: crate::session::lineage::Seed,
    /// 沿用父会话自己的身份（`subagent_type: self`）；否则是角色叠加在父会话的请求头之后。
    pub self_identity: bool,
}

/// `subagent_type` 写这个 = 分出自己（沿用父会话的预设、系统提示、工具表）。
pub const SELF_AGENT: &str = "self";

impl SubagentRequest {
    pub fn is_scheduler_loop(&self) -> bool {
        self.runtime_overrides.loop_task_id.is_some()
    }

    /// The caller blocks on the foreground await budget (neither backgrounded
    /// nor awaiting to completion).
    pub fn awaits_in_foreground(&self) -> bool {
        !self.run_in_background && !self.await_to_completion
    }
}

/// Spawn command envelope owned by the coordinator mailbox.
pub struct SubagentSpawnRequest {
    pub request: Box<SubagentRequest>,
    pub result_tx: oneshot::Sender<SubagentResult>,
}

impl std::ops::Deref for SubagentSpawnRequest {
    type Target = SubagentRequest;

    fn deref(&self) -> &Self::Target {
        &self.request
    }
}

impl SubagentSpawnRequest {
    /// Build and send a reply while the plain request remains borrowable.
    ///
    /// Primarily useful for channel adapters and deterministic test harnesses;
    /// production lifecycle replies are owned by `SubagentCoordinator`.
    #[allow(clippy::result_large_err)] // Err 是领域对象，调用点按值消费；box 会改签名与所有匹配点，单独决策
    pub fn respond_with(
        self,
        build: impl FnOnce(&SubagentRequest) -> SubagentResult,
    ) -> Result<(), SubagentResult> {
        let result = build(&self.request);
        self.result_tx.send(result)
    }
}

/// Per-spawn dynamic runtime overrides for a subagent.
#[derive(Debug, Clone, Default)]
pub struct SubagentRuntimeOverrides {
    /// Scheduler-loop lineage: marks the spawn as belonging to a loop task so
    /// the coordinator can account for it and the workflow host can inherit it.
    pub loop_task_id: Option<String>,
    /// 这次委派允许到哪一层。`None` = 跟角色预设走，不额外收窄。
    ///
    /// 挂进子会话 ctx 的 `"capability"`，与预设工具集取交集，**MCP / 动态包工具
    /// 也受它管**。
    pub capability_mode: Option<crate::agent::capability::CapabilityMode>,
    /// 这次委派点名的模型 / 推理强度 / 输出上限。空 = 跟父会话走。
    ///
    /// 挂进子会话 ctx 的 `"model-override"`，由 `llm` 采样器读。**不是**给子会话
    /// 隔离一份 `AppSettings`：那里面还有权限档位这类会话级状态。
    pub llm: crate::host::settings::ModelOverride,
}

// Re-export of [`xai_tool_types::is_not_sentinel`] for existing call sites.

/// Returns `true` if the string looks like a real subagent ID rather than a
/// model-emitted placeholder (`""`, `"null"`, `"none"`, `"undefined"`, whitespace).
pub fn is_valid_resume_id(s: &str) -> bool {
    is_not_sentinel(s)
}

/// Result returned by a completed subagent.
#[derive(Debug, Clone)]
pub struct SubagentResult {
    pub success: bool,
    /// The subagent's final output text.
    ///
    /// Stored as `Arc<str>` so cloning into per-consumer summaries
    /// (`SubagentCompletionSummary`, snapshot status, etc.) is a refcount
    /// bump rather than a full copy. Subagent outputs can be arbitrarily
    /// large (entire transcript), so this matters at scale.
    pub output: Arc<str>,
    /// Error message if the subagent failed.
    pub error: Option<String>,
    /// True if the subagent was cancelled (by user or model).
    /// Distinct from failure — cancellation is intentional.
    pub cancelled: bool,
    pub subagent_id: String,
    /// The child session ID (same as subagent_id for MVP).
    pub child_session_id: String,
    pub tool_calls: u32,
    pub turns: u32,
    pub duration_ms: u64,
    pub tokens_used: u64,
    pub output_tokens_used: u64,
    pub total_tokens_used: u64,
    pub output_usage_incomplete: bool,
    /// Path to the isolated worktree if one was created.
    pub worktree_path: Option<String>,
    /// Set when a blocking subagent exceeded its await budget and was
    /// auto-backgrounded: the child is still running (result via auto-wake /
    /// `get_command_or_subagent_output`), so the tool returns a `task_id` notice
    /// instead of a completion. Never set for natively backgrounded subagents.
    pub backgrounded: bool,
}

impl Default for SubagentResult {
    fn default() -> Self {
        Self {
            success: false,
            output: Arc::from(""),
            error: None,
            cancelled: false,
            subagent_id: String::new(),
            child_session_id: String::new(),
            tool_calls: 0,
            turns: 0,
            duration_ms: 0,
            tokens_used: 0,
            output_tokens_used: 0,
            total_tokens_used: 0,
            output_usage_incomplete: false,
            worktree_path: None,
            backgrounded: false,
        }
    }
}

impl SubagentResult {
    /// Terminal status string: `"cancelled"`, `"completed"`, or `"failed"`.
    pub fn status(&self) -> &'static str {
        if self.cancelled {
            "cancelled"
        } else if self.success {
            "completed"
        } else {
            "failed"
        }
    }
}

// Cancel protocol

#[derive(Debug, Clone)]
pub enum SubagentCancelTarget {
    SubagentId(String),
    /// User Stop / Esc: cancel every live child of the session.
    ParentSession,
    WorkflowRunId(String),
}

/// Cancel request sent by `KillTaskTool` or session cancellation paths.
pub struct SubagentCancelRequest {
    pub parent_session_id: Option<String>,
    pub target: SubagentCancelTarget,
    pub respond_to: oneshot::Sender<SubagentCancelOutcome>,
}

#[derive(Debug, Clone)]
pub enum SubagentCancelOutcome {
    Cancelled,
    AlreadyFinished { status: String },
    NotFound,
}

// Validate-type protocol

#[derive(Debug, Clone)]
#[non_exhaustive]
pub enum SubagentValidateTypeOutcome {
    Ok,
    /// `available` is the live roster's ids.
    Unknown {
        available: Vec<String>,
    },
    /// Coordinator unreachable; distinct from `Unknown` (the type may be valid).
    ValidationUnavailable,
}

pub struct SubagentValidateTypeRequest {
    pub subagent_type: String,
    pub parent_session_id: String,
    /// 发起这次调用的那一页。名册按页各一份，校验必须看它那份：协调器跑在
    /// 自己的 task 里，task-local 的执行 ctx 传不过去，只能显式带过来。
    pub caller_ctx: cordis::Context,
    pub respond_to: oneshot::Sender<SubagentValidateTypeOutcome>,
}

// Describe-type protocol

/// Coordinator message enum. Kept exhaustive so every actor command is handled.
pub enum SubagentEvent {
    Spawn(SubagentSpawnRequest),
    Cancel(SubagentCancelRequest),
    /// Cancel a session's children and drain them. `respond_to`, if set,
    /// resolves when no children remain (caller should time-bound the wait).
    TeardownSession {
        parent_session_id: String,
        respond_to: Option<oneshot::Sender<()>>,
    },
    /// Re-open spawns for a parent session after a prior ParentSession stop.
    /// Emitted at the start of each user turn so Stop's late-spawn gate does not
    /// permanently block the next prompt.
    OpenSpawnAdmission {
        parent_session_id: String,
    },
    ValidateType(SubagentValidateTypeRequest),
}
