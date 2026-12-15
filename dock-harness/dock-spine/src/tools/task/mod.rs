//! Subagent coordinator + dock isolate `ChildRunner`.
//!
//! One plugin provides the named service `"subagents"` and registers the whole
//! model-facing surface: `task` (spawn) plus the mailbox tools
//! (`send_message` / `list_agents` / `interrupt_agent`).
//!
//! Every child is continuable: it runs a turn, parks idle, accepts
//! `send_message`, and pushes a turn-end notice to the parent. The parent is
//! never required to poll. Subagents are not jobs: `kill_task` only
//! see background commands.
//!
//! `send_message` is direction-neutral. Parent and child share one definition;
//! the service authorizes one adjacent edge (parent → direct child, child →
//! the session that started it) from the caller's session identity.

/// 跑着的是一个子代理、这一轮跑久了：提醒它先汇报、再接着做（[`checkin`]）。
fn checkin_reminder(exec: &Context, sub: &Subagents, step: u64) -> Option<String> {
    let sessions = exec.get::<Sessions>(SESSIONS)?;
    let id = sessions.identity().to_string();
    let slot = sub.store.get(&id)?;
    let totals = sessions.ledger().totals;
    let progress = sub
        .store
        .check_in(&id, step, totals.input_tokens + totals.output_tokens)?;
    let can_send = exec
        .get::<AgentPresets>(AGENT_PRESETS)
        .is_some_and(|p| p.allows(control::SEND_TOOL_NAME));
    Some(checkin::reminder(progress, &slot.parent, can_send))
}

pub mod admission;
pub mod backend;
mod checkin;
mod control;
pub mod coordinator;
mod coordinator_state;
pub mod detach;
mod execute;
pub(crate) mod format;
mod preview;
mod runner;
mod store;
mod tool_error;
pub mod types;

use std::sync::Arc;
use std::time::{Duration, Instant};

use cordis::{plugin, Context, Inject, Plugin};
use tokio::sync::{mpsc, oneshot};

use crate::agent::presets::AgentPresets;
use crate::names::{
    AGENT_PRESETS, SESSIONS, SESSION_RESET, STEP_START, SUBAGENTS, SUBAGENT_CHANGED, TOOLS,
};
use crate::session::log::{Sessions, ROOT_IDENTITY};
use crate::tools::registry::{own_registered, tool_result, ToolBody, Tools};
use dock_base::types::{ContextItem, StepStart, ToolCall, ORDER_STEP_START_ROSTER};

use admission::SubagentLimits;
use backend::{ChannelBackend, SubagentBackend};
use coordinator::{CoordinatorConfig, SubagentCoordinator};
pub use preview::preview_role_request;
use runner::DockChildRunner;
use store::ChildStore;
pub use store::WorkflowReport;
use types::{
    SubagentCancelRequest, SubagentCancelTarget, SubagentEvent, SubagentOwner, SubagentRequest,
    SubagentResult, SubagentRuntimeOverrides,
};

/// Copied from Grok `MAX_SUBAGENT_DEPTH`.
pub const MAX_SUBAGENT_DEPTH: u32 = 1;

/// Idle children older than this are disposed (their slot and transcript stay
/// readable, so `resume_from` keeps working).
const IDLE_TTL: Duration = Duration::from_secs(15 * 60);

/// How many `keep_alive` children one parent may keep. A keep-alive child is
/// never swept, so without a cap a page could pile them up (every `task` call
/// makes a new one) and grow without bound. Past the cap the new child is
/// disposed like any other.
const MAX_KEEP_ALIVE_PER_PARENT: usize = 8;

/// How often the idle sweep runs.
const IDLE_SWEEP_INTERVAL: Duration = Duration::from_secs(60);

tokio::task_local! {
    pub(super) static DEPTH: u32;
}

pub(super) fn current_depth() -> u32 {
    DEPTH.try_with(|d| *d).unwrap_or(0)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SubagentLife {
    Running,
    Idle,
    Done,
}

#[derive(Clone, Debug)]
pub struct SubagentSnap {
    pub id: String,
    pub description: String,
    pub subagent_type: String,
    pub done: bool,
    pub idle: bool,
    pub cancelled: bool,
    pub output: String,
    pub started_at: Instant,
    /// 启动它的会话身份（`main` / `main#N`，workflow 的孩子是它所在的页）。
    pub parent: String,
    /// 派出它的那次 `task` 调用；workflow 派的没有。
    pub tool_call_id: Option<String>,
    /// 最近一轮以失败收尾。
    pub failed: bool,
    /// 停下（空闲或结束）的时刻；在跑时是 `None`。
    pub settled_at: Option<Instant>,
    /// 第一次启动的墙钟时刻（同 id 复活后沿用原来的）。
    pub started_wall: std::time::SystemTime,
    /// 上下文占用（`None` = 还没算出来：还没跑过一步，或这个会话没有模型配置）。
    pub context: Option<crate::prompt::context_usage::ContextUsage>,
    /// 它实际在用的模型（workflow 的 `agent(model:)` 覆写优先，否则父会话的）。
    pub model: Option<String>,
    /// 它实际在用的推理强度（同上）。
    pub effort: Option<String>,
    /// 来源（docs/SUBAGENT-FORK.md 第 4 节）：父会话、分叉点、怎么生的。
    pub lineage: Option<crate::session::lineage::Lineage>,
    /// 回流：每次把结果交回父会话。
    pub merges: Vec<crate::session::lineage::Merge>,
    /// 升格成了哪个独立会话（之后不再归父会话管）。
    pub promoted_to: Option<String>,
}

impl SubagentSnap {
    pub fn running(&self) -> bool {
        !self.done && !self.idle
    }

    /// running / idle / completed / failed / cancelled（网关 `subagent/*` 和落盘抬头共用）。
    ///
    /// 子代理每轮做完都停在 idle（还能接着聊）；只有被收掉（结束、空闲太久、会话停止）
    /// 才是 completed。失败和取消优先：最近一轮怎么收的尾就报什么。
    pub fn status(&self) -> &'static str {
        if self.running() {
            "running"
        } else if self.failed {
            "failed"
        } else if self.cancelled {
            "cancelled"
        } else if self.idle {
            "idle"
        } else {
            "completed"
        }
    }

    /// 从启动到现在（在跑）或到停下为止。
    pub fn elapsed(&self) -> std::time::Duration {
        match self.settled_at {
            Some(at) => at.saturating_duration_since(self.started_at),
            None => self.started_at.elapsed(),
        }
    }
}

/// [`crate::SUBAGENT_CHANGED`] 的载荷。
#[derive(Clone, Debug)]
pub struct SubagentChanged {
    pub id: std::sync::Arc<str>,
}

/// Host-supplied coordinator policy. Read at the composition root (env +
/// config.toml) and injected, so the plugin never re-reads ambient state.
#[derive(Clone, Debug)]
pub struct TaskConfig {
    /// How long a foreground spawn blocks before it is handed off to the
    /// background. Grok's shell uses 600s; a dock turn is interactive, so the
    /// default is shorter.
    pub foreground_budget: Duration,
    /// Session-scoped concurrent spawn limits.
    pub limits: SubagentLimits,
    /// 一次 workflow run 同时在跑的子代理上限。
    ///
    /// workflow 的子代理**不受 [`SubagentLimits`] 约束**（`admission.rs` 对
    /// workflow owner 直接放行，走 run 自己的池），这个值就是那个池的大小。
    /// 运行时还会按机器并行度收窄，见 `workflow::max_concurrent_agents`。
    pub workflow_max_concurrent_agents: usize,
}

impl Default for TaskConfig {
    fn default() -> Self {
        Self {
            foreground_budget: Duration::from_secs(120),
            limits: SubagentLimits::from_env(),
            workflow_max_concurrent_agents: crate::tools::workflow::DEFAULT_MAX_CONCURRENT_AGENTS,
        }
    }
}

/// 一次 workflow-host `agent()` 调用要落地的全部信息。
///
/// `run_id` 是关键：coordinator 按它给子代理归属（`cancel_workflow_children`），
/// 传错就没法按 run 取消，也没法按 run 归账。
pub struct WorkflowSpawn {
    pub run_id: String,
    /// 子代理 id。由调用方生成，这样它在孩子起跑**之前**就能把这一行挂进自己
    /// 的进度表——孩子的消息回来时才对得上号。
    pub id: String,
    pub prompt: String,
    pub description: String,
    pub subagent_type: String,
    /// 一个**已 dispose** 的子代理 id：从它的 transcript 续跑（schema 重试用）。
    pub resume_from: Option<String>,
    /// 本次 run 的取消令牌。由 host 传进来，这样 run 一取消孩子立刻收到。
    pub cancel_token: tokio_util::sync::CancellationToken,
    pub runtime_overrides: SubagentRuntimeOverrides,
    /// 起这条 run 的那一页。子代理从它切 isolate、记在它名下——host 跑在后台任务里，
    /// 那里没有 `exec_ctx`，不带的话孩子全挂到第 1 页。
    pub page: cordis::Context,
}

/// 这个角色是不是常驻（`agents/<id>.yml` 的 `keep_alive: true`）？常驻角色空闲下来
/// 也不参与回收清扫 —— 观察者要整场会话保持可继续。
///
/// 用 `current()` 而不是 `subagent()`：后者每次都 `resync()`（重读用户层与项目层、
/// 重解析全部 YAML），派活这种热路径上没必要。新写的角色文件照旧要
/// `task`（`reload_roster: true`）刷新。
pub(super) fn keep_alive_of(ctx: &cordis::Context, subagent_type: &str) -> bool {
    ctx.get::<crate::agent::presets::AgentPresets>(crate::names::AGENT_PRESETS)
        .and_then(|p| p.current().agents.get(subagent_type).cloned())
        .is_some_and(|def| def.keep_alive.unwrap_or(false))
}

/// Named `"subagents"` service. Live-lookup; do not capture the Arc.
pub struct Subagents {
    backend: ChannelBackend,
    store: ChildStore,
    workflow_max_concurrent_agents: usize,
    spawn_parents: runner::SpawnParents,
}

impl Subagents {
    pub fn list(&self) -> Vec<SubagentSnap> {
        self.store.list()
    }

    pub fn snapshot(&self, id: &str) -> Option<SubagentSnap> {
        self.store.snapshot(id)
    }

    /// Child conversation log. Live while the isolate is up; snapshot after.
    pub fn events(&self, id: &str) -> Vec<dock_base::types::LogEvent> {
        self.store.events(id)
    }

    /// 这个孩子的上下文占用（`None` = 还没算出来）。
    pub fn context_usage(&self, id: &str) -> Option<crate::prompt::context_usage::ContextUsage> {
        self.snapshot(id).and_then(|s| s.context)
    }

    /// 这个孩子的固定前缀（系统提示 + 工具表 + 窗口）。
    pub fn context_base(&self, id: &str) -> Option<crate::prompt::context_usage::ContextBase> {
        self.store.context_base(id)
    }

    /// 重算这个孩子的上下文占用并按节流推一次。压缩之后、手动刷新之后用。
    pub fn refresh_context(&self, id: &str) -> Option<crate::prompt::context_usage::ContextUsage> {
        let base = self.store.context_base(id)?;
        let sessions = self.store.sessions(id);
        let usage = crate::prompt::context_usage::usage_from(&base, sessions.as_ref());
        self.store.set_context(id, usage);
        usage
    }

    /// 这个孩子自己的会话（锚点与历史都在里面）。
    pub fn child_sessions(&self, id: &str) -> Option<crate::Sessions> {
        self.store.sessions(id)
    }

    pub async fn wait(&self, ids: &[String], timeout_ms: u64) -> Vec<SubagentSnap> {
        let deadline =
            tokio::time::Instant::now() + std::time::Duration::from_millis(timeout_ms.max(1));
        loop {
            let snaps: Vec<_> = ids.iter().filter_map(|id| self.snapshot(id)).collect();
            if snaps.iter().all(|s| !s.running()) || tokio::time::Instant::now() >= deadline {
                return if snaps.is_empty() {
                    ids.iter()
                        .map(|id| SubagentSnap {
                            id: id.clone(),
                            description: String::new(),
                            subagent_type: String::new(),
                            done: true,
                            idle: false,
                            cancelled: false,
                            context: None,
                            model: None,
                            effort: None,
                            lineage: None,
                            merges: Vec::new(),
                            promoted_to: None,
                            output: format!(
                                "Task or subagent {id} not found. No background tasks or subagents exist in this session."
                            ),
                            started_at: Instant::now(),
                            parent: String::new(),
                            tool_call_id: None,
                            failed: false,
                            settled_at: None,
                            started_wall: std::time::SystemTime::now(),
                        })
                        .collect()
                } else {
                    snaps
                };
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
    }

    /// 记下派出 `id` 的那次 `task` 调用（工具调用 id），见 [`SubagentSnap::tool_call_id`]。
    pub(super) fn note_spawn_call(&self, id: &str, tool_call_id: &str) {
        self.store.set_tool_call(id, tool_call_id);
    }

    pub fn kill(&self, id: &str) -> Option<String> {
        let snap = self.snapshot(id)?;
        if snap.done {
            return Some(format!("{id} already finished"));
        }
        self.store.mark_cancelled(id);
        let (respond_to, _rx) = oneshot::channel();
        let _ = self
            .backend
            .sender()
            .send(SubagentEvent::Cancel(SubagentCancelRequest {
                parent_session_id: Some(ROOT_IDENTITY.into()),
                target: SubagentCancelTarget::SubagentId(id.to_owned()),
                respond_to,
            }));
        Some(format!("killed {id}"))
    }

    /// Cancel every live child of **one** session（Stop / 新会话）。
    /// Spawn admission stays closed until [`Self::open_admission_for`].
    ///
    /// 分页是并列主线：第 2 页按 Stop 不该把第 1 页的子代理一起收了，所以取消
    /// 按会话身份走，而不是 backend 上绑的那个缺省 id。
    ///
    /// 协调器只管第一轮；被 `send_message` 叫起来的后续轮要在槽位上直接停
    /// （[`ChildStore::cancel_running_children_of`]），跟 [`Self::kill`] 一样两头都收。
    pub fn cancel_session(&self, parent_session_id: &str) {
        self.store.cancel_running_children_of(parent_session_id);
        let (respond_to, _rx) = oneshot::channel();
        let _ = self
            .backend
            .request_cancel_session(parent_session_id, respond_to);
    }

    /// 页 `page` 换了会话（`session/reset`：`/new`、`/resume`、网关换线程）：旧会话
    /// 派的孩子从这一页脱离——在跑的停掉、空闲的收掉、没送到的通知丢掉，之后不再
    /// 列给这一页（[`ChildStore::detach_children_of`]）。协调器里还排着、没起来的
    /// 一并取消，再放开派生，新会话照常能派。
    /// 返回脱离的子代理 id（它们起的后台任务由调用方一并停掉）。
    pub fn end_page_session(&self, page: &str) -> Vec<String> {
        let detached = self.store.detach_children_of(page);
        if !detached.is_empty() {
            tracing::info!(
                page,
                count = detached.len(),
                "detached subagents on session reset"
            );
        }
        let (respond_to, _rx) = oneshot::channel();
        let _ = self.backend.request_cancel_session(page, respond_to);
        let _ = self.backend.open_spawn_admission_for(page);
        detached
    }

    /// `id` 跟着换走的会话从页上脱离了：宿主别再把它投到那一页上。
    pub fn is_detached(&self, id: &str) -> bool {
        self.store.is_detached(id)
    }

    /// 同 [`Self::open_admission`]，但针对指定会话。
    pub fn open_admission_for(&self, parent_session_id: &str) {
        self.store.reopen_team_wakes(Some(parent_session_id));
        let _ = self.backend.open_spawn_admission_for(parent_session_id);
    }

    /// Cancel every live child of this session (user Stop, session switch).
    /// Spawn admission stays closed until [`Self::open_admission`].
    pub fn cancel_all(&self) {
        self.store.close_team_wakes(ROOT_IDENTITY);
        let (respond_to, _rx) = oneshot::channel();
        let _ = self.backend.request_cancel_parent_session(respond_to);
    }

    /// Re-open spawns after a Stop: called at the start of each user turn.
    pub fn open_admission(&self) {
        self.store.reopen_team_wakes(None);
        let _ = self.backend.open_spawn_admission();
    }

    /// Session delete / switch: cancel this session's children and wait up to
    /// `budget` for them to drain.
    pub async fn teardown_and_drain(&self, budget: Duration) {
        self.backend
            .teardown_session_and_drain(ROOT_IDENTITY, budget)
            .await;
    }

    /// Dock 退出前收掉所有子代理的隔离工作树（见 [`ChildStore::settle_all_isolated`]），回留下的分支。
    pub fn settle_worktrees(&self) -> Vec<String> {
        self.store.settle_all_isolated()
    }

    /// Dispose idle children past the sweep TTL.
    pub fn sweep_idle(&self, ttl: Duration) -> Vec<String> {
        self.store.sweep_idle(ttl)
    }

    /// 会话 `parent`（`main` / `main#N`）的信箱里有没有子代理的消息或回合结束通知。
    pub fn has_parent_notices(&self, parent: &str) -> bool {
        self.store.has_parent_notices(parent)
    }

    /// Enqueue a parent-facing notice and wake the session actor.
    pub fn enqueue_parent_report(&self, from: &str, output: &str) {
        self.store.push_report(from, output);
    }

    /// 取走某次 workflow run 攒下的子代理上报。
    ///
    /// 这些上报**不会**叫醒主线程（[`store::ChildStore::push_report`] 按 owner
    /// 分流）；workflow host 取走后折进 run 快照，收尾时随最终结果一并交付。
    pub fn take_workflow_reports(&self, run_id: &str) -> Vec<WorkflowReport> {
        self.store.take_workflow_reports(run_id)
    }

    /// 一次 workflow run 收尾：把结果与过程交给主线程，并叫醒它。
    ///
    /// **整条 run 只有这一次唤醒**。中间那些「某个子代理跑完了」既不完整也不
    /// 可行动，推给主线程只会让它在半份结果上烧一轮。过程上报已经在 overlay
    /// 和滚动区 `Notice` 里给用户看过；这一条是给主模型的完整交卷。
    #[allow(clippy::too_many_arguments)] // 一条通知的字段，拆结构体只是搬家
    pub fn notify_workflow_done(
        &self,
        parent: &str,
        name: String,
        status: String,
        elapsed_ms: u64,
        summary: String,
        reports: Vec<WorkflowReport>,
        dropped_reports: usize,
    ) {
        self.store.push_workflow_done(
            parent,
            name,
            status,
            elapsed_ms,
            summary,
            reports,
            dropped_reports,
        );
    }

    /// 后台任务 `job_id` 跑完了：通知进起它的那一页 `page` 的信箱（`text` 是排好的正文），
    /// `wakes` 才叫醒那一页开一轮。见 [`crate::job_notify`]。
    pub fn notify_job_done(&self, page: &str, job_id: &str, text: String, wakes: bool) {
        self.store.push_job_done(page, job_id, text, wakes);
    }

    /// `monitor` 的一批事件进起它的那一页 `page` 的信箱；`wakes` 才叫醒那一页。
    /// 见 [`crate::tools::monitor`]。
    pub fn notify_job_event(&self, page: &str, text: String, wakes: bool) {
        self.store.push_job_event(page, text, wakes);
    }

    /// 插件送来的话进 `page` 的信箱（`host.followup`）；`wakes` 才叫醒那一页开一轮。
    pub fn notify_from_plugin(&self, page: &str, plugin: &str, text: String, wakes: bool) {
        self.store.push_plugin_notice(page, plugin, text, wakes);
    }

    /// 会话 `session` 眼下哪一页都没显示：替它收着 `job_id` 的跑完通知，见
    /// [`crate::JobRoute::Held`]。
    ///
    /// 收下之后再认一次它在不在某一页：判成「不在」到收下之间，`restore` 可能已经把它
    /// 换回某一页、也已经送过一遍收着的通知，这条就会一直等到下一次换会话。`restore`
    /// 先改 live id 再送，所以要么那次送在收下之后（一并带走），要么这里看得到它回来了。
    pub fn hold_job_notice(&self, root: &Context, session: &str, job_id: &str, text: String) {
        self.store.hold_job_done(session, job_id, text);
        if let Some(page) = crate::tools::jobs::page_showing(root, session) {
            self.store.release_held_jobs(session, &page);
        }
    }

    /// 会话 `session` 回到了 `page`：替它收着的跑完通知送进这一页的信箱（不叫醒）。
    pub fn release_held_jobs(&self, session: &str, page: &str) -> usize {
        self.store.release_held_jobs(session, page)
    }

    /// 撤掉还没送到的 `job_id` 跑完通知：模型已经交代过它（见 `Jobs::mark_reported`）。
    pub fn retract_job_notice(&self, job_id: &str) {
        self.store.retract_job_done(job_id);
    }

    /// 会话 `parent`（`main#N`）关掉了：丢掉它的信箱唤醒和还没送到的通知。
    pub fn forget_parent(&self, parent: &str) {
        self.store.forget_parent(parent);
    }

    /// 会话 `parent` 的信箱唤醒：只有发给它的通知才叫醒它。
    pub fn parent_wake(&self, parent: &str) -> Arc<tokio::sync::Notify> {
        self.store.parent_wake(parent)
    }

    /// 配置的 workflow 并发上限（未按机器并行度收窄）。workflow host 在挂载
    /// 每次 run 的并发池时 live-look 这个值。
    pub fn workflow_max_concurrent_agents(&self) -> usize {
        self.workflow_max_concurrent_agents
    }

    /// Spawn one workflow-host child and wait for it.
    ///
    /// owner 必须带**真实 run id**（所以 [`Self::cancel_workflow_and_drain`]
    /// 能按 run 收人），返回**原件** [`SubagentResult`] 而不是快照（快照没有
    /// `success` / `error`，失败会被读成成功）。
    pub async fn spawn_for_workflow(&self, spawn: WorkflowSpawn) -> SubagentResult {
        let (id, result) = self.spawn_workflow_child(spawn).await;
        result.unwrap_or_else(|error| SubagentResult {
            success: false,
            output: Arc::from(""),
            error: Some(error),
            subagent_id: id.clone(),
            child_session_id: id,
            ..Default::default()
        })
    }

    /// 共用的落地路径，返回（子代理 id，后端结果）。
    async fn spawn_workflow_child(
        &self,
        spawn: WorkflowSpawn,
    ) -> (String, Result<SubagentResult, String>) {
        let id = spawn.id;
        let owner = SubagentOwner::workflow(&spawn.run_id);
        let parent = spawn
            .page
            .get::<crate::session::log::Sessions>(crate::names::SESSIONS)
            .map(|s| s.identity().to_string())
            .filter(|id| crate::session::log::is_main_identity(id))
            .unwrap_or_else(|| ROOT_IDENTITY.to_string());
        let keep_alive = keep_alive_of(&spawn.page, &spawn.subagent_type);
        self.note_spawn_parent(&id, spawn.page);
        self.remember(
            &id,
            spawn.description.clone(),
            spawn.subagent_type.clone(),
            owner.clone(),
            &parent,
            keep_alive,
        );
        let request = SubagentRequest {
            id: id.clone(),
            prompt: spawn.prompt,
            description: spawn.description,
            subagent_type: spawn.subagent_type,
            parent_session_id: ROOT_IDENTITY.into(),
            resume_from: spawn.resume_from,
            runtime_overrides: spawn.runtime_overrides,
            run_in_background: false,
            surface_completion: false,
            await_to_completion: true,
            owner,
            cancel_token: spawn.cancel_token,
            revive: false,
            fork: None,
        };
        match self.backend.spawn(request).await {
            Ok(result) => (id, Ok(result)),
            Err(e) => {
                let message = e.to_string();
                self.store.finish(&id, message.clone(), false);
                (id, Err(message))
            }
        }
    }

    /// 取消一次 workflow run 的全部子代理，最多等 `budget` 让它们收尾。
    ///
    /// 形状照 [`Self::teardown_and_drain`]：coordinator 先真的取消，再在最后一
    /// 个孩子落地时回执（`resolve_workflow_cancel_waiters`）。
    pub async fn cancel_workflow_and_drain(&self, run_id: &str, budget: Duration) {
        self.backend.cancel_workflow_and_drain(run_id, budget).await;
    }

    pub(super) fn backend(&self) -> ChannelBackend {
        self.backend.clone()
    }

    /// Remember which page called `task`, so the child isolate is cut from
    /// that page rather than from the root ctx the runner captured.
    pub(crate) fn note_spawn_parent(&self, id: &str, parent: cordis::Context) {
        self.spawn_parents.note(id, parent);
    }

    pub(super) fn remember(
        &self,
        id: &str,
        description: String,
        subagent_type: String,
        owner: SubagentOwner,
        parent: &str,
        keep_alive: bool,
    ) {
        // 常驻孩子不回收：过了上限就按普通孩子算（照常回收），别让一页堆成一片。
        let keep_alive = keep_alive && self.store.keep_alive_budget_left(parent);
        self.store
            .ensure_owned(id, description, subagent_type, owner, parent, keep_alive);
    }
}

/// 历史里那份子代理名册的开头。结构化标记：会话里要认出「哪一条 reminder 是
/// 名册副本」才谈得上判断该不该重注（名册变了、压缩抹掉旧副本、`/resume`）。
const ROSTER_MARKER: &str = "<system-reminder>\n# 子代理名册";

/// 到点汇报提醒的 id（还在 Rust：间隔是按子代理记的状态）。
pub const CHECKIN_ITEM: &str = "subagents.checkin";

/// 这一页的子代理名册正文，`None` = `task` 这一页叫不动或预设没有角色。
fn roster_body(exec: &Context) -> Option<String> {
    let presets = exec.get::<AgentPresets>(AGENT_PRESETS)?;
    let tools = exec.get::<Tools>(TOOLS)?;
    if !tools.reachable_on(exec, "task") {
        return None;
    }
    let hint = presets.subagent_role_hint();
    let hint = hint.trim();
    if hint.is_empty() {
        return None;
    }
    Some(format!("{ROSTER_MARKER}\n{hint}\n</system-reminder>"))
}

/// `host.view("roster")`：`body`（名册，含角色说明与写路径；`null` = 不适用）、`marker`。
/// 怎么进对话是自带插件 `roster` 的策略（前导 13、`changed`）。
pub(crate) fn roster_view(exec: &Context) -> Option<serde_json::Value> {
    Some(serde_json::json!({
        "marker": ROSTER_MARKER,
        "body": roster_body(exec),
    }))
}

/// 组员名册的开头（同 [`ROSTER_MARKER`]，认得出历史里哪一条是它）。
const TEAM_ROSTER_MARKER: &str = "<system-reminder>\n# 同组子代理";

/// 这一页（某一组的孩子）的组员名册：`(正文, 组里是不是只剩自己)`。不在组里是 `None`。
/// 只列身份不列状态，免得状态一变就重注。
fn team_roster(exec: &Context, sub: &Subagents) -> Option<(String, bool)> {
    let sessions = exec.get::<Sessions>(SESSIONS)?;
    let me = sessions.identity().to_string();
    let team = sub.store.team_of(&me)?;
    let mates = sub.store.teammates_of(&me);
    let rows: Vec<String> = mates
        .iter()
        .map(|m| format!("- {} ({}: {})", m.id, m.subagent_type, m.description))
        .collect();
    Some(if rows.is_empty() {
        (
            format!(
                "{TEAM_ROSTER_MARKER}\n你在组「{team}」里，组里眼下没有别的成员。\n</system-reminder>"
            ),
            true,
        )
    } else {
        (
            format!(
                "{TEAM_ROSTER_MARKER}\n你在组「{team}」里。下面这些组员可以直接 send_message（agent_id 填它的 id）；对方闲着时默认只是收着，等它下一轮再读，要它马上开一轮就带 wake: true。结论仍要回报给启动你的代理。\n{}\n</system-reminder>",
                rows.join("\n")
            ),
            false,
        )
    })
}

/// `host.view("team")`：`body`（组员名册；不在组里是 `null`）、`alone`（组里只剩自己）、
/// `marker`。怎么进对话是自带插件 `roster` 的策略（尾部 13；有组员 `changed`，只剩自己
/// `replace`：发过名册才补一句）。
pub(crate) fn team_view(exec: &Context) -> Option<serde_json::Value> {
    let sub = exec.get::<Subagents>(SUBAGENTS)?;
    let team = team_roster(exec, &sub);
    Some(serde_json::json!({
        "marker": TEAM_ROSTER_MARKER,
        "body": team.as_ref().map(|(body, _)| body.clone()),
        "alone": team.as_ref().is_some_and(|(_, alone)| *alone),
    }))
}

/// 页 `page` 换了会话之后，后台任务这一头：
/// - 脱离的子代理起的后台任务一并停掉：孩子已经停了，它们留着只会在后台跑、界面上
///   既看不见也停不掉。
/// - 这一页现在显示的会话，之前有替它收着的跑完通知（它不在场时跑完的）：送进来。
fn on_page_session_changed(root: &Context, sub: &Subagents, page: &str, detached: &[String]) {
    let jobs = root.get::<crate::Jobs>(crate::names::JOBS);
    if let Some(jobs) = jobs.as_ref().filter(|_| !detached.is_empty()) {
        let orphans: Vec<String> = jobs
            .infos()
            .into_iter()
            .filter(|j| !j.done && j.owner.as_ref().is_some_and(|o| detached.contains(o)))
            .map(|j| j.id)
            .collect();
        for id in orphans {
            // 子代理自己停不了它们了：照「模型已经交代过」处理，不再为它们发跑完通知。
            jobs.mark_reported(&id);
            let jobs = jobs.clone();
            tokio::spawn(async move {
                jobs.kill(&id).await;
            });
        }
    }
    let session = session_on_page(root, page);
    if let Some(session) = session.filter(|s| !s.is_empty()) {
        let n = sub.release_held_jobs(&session, page);
        if n > 0 {
            tracing::info!(page, n, "delivered held job notices to the resumed session");
        }
    }
}

/// 页 `page` 现在显示的会话 id。
fn session_on_page(root: &Context, page: &str) -> Option<String> {
    let pages = root
        .get::<crate::Tabs>(crate::names::TABS)
        .map(|tabs| tabs.contexts())
        .unwrap_or_default();
    pages
        .iter()
        .chain(std::iter::once(root))
        .filter_map(|ctx| ctx.get::<Sessions>(SESSIONS))
        .find(|s| s.identity() == page)
        .map(|s| s.live_session_id())
}

pub fn tool_task() -> Plugin {
    plugin(
        "tool-task",
        Inject::from([TOOLS]),
        |ctx, cfg: &TaskConfig| {
            let (tx, rx) = mpsc::unbounded_channel();
            let store = ChildStore::new();
            {
                let ctx = ctx.clone();
                store.set_on_change(Arc::new(move |id: &str| {
                    ctx.emit(SUBAGENT_CHANGED, SubagentChanged { id: id.into() });
                }));
            }
            let backend = ChannelBackend::for_session(tx, ROOT_IDENTITY);
            let spawn_parents = runner::SpawnParents::default();
            let runner = DockChildRunner {
                ctx: ctx.clone(),
                store: store.clone(),
                spawn_parents: spawn_parents.clone(),
            };
            let coord = SubagentCoordinator::new(
                rx,
                runner,
                CoordinatorConfig {
                    foreground_budget: cfg.foreground_budget,
                    limits: cfg.limits,
                },
            );
            tokio::spawn(async move {
                coord.run().await;
            });

            let sweep_store = store.clone();
            tokio::spawn(async move {
                loop {
                    tokio::time::sleep(IDLE_SWEEP_INTERVAL).await;
                    for id in sweep_store.sweep_idle(IDLE_TTL) {
                        tracing::debug!(subagent_id = %id, "disposed idle subagent");
                    }
                }
            });

            ctx.provide(
                SUBAGENTS,
                Subagents {
                    backend,
                    store,
                    workflow_max_concurrent_agents: cfg.workflow_max_concurrent_agents,
                    spawn_parents,
                },
            )?;
            // 一页换了会话：旧会话的孩子从这一页脱离。载荷是页身份；子代理的会话不发。
            let reset = {
                let root = ctx.clone();
                ctx.on(SESSION_RESET, move |page: &String| {
                    if let Some(sub) = root.get::<Subagents>(SUBAGENTS) {
                        let detached = sub.end_page_session(page);
                        on_page_session_changed(&root, &sub, page, &detached);
                    }
                })?
            };
            let tools = ctx.require::<Tools>(TOOLS)?;
            let ctx_step = ctx.clone();
            let roster = ctx.on_waterfall(STEP_START, move |start: StepStart, args| {
                let mut next = args.next::<StepStart>().unwrap_or(start);
                let exec = crate::tools::registry::exec_ctx().unwrap_or_else(|| ctx_step.clone());
                if let Some(body) = ctx_step
                    .get::<Subagents>(SUBAGENTS)
                    .and_then(|sub| checkin_reminder(&exec, &sub, next.step as u64))
                {
                    next.put(ContextItem::tail(
                        CHECKIN_ITEM,
                        ORDER_STEP_START_ROSTER,
                        body,
                    ));
                }
                next
            })?;

            let task_body: ToolBody = {
                let ctx = ctx.clone();
                Arc::new(move |call: ToolCall| {
                    let ctx = ctx.clone();
                    Box::pin(async move {
                        let Some(sub) = ctx.get::<Subagents>(SUBAGENTS) else {
                            return tool_result(call, "Error: subagents is not mounted");
                        };
                        execute::run_task(&ctx, &sub, call).await
                    })
                })
            };
            let send_body: ToolBody = {
                let ctx = ctx.clone();
                Arc::new(move |call: ToolCall| {
                    let ctx = ctx.clone();
                    Box::pin(async move {
                        let Some(sub) = ctx.get::<Subagents>(SUBAGENTS) else {
                            return tool_result(call, "Error: subagents is not mounted");
                        };
                        control::run_send(&sub, caller_identity(&ctx), call).await
                    })
                })
            };
            let list_body: ToolBody = {
                let ctx = ctx.clone();
                Arc::new(move |call: ToolCall| {
                    let ctx = ctx.clone();
                    Box::pin(async move {
                        let Some(sub) = ctx.get::<Subagents>(SUBAGENTS) else {
                            return tool_result(call, "Error: subagents is not mounted");
                        };
                        control::run_list(&sub, caller_identity(&ctx), call).await
                    })
                })
            };
            let interrupt_body: ToolBody = {
                let ctx = ctx.clone();
                Arc::new(move |call: ToolCall| {
                    let ctx = ctx.clone();
                    Box::pin(async move {
                        let Some(sub) = ctx.get::<Subagents>(SUBAGENTS) else {
                            return tool_result(call, "Error: subagents is not mounted");
                        };
                        control::run_interrupt(&sub, caller_identity(&ctx), call).await
                    })
                })
            };
            own_registered(
                ctx,
                vec![
                    reset,
                    roster,
                    tools.register(execute::spec(), task_body)?,
                    tools.register(control::send_spec(), send_body)?,
                    // 后两颗在 code / cordis 的 `on_demand_tools` 里按需；warden 不写，
                    // 它们常驻。
                    tools.register(control::list_spec(), list_body)?,
                    tools.register(control::interrupt_spec(), interrupt_body)?,
                ],
            )?;
            Ok(None)
        },
    )
}

/// 发起这次工具调用的会话身份：主线 `main` / `main#2`，或子代理自己的 id。
///
/// 工具体捕获的是根 ctx，身份要问执行期 ctx（`Tools::execute_on` 递下来的那个）；
/// 拿不到时退回根 ctx 上的会话（也就是 `main`）。
fn caller_identity(ctx: &cordis::Context) -> String {
    crate::tools::registry::exec_ctx()
        .and_then(|c| c.get::<crate::session::log::Sessions>(crate::names::SESSIONS))
        .or_else(|| ctx.get::<crate::session::log::Sessions>(crate::names::SESSIONS))
        .map(|s| s.identity().to_string())
        .unwrap_or_else(|| ROOT_IDENTITY.to_string())
}

#[cfg(test)]
mod coordinator_spawn_tests {
    use super::*;
    use crate::tools::task::coordinator::{
        ChildControl, ChildRunOutput, ChildRunRequest, ChildRunner, SendBoxFuture, StartedChild,
    };
    use crate::tools::task::types::{SubagentResult, SubagentValidateTypeOutcome};

    struct NopControl;

    impl ChildControl for NopControl {
        fn cancel(&self) {}
    }

    struct ImmediateRunner;

    impl ChildRunner for ImmediateRunner {
        type Control = NopControl;
        type RunFuture = SendBoxFuture<ChildRunOutput>;
        type ValidateFuture = SendBoxFuture<SubagentValidateTypeOutcome>;

        fn run(&self, run: ChildRunRequest<Self::Control>) -> Self::RunFuture {
            Box::pin(async move {
                let _ = run
                    .reporter
                    .started(StartedChild {
                        child_session_id: run.request.id.clone(),
                        control: NopControl,
                    })
                    .await;
                ChildRunOutput {
                    result: SubagentResult {
                        success: true,
                        output: Arc::from("ok"),
                        subagent_id: run.request.id.clone(),
                        child_session_id: run.request.id,
                        ..Default::default()
                    },
                }
            })
        }

        fn validate_type(
            &self,
            _subagent_type: String,
            _parent_session_id: String,
            _caller_ctx: cordis::Context,
        ) -> Self::ValidateFuture {
            Box::pin(async { SubagentValidateTypeOutcome::Ok })
        }

        fn on_completed(&self, _completion: crate::tools::task::coordinator::ChildCompletion) {}
    }

    #[tokio::test]
    async fn channel_backend_spawn_goes_through_coordinator() {
        let (tx, rx) = mpsc::unbounded_channel();
        let coord = SubagentCoordinator::new(rx, ImmediateRunner, CoordinatorConfig::default());
        tokio::spawn(async move {
            coord.run().await;
        });
        let backend = ChannelBackend::for_session(tx, ROOT_IDENTITY);
        let result = backend
            .spawn(SubagentRequest {
                id: "sa-coord".into(),
                prompt: "hi".into(),
                description: "coord test".into(),
                subagent_type: "general-purpose".into(),
                parent_session_id: "dock".into(),
                resume_from: None,
                runtime_overrides: SubagentRuntimeOverrides::default(),
                run_in_background: false,
                surface_completion: true,
                await_to_completion: true,
                owner: SubagentOwner::Task,
                cancel_token: tokio_util::sync::CancellationToken::new(),
                revive: false,
                fork: None,
            })
            .await
            .expect("spawn");
        assert!(result.success, "{:?}", result.error);
        assert_eq!(result.output.as_ref(), "ok");
        assert_eq!(result.subagent_id, "sa-coord");
    }

    /// 一直跑到取消为止的 runner，用来观察取消的排空过程。
    struct GatedRunner;

    struct TokenControl(tokio_util::sync::CancellationToken);

    impl ChildControl for TokenControl {
        fn cancel(&self) {
            self.0.cancel();
        }
    }

    impl ChildRunner for GatedRunner {
        type Control = TokenControl;
        type RunFuture = SendBoxFuture<ChildRunOutput>;
        type ValidateFuture = SendBoxFuture<SubagentValidateTypeOutcome>;

        fn run(&self, run: ChildRunRequest<Self::Control>) -> Self::RunFuture {
            Box::pin(async move {
                let token = tokio_util::sync::CancellationToken::new();
                let _ = run
                    .reporter
                    .started(StartedChild {
                        child_session_id: run.request.id.clone(),
                        control: TokenControl(token.clone()),
                    })
                    .await;
                token.cancelled().await;
                // 真实的孩子收尾要花一点时间；立刻返回就测不出"等没等"。
                tokio::time::sleep(Duration::from_millis(80)).await;
                ChildRunOutput {
                    result: SubagentResult {
                        cancelled: true,
                        output: Arc::from(""),
                        subagent_id: run.request.id.clone(),
                        child_session_id: run.request.id,
                        ..Default::default()
                    },
                }
            })
        }

        fn validate_type(
            &self,
            _subagent_type: String,
            _parent_session_id: String,
            _caller_ctx: cordis::Context,
        ) -> Self::ValidateFuture {
            Box::pin(async { SubagentValidateTypeOutcome::Ok })
        }

        fn on_completed(&self, _completion: crate::tools::task::coordinator::ChildCompletion) {}
    }

    fn workflow_request(id: &str, run_id: &str) -> SubagentRequest {
        SubagentRequest {
            id: id.into(),
            prompt: "hi".into(),
            description: "drain test".into(),
            subagent_type: "general-purpose".into(),
            parent_session_id: ROOT_IDENTITY.into(),
            resume_from: None,
            runtime_overrides: SubagentRuntimeOverrides::default(),
            run_in_background: false,
            surface_completion: false,
            await_to_completion: true,
            owner: SubagentOwner::workflow(run_id),
            cancel_token: tokio_util::sync::CancellationToken::new(),
            revive: false,
            fork: None,
        }
    }

    /// 按 run 取消要等孩子真的落地才回执。
    ///
    /// 立刻回执等于告诉调用方"已经排空"，而孩子还在烧 token —— 这条打的就是
    /// `workflow_cancel_waiters` 那套一直没人往里放东西的代码。
    #[tokio::test]
    async fn cancelling_a_workflow_run_waits_for_its_children() {
        let (tx, rx) = mpsc::unbounded_channel();
        let coord = SubagentCoordinator::new(rx, GatedRunner, CoordinatorConfig::default());
        tokio::spawn(async move {
            coord.run().await;
        });
        let backend = ChannelBackend::for_session(tx, ROOT_IDENTITY);

        let child = {
            let backend = backend.clone();
            tokio::spawn(async move { backend.spawn(workflow_request("sa-wf", "wf_1")).await })
        };
        // 等孩子进到 active，否则取消发得太早，等于什么都没取消。
        tokio::time::sleep(Duration::from_millis(50)).await;

        let started = Instant::now();
        backend
            .cancel_workflow_and_drain("wf_1", Duration::from_secs(5))
            .await;
        assert!(
            started.elapsed() >= Duration::from_millis(60),
            "回执早于孩子落地：{:?}",
            started.elapsed()
        );
        let result = child.await.expect("join").expect("spawn");
        assert!(result.cancelled, "{result:?}");
    }

    /// 取消只收自己那一个 run 的孩子，别的 run 不受影响。
    #[tokio::test]
    async fn cancelling_one_run_leaves_another_runs_children_alone() {
        let (tx, rx) = mpsc::unbounded_channel();
        let coord = SubagentCoordinator::new(rx, GatedRunner, CoordinatorConfig::default());
        tokio::spawn(async move {
            coord.run().await;
        });
        let backend = ChannelBackend::for_session(tx, ROOT_IDENTITY);

        let mut children = Vec::new();
        for (id, run_id) in [("sa-a", "wf_1"), ("sa-b", "wf_2")] {
            let backend = backend.clone();
            children.push(tokio::spawn(async move {
                backend.spawn(workflow_request(id, run_id)).await
            }));
        }
        tokio::time::sleep(Duration::from_millis(50)).await;

        backend
            .cancel_workflow_and_drain("wf_1", Duration::from_secs(5))
            .await;
        let mut children = children.into_iter();
        let cancelled = children
            .next()
            .unwrap()
            .await
            .expect("join")
            .expect("spawn");
        assert!(cancelled.cancelled, "wf_1 的孩子应当被取消");

        let survivor = children.next().unwrap();
        assert!(
            tokio::time::timeout(Duration::from_millis(150), survivor)
                .await
                .is_err(),
            "wf_2 的孩子不该被 wf_1 的取消波及"
        );
    }
}

#[cfg(test)]
mod reminder_tests {
    use super::*;
    use crate::tools::registry::ToolBody;
    use dock_base::types::{LogEvent, Refresh, ToolSpec};
    use std::sync::Arc;

    /// 自带插件 `roster` 会排的名册（前导 13、`changed`），经循环同一个解析。
    fn roster_reminder(exec: &Context) -> Option<String> {
        let sessions = exec.get::<Sessions>(SESSIONS)?;
        let item = ContextItem::preamble("subagents.roster", 13, roster_body(exec)?)
            .refresh(Refresh::Changed)
            .marker(ROSTER_MARKER);
        let (pre, tail) = crate::prompt::items::resolve(&sessions, vec![item]);
        pre.into_iter().chain(tail).next()
    }

    fn register_task_tool(ctx: &Context) {
        let tools = ctx.require::<Tools>(TOOLS).unwrap();
        let body: ToolBody =
            Arc::new(|call| Box::pin(async move { crate::tools::registry::tool_result(call, "") }));
        tools
            .register(
                ToolSpec {
                    name: "task".into(),
                    description: "Delegate".into(),
                    parameters_json:
                        r#"{"type":"object","properties":{"subagent_type":{"type":"string"}}}"#
                            .into(),
                },
                body,
            )
            .unwrap();
    }

    /// 名册 reminder 列真实角色、只发一次；压缩后重注。
    #[tokio::test]
    async fn roster_reminder_names_the_roles_once() {
        let dir = tempfile::tempdir().unwrap();
        let _env = dock_base::test_env::scoped().home().cwd(dir.path());
        let ctx = Context::new();
        crate::install_without_llm(&ctx).await.unwrap();
        register_task_tool(&ctx);

        let mut general = crate::agent::presets::SubagentDef {
            name: "通用".into(),
            description: "通用子代理".into(),
            ..Default::default()
        };
        general.tools = Some(vec!["read_file".into()]);
        let mut preset = crate::agent::presets::AgentPreset::new("code");
        preset.tools = Some(vec!["task".into()]);
        preset.agents.insert("general-purpose".into(), general);
        ctx.provide(AGENT_PRESETS, AgentPresets::overlay(preset))
            .unwrap();

        let first = roster_reminder(&ctx).expect("roster reminder");
        assert!(first.starts_with(ROSTER_MARKER), "{first}");
        assert!(first.contains("general-purpose"), "{first}");
        assert!(first.contains("通用子代理"), "{first}");

        let sessions = ctx.require::<Sessions>(SESSIONS).unwrap();
        sessions.append(LogEvent::SystemReminder(first));
        assert!(roster_reminder(&ctx).is_none(), "历史里已有就不再注入");
        sessions.replace_compacted(vec![LogEvent::SystemReminder("summary".into())]);
        assert!(roster_reminder(&ctx).is_some(), "压缩后要重注");
    }
}

#[cfg(test)]
mod team_roster_tests {
    use super::*;
    use dock_base::types::{LogEvent, Refresh};

    /// 自带插件 `roster` 会排的组员名册（尾部 13；只剩自己 `replace`，否则 `changed`），
    /// 经循环同一个解析。
    fn team_roster_reminder(exec: &Context, sub: &Subagents) -> Option<String> {
        let sessions = exec.get::<Sessions>(SESSIONS)?;
        let (body, alone) = team_roster(exec, sub)?;
        let refresh = if alone {
            Refresh::Replace
        } else {
            Refresh::Changed
        };
        let item = ContextItem::tail("subagents.team", 13, body)
            .refresh(refresh)
            .marker(TEAM_ROSTER_MARKER);
        let (pre, tail) = crate::prompt::items::resolve(&sessions, vec![item]);
        pre.into_iter().chain(tail).next()
    }

    /// 组员每一步拿到同组名册：组里有别人才注入，和历史里最近一份一样就不重注，组员
    /// 变了再注入一份。不在组里的没有。
    #[tokio::test]
    async fn teammates_get_a_roster_that_is_reinjected_only_when_it_changes() {
        let (tx, _rx) = mpsc::unbounded_channel();
        let sub = Subagents {
            backend: ChannelBackend::for_session(tx, "main"),
            store: ChildStore::new(),
            workflow_max_concurrent_agents: 1,
            spawn_parents: Default::default(),
        };
        for id in ["a", "b", "solo"] {
            sub.store.ensure(id, "看代码".into(), "explore".into());
        }
        sub.store.set_team("a", Some("review".into()));
        sub.store.set_team("b", Some("review".into()));
        let exec = Context::new().isolate(SESSIONS);
        let _s = exec
            .provide(SESSIONS, Sessions::isolated_as(exec.clone(), "a"))
            .unwrap();

        let body = team_roster_reminder(&exec, &sub).expect("组里有 b");
        assert!(body.starts_with(TEAM_ROSTER_MARKER), "{body}");
        assert!(body.contains("- b (explore: 看代码)"), "{body}");
        assert!(!body.contains("solo"), "{body}");
        let sessions = exec.get::<Sessions>(SESSIONS).unwrap();
        sessions.append(LogEvent::SystemReminder(body));
        assert_eq!(team_roster_reminder(&exec, &sub), None, "没变不重注");

        sub.store
            .ensure("c", "跑测试".into(), "general-purpose".into());
        sub.store.set_team("c", Some("review".into()));
        let again = team_roster_reminder(&exec, &sub).expect("组员变了");
        assert!(again.contains("- c (general-purpose: 跑测试)"), "{again}");

        let solo = Context::new().isolate(SESSIONS);
        let _s = solo
            .provide(SESSIONS, Sessions::isolated_as(solo.clone(), "solo"))
            .unwrap();
        assert_eq!(team_roster_reminder(&solo, &sub), None);
    }
}
