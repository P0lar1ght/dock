//! TUI / mailbox / resume cache. Spawn still goes through [`ChannelBackend`].

#![allow(dead_code)] // Grok-copied API kept for later wiring.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use cordis::Disposable;
use tokio::sync::Notify;

use crate::agent::capability::CapabilityMode;
use crate::agent::turn::TurnControl;
use crate::session::log::Sessions;
use dock_base::types::LogEvent;

use super::types::SubagentOwner;
use super::{SubagentLife, SubagentSnap};

pub(super) struct ChildSlot {
    pub description: String,
    pub subagent_type: String,
    pub life: Mutex<SubagentLife>,
    pub cancelled: AtomicBool,
    pub interrupt: AtomicBool,
    pub(crate) dispose: AtomicBool,
    pub output: Mutex<String>,
    pub events: Mutex<Vec<LogEvent>>,
    /// `events` 每条的时刻（复活时接上原来的，见 [`ChildStore::restore_identity`]）。
    pub event_times: Mutex<Vec<std::time::SystemTime>>,
    /// Live child log so the parent TUI can inspect a running turn.
    pub sessions: Mutex<Option<Sessions>>,
    pub turn: Mutex<Option<Arc<TurnControl>>>,
    pub hold: Mutex<Vec<Disposable>>,
    pub queued: Mutex<VecDeque<Inbound>>,
    /// 同组兄弟发来、没要求叫醒的话（它闲着时到的）：不开新一轮，等它下一轮开跑时
    /// 排在那一轮开头一起带上。
    pub held: Mutex<Vec<Inbound>>,
    /// 派活时 `task` 的 `team`：同一父级、同一组的孩子之间才能互发。
    pub team: Mutex<Option<String>>,
    /// 它自己能做到哪一档（角色工具集 + 委派收窄）。它叫醒兄弟时，兄弟那一轮按两边的
    /// 交集跑（[`CapabilityMode::intersect`]），只读的叫不动能写的去写。
    pub ceiling: Mutex<CapabilityMode>,
    /// 挂在它会话上的那一档（组员才挂，见 runner）。兄弟开的那一轮临时收窄，跑完还原。
    pub cap_base: Mutex<Option<CapabilityMode>>,
    /// 派它的那一页（ctx）：兄弟互发在那一页的会话里记一条 `Notice`（给人看，不进模型
    /// 上下文）。会话在调用点现取。
    pub parent_page: Mutex<Option<cordis::Context>>,
    pub urgent: Mutex<Option<String>>,
    pub(crate) wake: Notify,
    /// 复活时往回拨到第一次启动的时刻（[`ChildStore::restore_identity`]），所以要能改。
    pub started_at: Mutex<Instant>,
    /// 这一轮开跑的时刻（每轮开跑时 [`ChildStore::mark_running`] 重置）。回合结束通知的
    /// Duration 从这里算。
    pub turn_started_at: Mutex<Instant>,
    /// When the child last parked idle; `None` while it is running. Drives the
    /// idle sweep.
    pub parked_at: Mutex<Option<Instant>>,
    pub owner: SubagentOwner,
    /// 启动这个孩子的会话身份（`main` / `main#2`）。`send_message` 的相邻授权
    /// 看它：父只能发给自己的直接子，子只能发给它。
    pub parent: String,
    /// True if the child sent its parent a message during the current turn.
    pub reported_this_turn: AtomicBool,
    /// 最近一轮以失败收尾（模型请求出错、循环报错、起不来）。下一轮开跑时清掉。
    pub failed: AtomicBool,
    /// 停下（空闲或结束）的时刻；在跑时是 `None`。快照的用时算到这里为止。
    pub settled_at: Mutex<Option<Instant>>,
    /// 常驻角色（`agents/<id>.yml` 的 `keep_alive: true`）：不参与空闲清扫。
    /// 派活时定下，之后改预设不影响已经在跑的。
    pub keep_alive: AtomicBool,
    /// 上下文占用：这个孩子自己的账（锚点取它自己的会话）。
    pub context: Mutex<Option<crate::prompt::context_usage::ContextUsage>>,
    /// 它的固定前缀（系统提示 + 工具表 + 窗口）：占用重算要靠它。
    pub context_base: Mutex<Option<crate::prompt::context_usage::ContextBase>>,
    /// 它实际在用的模型与推理强度。
    pub model: Mutex<Option<String>>,
    pub effort: Mutex<Option<String>>,
    /// 上次推给前端的占用（推送的节流基准）。
    pub context_pushed: Mutex<Option<crate::prompt::context_usage::ContextUsage>>,
    /// 派出它的那次 `task` 调用（工具调用 id）。客户端靠它把卡片和子代理对上。
    pub tool_call_id: Mutex<Option<String>>,
    /// 落盘目录（`<父会话>/subagents/<id>/`）；父会话不落盘时没有。
    pub transcript_dir: Mutex<Option<std::path::PathBuf>>,
    /// 第一次启动的时刻（墙钟），写进落盘抬头；同 id 复活时沿用原来的。
    pub started_wall: Mutex<std::time::SystemTime>,
    /// 这一轮是用户（界面 / TUI）发话开的：结束通知送进父信箱但不叫醒父级。
    /// 父级发来话就清掉。
    pub user_turn: AtomicBool,
    /// 派它的那段会话已经从这一页换走了（`/new`、`/resume`、网关换线程）。`parent`
    /// 是页身份，换会话后它不变，所以要单独记：脱离的孩子不再列给这一页、不再往
    /// 这一页的信箱投通知，复活只能从派它的那段会话的落盘目录接。见
    /// [`ChildStore::detach_children_of`]。
    pub(crate) detached: AtomicBool,
    /// 来源（出生时记一次，docs/SUBAGENT-FORK.md 第 4 节）：父会话、分叉点、怎么生的。
    pub lineage: Mutex<Option<crate::session::lineage::Lineage>>,
    /// 回流：结果交回父会话的每一次。
    pub merges: Mutex<Vec<crate::session::lineage::Merge>>,
    /// 升格成了哪个独立会话。升格之后不再归父会话管。
    pub promoted_to: Mutex<Option<String>>,
    /// 给它隔离出的工作树（docs/SUBAGENT-FORK.md 7.4）；收掉时 [`ChildStore::dispose`] 收尾。
    pub isolated: Mutex<Option<dock_sandbox::space::Isolated>>,
    /// 到点提醒的间隔（派它的那一页的预设 `subagents.checkin`，出生时定）和这一轮的计数。
    pub(crate) checkin: Mutex<(
        crate::agent::presets::CheckIn,
        Option<super::checkin::Clock>,
    )>,
}

impl ChildSlot {
    pub(crate) fn life(&self) -> SubagentLife {
        *self.life.lock().unwrap()
    }

    pub(crate) fn disposed(&self) -> bool {
        self.dispose.load(Ordering::Relaxed)
    }

    pub(crate) fn set_life(&self, life: SubagentLife) {
        if life == SubagentLife::Running {
            *self.parked_at.lock().unwrap() = None;
            *self.settled_at.lock().unwrap() = None;
            self.failed.store(false, Ordering::Relaxed);
        } else {
            self.settled_at
                .lock()
                .unwrap()
                .get_or_insert_with(Instant::now);
        }
        *self.life.lock().unwrap() = life;
    }
}

/// 子代理出现或状态变了时调的钩子（参数是 agent id）。插件装配时设一次。
pub(super) type ChangeHook = Arc<dyn Fn(&str) + Send + Sync>;

/// 会话 id → 替它收着的后台任务跑完通知 `(job_id, 正文)`。
type HeldJobs = Arc<Mutex<HashMap<String, Vec<(String, String)>>>>;

#[derive(Clone)]
pub(super) struct ChildStore {
    inner: Arc<Mutex<HashMap<String, Arc<ChildSlot>>>>,
    inbox: Arc<Mutex<ParentInbox>>,
    /// 按 run id 攒的 workflow 子代理上报。与 `inbox` 分开就是为了**不**叫醒
    /// 主线程；由 workflow host 取走。
    workflow_inbox: Arc<Mutex<HashMap<String, Vec<WorkflowReport>>>>,
    /// 每个会话（`main` / `main#N`）一个唤醒：信箱按会话分账，只叫醒收件的那一页。
    /// 共用一个 `Notify` 时，`notify_one` 存下的许可可能被别的页吃掉，收件页就漏了这次唤醒。
    parent_wakes: Arc<Mutex<HashMap<String, Arc<Notify>>>>,
    /// 按会话 id 替还没回到哪一页的会话收着的后台任务跑完通知：`(job_id, 正文)`。
    /// 那段会话回到某一页（`session/reset`）时送进那一页的信箱，见
    /// [`Self::release_held_jobs`]。
    held_jobs: HeldJobs,
    /// 复活（`Subagents::revive`）的临界区：「同 id 没有活着的槽位」到「放回槽位」之间不能
    /// 插进第二次复活——两次都从盘上读到同一份、各自 spawn 一次。
    pub(super) revive_lock: Arc<Mutex<()>>,
    /// 兄弟互发的账：按（父级, 组）记父级没插话以来互发了几条，以及哪些父级按了 Stop
    /// 之后还没重新开放（关着时兄弟叫不醒闲着的组员）。
    teams: Arc<Mutex<TeamBook>>,
    on_change: Arc<OnceLock<ChangeHook>>,
}

#[derive(Default)]
struct TeamBook {
    hops: HashMap<(String, String), u32>,
    closed: HashSet<String>,
}

/// 父级不插话时，同一组之间最多互发几条。到了就拒，让它们先把结论回报给父级。
pub(super) const TEAM_HOP_LIMIT: u32 = 24;

/// 发给一个子代理的一条话。`from` 是发话的兄弟；父级发的是 `None`。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Inbound {
    pub from: Option<String>,
    pub text: String,
}

impl Inbound {
    pub(super) fn from_parent(text: impl Into<String>) -> Self {
        Self {
            from: None,
            text: text.into(),
        }
    }
}

struct ParentInbox {
    notices: VecDeque<Queued>,
}

/// 信箱里的一条通知。
struct Queued {
    /// 收件的会话身份：启动那个孩子的会话（`ChildSlot::parent`）。
    to: String,
    notice: ParentNotice,
    /// 要不要为它叫醒收件页开一轮。不叫醒的照样留着，收件页下一次采样（不管被
    /// 什么叫醒）一并取走——见 [`ChildStore::push_turn_end`]。
    wakes: bool,
}

/// 一条 workflow 子代理的上报。不进父信箱：它是**过程**，run 还没结束就把它
/// 塞给主线程，等于让主线程在半份结果上开一轮。由 workflow host 取走，折进 run
/// 快照和滚动区 `Notice`；模型只在收尾拿到 `complete()` 的结果。
#[derive(Clone, Debug)]
pub struct WorkflowReport {
    pub agent_id: String,
    pub output: String,
}

/// Parent-facing notice, drained by the session actor into a hidden mailbox
/// turn (`LogEvent::SystemReminder`).
#[derive(Clone, Debug)]
pub(super) enum ParentNotice {
    /// Child sent its parent a message during its turn.
    Report { from: String, output: String },
    /// 一次 workflow run 收尾。整条 run 只有这一条通知——过程都在里面了。
    WorkflowDone {
        name: String,
        status: String,
        elapsed_ms: u64,
        /// `complete()` 的结果，或失败 / 暂停的原因。
        summary: String,
        /// 过程中各子代理的上报，按发生顺序。`agent_id` 已换成行上的 label。
        reports: Vec<WorkflowReport>,
        /// 攒不下而被丢掉的更早的上报条数。通知里如实说一句，别让主线程以为
        /// 这就是全部过程。
        dropped_reports: usize,
    },
    /// 一条后台任务（后台 bash、转入后台的命令、monitor）跑完了。正文已经排好版
    /// （`job-notify` 插件写的）；`job_id` 用来在模型自己 `kill_task` 停掉它时撤掉。
    JobDone { job_id: String, text: String },
    /// `monitor` 的一批 stdout 行（正文已排好版）。不随 `kill_task` 撤：已经发生的事件照送。
    JobEvent { text: String },
    /// 一颗插件主动送来的话（`host.followup`）：外部事件、定时检查、面板按钮。
    Plugin { plugin: String, text: String },
    /// One per finished child turn: the child is idle and can be continued.
    TurnEnd {
        id: String,
        subagent_type: String,
        description: String,
        duration_ms: u64,
        cancelled: bool,
        /// The child's turn text, carried when it did not message the parent this turn so
        /// the parent is not left waiting on an empty notice.
        output: Option<String>,
    },
}

impl ChildStore {
    pub fn new() -> Self {
        Self {
            inner: Arc::new(Mutex::new(HashMap::new())),
            inbox: Arc::new(Mutex::new(ParentInbox {
                notices: VecDeque::new(),
            })),
            workflow_inbox: Arc::new(Mutex::new(HashMap::new())),
            parent_wakes: Arc::new(Mutex::new(HashMap::new())),
            held_jobs: Arc::new(Mutex::new(HashMap::new())),
            revive_lock: Arc::new(Mutex::new(())),
            teams: Arc::new(Mutex::new(TeamBook::default())),
            on_change: Arc::new(OnceLock::new()),
        }
    }

    /// 设状态变化钩子（只认第一次）。见 [`crate::SUBAGENT_CHANGED`]。
    pub fn set_on_change(&self, hook: ChangeHook) {
        let _ = self.on_change.set(hook);
    }

    /// 报一次 `id` 变了。调用时不能拿着 `inner` 锁：监听者会回头取快照。
    /// 落盘的子代理顺手把抬头（状态、用时、回报）重写一份。
    fn changed(&self, id: &str) {
        self.write_meta(id);
        self.notify_changed(id);
    }

    /// 只报一次「变了」，不重写落盘抬头（占用不进 meta，不用每次都写盘）。
    fn notify_changed(&self, id: &str) {
        if let Some(hook) = self.on_change.get() {
            hook(id);
        }
    }

    /// 这个孩子的固定前缀（系统提示 + 工具表 + 窗口）。
    pub fn context_base(&self, id: &str) -> Option<crate::prompt::context_usage::ContextBase> {
        let slot = self.get(id)?;
        let guard = slot.context_base.lock().unwrap();
        *guard
    }

    /// 这个孩子自己的会话（锚点与历史都在里面）。
    pub fn sessions(&self, id: &str) -> Option<Sessions> {
        let slot = self.get(id)?;
        let guard = slot.sessions.lock().unwrap();
        guard.clone()
    }

    /// 记下这个孩子实际在用的模型与推理强度。
    pub fn set_model(&self, id: &str, model: Option<String>, effort: Option<String>) {
        let Some(slot) = self.get(id) else {
            return;
        };
        *slot.model.lock().unwrap() = model;
        *slot.effort.lock().unwrap() = effort;
    }

    /// 记下这个孩子的固定前缀。
    pub fn set_context_base(&self, id: &str, base: crate::prompt::context_usage::ContextBase) {
        let Some(slot) = self.get(id) else {
            return;
        };
        *slot.context_base.lock().unwrap() = Some(base);
    }

    /// 记一次上下文占用。变化不到上一次占用的 1% 就不推 —— 并行跑多个孩子时，
    /// 每一步都推会把前端刷爆。
    pub fn set_context(&self, id: &str, usage: Option<crate::prompt::context_usage::ContextUsage>) {
        let Some(slot) = self.get(id) else {
            return;
        };
        *slot.context.lock().unwrap() = usage;
        let Some(new) = usage else {
            return;
        };
        let mut pushed = slot.context_pushed.lock().unwrap();
        let worth_pushing = match *pushed {
            Some(old) => new.used.abs_diff(old.used).saturating_mul(100) >= old.used.max(1),
            None => true,
        };
        if !worth_pushing {
            return;
        }
        *pushed = Some(new);
        drop(pushed);
        self.notify_changed(id);
    }

    /// 标记 / 清掉「这一轮是用户开的」。
    /// 这一页还能再留几个常驻孩子。常驻孩子不参与回收清扫，得有个数上限：
    /// 每派一个常驻角色就多一份常驻开销，不封顶会一直涨。
    pub fn keep_alive_budget_left(&self, parent: &str) -> bool {
        let map = self.inner.lock().unwrap();
        let kept = map
            .values()
            .filter(|s| {
                s.keep_alive.load(Ordering::Relaxed)
                    && s.parent == parent
                    && s.life() != super::SubagentLife::Done
                    && !s.detached.load(Ordering::Relaxed)
            })
            .count();
        kept < super::MAX_KEEP_ALIVE_PER_PARENT
    }

    /// 槽位建好之后补常驻标记（角色名册要等槽位存在才知道该角色的定义）。
    pub fn set_keep_alive(&self, id: &str, on: bool) {
        if let Some(slot) = self.get(id) {
            slot.keep_alive.store(on, Ordering::Relaxed);
        }
    }

    pub fn set_user_turn(&self, id: &str, on: bool) {
        if let Some(slot) = self.get(id) {
            slot.user_turn.store(on, Ordering::Relaxed);
        }
    }

    /// 同 id 复活前：拿走已经收掉的那份槽位（返回它的对话和抬头信息），让新的一份从头建。
    /// 还活着（在跑 / 空闲）的不动，返回 `None`。
    pub fn take_settled(&self, id: &str) -> Option<SettledChild> {
        let mut map = self.inner.lock().unwrap();
        if map.get(id)?.life() != SubagentLife::Done {
            return None;
        }
        let slot = map.remove(id)?;
        drop(map);
        let (events, times) = match slot.sessions.lock().unwrap().as_ref() {
            Some(s) => (s.events(), s.times()),
            None => (
                slot.events.lock().unwrap().clone(),
                slot.event_times.lock().unwrap().clone(),
            ),
        };
        let started_wall = *slot.started_wall.lock().unwrap();
        let tool_call_id = slot.tool_call_id.lock().unwrap().clone();
        let lineage = slot.lineage.lock().unwrap().clone();
        let merges = slot.merges.lock().unwrap().clone();
        Some(SettledChild {
            lineage,
            merges,
            description: slot.description.clone(),
            subagent_type: slot.subagent_type.clone(),
            workflow: matches!(slot.owner, SubagentOwner::Workflow { .. }),
            events,
            times,
            started_wall,
            tool_call_id,
        })
    }

    /// 复活出来的新槽位接上原来的启动时刻和派它的 `task` 调用（列表里不挪位置、卡片还对得上）。
    #[allow(clippy::too_many_arguments)]
    pub fn restore_identity(
        &self,
        id: &str,
        started_wall: std::time::SystemTime,
        tool_call_id: Option<String>,
        events: Vec<LogEvent>,
        times: Vec<std::time::SystemTime>,
        lineage: Option<crate::session::lineage::Lineage>,
        merges: Vec<crate::session::lineage::Merge>,
    ) {
        let Some(slot) = self.get(id) else {
            return;
        };
        // 来源、回流跟着身份走：复活不是新生。
        *slot.lineage.lock().unwrap() = lineage;
        *slot.merges.lock().unwrap() = merges;
        *slot.started_wall.lock().unwrap() = started_wall;
        // 用时也从第一次启动算（和盘上的 `settled_ms - started_ms` 一致）：只拨墙钟的话，
        // 界面上是「很久以前启动、用时只有几秒」。
        let since = std::time::SystemTime::now()
            .duration_since(started_wall)
            .unwrap_or_default();
        if let Some(at) = Instant::now().checked_sub(since) {
            *slot.started_at.lock().unwrap() = at;
        }
        *slot.tool_call_id.lock().unwrap() = tool_call_id;
        *slot.events.lock().unwrap() = events;
        *slot.event_times.lock().unwrap() = times;
        // 启动时刻、toolCallId 变了：客户端要拿到新身份，不然整轮看到的都是新槽位的。
        self.changed(id);
    }

    /// 这个子代理落盘到 `dir`，马上写一份抬头。
    pub fn set_transcript_dir(&self, id: &str, dir: std::path::PathBuf) {
        let Some(slot) = self.get(id) else {
            return;
        };
        *slot.transcript_dir.lock().unwrap() = Some(dir);
        self.write_meta(id);
    }

    fn write_meta(&self, id: &str) {
        let Some(slot) = self.get(id) else {
            return;
        };
        let Some(dir) = slot.transcript_dir.lock().unwrap().clone() else {
            return;
        };
        let snap = snap(id, &slot);
        let settled_ms = snap.settled_at.map(|at| {
            unix_ms(
                std::time::SystemTime::now()
                    .checked_sub(at.elapsed())
                    .unwrap_or(std::time::UNIX_EPOCH),
            )
        });
        // 来源里的 `task` 在派活时还不一定知道（工具调用 id 是之后记上的）：写盘时补。
        let lineage = slot.lineage.lock().unwrap().clone().map(|mut l| {
            if l.task.is_none() {
                l.task = snap
                    .tool_call_id
                    .clone()
                    .or_else(|| slot.owner.workflow_run_id().map(str::to_string));
            }
            l
        });
        let promoted_to = slot.promoted_to.lock().unwrap().clone();
        let meta = crate::session::persist::SubagentMeta {
            id: id.to_string(),
            description: snap.description.clone(),
            subagent_type: snap.subagent_type.clone(),
            tool_call_id: snap.tool_call_id.clone(),
            workflow: matches!(slot.owner, SubagentOwner::Workflow { .. }),
            status: snap.status().to_string(),
            started_ms: unix_ms(snap.started_wall),
            settled_ms,
            tool_calls: self
                .events(id)
                .iter()
                .filter(|e| matches!(e, LogEvent::ToolExecute { .. }))
                .count() as u64,
            output: cap_chars(snap.output.trim(), META_OUTPUT_CHARS),
            team: slot.team.lock().unwrap().clone(),
            // 子代理归派它的会话管；升格成独立会话之后没有。
            owner: if promoted_to.is_some() {
                None
            } else {
                lineage.as_ref().map(|l| l.parent.clone())
            },
            lineage,
            merges: slot.merges.lock().unwrap().clone(),
            promoted_to,
        };
        if let Err(e) = crate::session::persist::save_subagent_meta(&dir, &meta) {
            tracing::warn!(agent = id, error = %e, "subagent: failed to write subagent.json");
        }
    }

    /// 记下来源。只记第一次：同一个 id 复活、接着聊都不改出生时的来源。
    pub fn set_lineage_once(&self, id: &str, lineage: crate::session::lineage::Lineage) {
        let Some(slot) = self.get(id) else {
            return;
        };
        {
            let mut cur = slot.lineage.lock().unwrap();
            if cur.is_some() {
                return;
            }
            *cur = Some(lineage);
        }
        self.write_meta(id);
    }

    /// 定下它的到点提醒间隔。
    pub fn set_checkin(&self, id: &str, cfg: crate::agent::presets::CheckIn) {
        if let Some(slot) = self.get(id) {
            *slot.checkin.lock().unwrap() = (cfg, None);
        }
    }

    /// 它这一轮走到第 `step` 步、累计用掉 `tokens` 时该不该提醒汇报（`step == 0` 重新计）。
    pub(crate) fn check_in(
        &self,
        id: &str,
        step: u64,
        tokens: u64,
    ) -> Option<super::checkin::Progress> {
        let slot = self.get(id)?;
        let mut guard = slot.checkin.lock().unwrap();
        let (cfg, clock) = &mut *guard;
        let now = Instant::now();
        if step == 0 || clock.is_none() {
            *clock = Some(super::checkin::Clock::start(cfg, now, tokens));
            if step == 0 {
                return None;
            }
        }
        clock.as_mut()?.tick(cfg, step, now, tokens)
    }

    /// 记下给它隔离出的工作树（收掉时收尾）。
    pub fn set_isolated(&self, id: &str, iso: dock_sandbox::space::Isolated) {
        if let Some(slot) = self.get(id) {
            *slot.isolated.lock().unwrap() = Some(iso);
        }
    }

    /// 它的隔离工作树（没有就是 `None`）。
    pub fn isolated(&self, id: &str) -> Option<dock_sandbox::space::Isolated> {
        self.get(id)?.isolated.lock().unwrap().clone()
    }

    /// 记下升格成了哪个独立会话（之后不再归父会话管），写进落盘抬头。
    pub fn set_promoted(&self, id: &str, session: &str) {
        let Some(slot) = self.get(id) else {
            return;
        };
        *slot.promoted_to.lock().unwrap() = Some(session.to_string());
        self.changed(id);
    }

    /// 记一次回流（结果交回父会话），写进落盘抬头。
    pub fn record_merge(&self, id: &str, merge: crate::session::lineage::Merge) {
        let Some(slot) = self.get(id) else {
            return;
        };
        slot.merges.lock().unwrap().push(merge);
        self.write_meta(id);
    }

    /// 记下派出 `id` 的那次 `task` 调用。
    pub fn set_tool_call(&self, id: &str, tool_call_id: &str) {
        let Some(slot) = self.get(id) else {
            return;
        };
        *slot.tool_call_id.lock().unwrap() = Some(tool_call_id.to_string());
        self.changed(id);
    }

    /// 这一轮以失败收尾。紧接着的 `park_idle` / `dispose` 会报变化。
    pub fn set_failed(&self, id: &str, failed: bool) {
        if let Some(slot) = self.get(id) {
            slot.failed.store(failed, Ordering::Relaxed);
        }
    }

    /// 开下一轮（第一轮或接着聊）。这一轮的用时从这里算：上一轮收尾时队列里已经有
    /// 下一条的，中间不经过 idle，也要重新起算。
    pub fn mark_running(&self, id: &str) {
        let Some(slot) = self.get(id) else {
            return;
        };
        *slot.turn_started_at.lock().unwrap() = Instant::now();
        let was = slot.life();
        slot.set_life(SubagentLife::Running);
        if was != SubagentLife::Running {
            self.changed(id);
        }
    }

    /// 会话 `parent` 的信箱唤醒（没有就建）。
    pub fn parent_wake(&self, parent: &str) -> Arc<Notify> {
        self.parent_wakes
            .lock()
            .unwrap()
            .entry(parent.to_string())
            .or_insert_with(|| Arc::new(Notify::new()))
            .clone()
    }

    /// 会话 `parent` 的信箱里有没有**值得为它开一轮**的东西（不叫醒的通知不算）。
    pub fn has_parent_notices(&self, parent: &str) -> bool {
        self.inbox
            .lock()
            .unwrap()
            .notices
            .iter()
            .any(|q| q.to == parent && q.wakes)
    }

    /// 会话 `parent` 关掉了：丢掉它的唤醒和送不到的通知，别让按页的表只增不减。
    pub fn forget_parent(&self, parent: &str) {
        self.parent_wakes.lock().unwrap().remove(parent);
        self.inbox
            .lock()
            .unwrap()
            .notices
            .retain(|q| q.to != parent);
    }

    /// 启动 `id` 的会话；不认识的孩子算主会话的。
    fn parent_of(&self, id: &str) -> String {
        self.get(id)
            .map(|slot| slot.parent.clone())
            .unwrap_or_else(|| crate::session::log::ROOT_IDENTITY.to_string())
    }

    pub fn ensure(&self, id: &str, description: String, subagent_type: String) -> Arc<ChildSlot> {
        self.ensure_owned(
            id,
            description,
            subagent_type,
            SubagentOwner::Task,
            crate::session::log::ROOT_IDENTITY,
            false,
        )
    }

    pub fn ensure_owned(
        &self,
        id: &str,
        description: String,
        subagent_type: String,
        owner: SubagentOwner,
        parent: &str,
        keep_alive: bool,
    ) -> Arc<ChildSlot> {
        let mut map = self.inner.lock().unwrap();
        if let Some(slot) = map.get(id) {
            return slot.clone();
        }
        let now = Instant::now();
        let slot = Arc::new(ChildSlot {
            description,
            subagent_type,
            life: Mutex::new(SubagentLife::Running),
            cancelled: AtomicBool::new(false),
            interrupt: AtomicBool::new(false),
            dispose: AtomicBool::new(false),
            output: Mutex::new(String::new()),
            events: Mutex::new(Vec::new()),
            event_times: Mutex::new(Vec::new()),
            sessions: Mutex::new(None),
            turn: Mutex::new(None),
            hold: Mutex::new(Vec::new()),
            queued: Mutex::new(VecDeque::new()),
            held: Mutex::new(Vec::new()),
            team: Mutex::new(None),
            ceiling: Mutex::new(CapabilityMode::All),
            cap_base: Mutex::new(None),
            parent_page: Mutex::new(None),
            urgent: Mutex::new(None),
            wake: Notify::new(),
            started_at: Mutex::new(now),
            turn_started_at: Mutex::new(now),
            parked_at: Mutex::new(None),
            owner,
            parent: parent.to_owned(),
            reported_this_turn: AtomicBool::new(false),
            failed: AtomicBool::new(false),
            settled_at: Mutex::new(None),
            keep_alive: AtomicBool::new(keep_alive),
            context: Mutex::new(None),
            context_base: Mutex::new(None),
            model: Mutex::new(None),
            effort: Mutex::new(None),
            context_pushed: Mutex::new(None),
            tool_call_id: Mutex::new(None),
            transcript_dir: Mutex::new(None),
            started_wall: Mutex::new(std::time::SystemTime::now()),
            user_turn: AtomicBool::new(false),
            detached: AtomicBool::new(false),
            lineage: Mutex::new(None),
            merges: Mutex::new(Vec::new()),
            promoted_to: Mutex::new(None),
            isolated: Mutex::new(None),
            checkin: Mutex::new((crate::agent::presets::CheckIn::DEFAULT, None)),
        });
        map.insert(id.to_owned(), slot.clone());
        drop(map);
        self.changed(id);
        slot
    }

    pub fn get(&self, id: &str) -> Option<Arc<ChildSlot>> {
        self.inner.lock().unwrap().get(id).cloned()
    }

    /// 全部没脱离的孩子（不分页；按页取用 [`Self::children_of`]）。
    pub fn list(&self) -> Vec<SubagentSnap> {
        self.inner
            .lock()
            .unwrap()
            .iter()
            .filter(|(_, s)| !s.detached.load(Ordering::Relaxed))
            .map(|(id, s)| snap(id, s))
            .collect()
    }

    /// `parent` 启动的孩子（不论死活；脱离的不列）。
    pub fn children_of(&self, parent: &str) -> Vec<SubagentSnap> {
        self.inner
            .lock()
            .unwrap()
            .iter()
            .filter(|(_, s)| s.parent == parent && !s.detached.load(Ordering::Relaxed))
            .map(|(id, s)| snap(id, s))
            .collect()
    }

    pub fn snapshot(&self, id: &str) -> Option<SubagentSnap> {
        self.inner.lock().unwrap().get(id).map(|s| snap(id, s))
    }

    pub fn events(&self, id: &str) -> Vec<LogEvent> {
        let Some(slot) = self.get(id) else {
            return Vec::new();
        };
        if let Some(sessions) = slot.sessions.lock().unwrap().as_ref() {
            return sessions.events();
        }
        let cloned = slot.events.lock().unwrap().clone();
        cloned
    }

    /// [`Self::events`] 每条的时刻（条数对不上时调用方当「现在」）。
    pub fn event_times(&self, id: &str) -> Vec<std::time::SystemTime> {
        let Some(slot) = self.get(id) else {
            return Vec::new();
        };
        if let Some(sessions) = slot.sessions.lock().unwrap().as_ref() {
            return sessions.times();
        }
        let cloned = slot.event_times.lock().unwrap().clone();
        cloned
    }

    pub fn set_sessions(&self, id: &str, sessions: Sessions) {
        if let Some(slot) = self.get(id) {
            *slot.sessions.lock().unwrap() = Some(sessions);
        }
    }

    pub fn set_turn(&self, id: &str, turn: Arc<TurnControl>) {
        if let Some(slot) = self.get(id) {
            *slot.turn.lock().unwrap() = Some(turn);
        }
    }

    pub fn set_hold(&self, id: &str, hold: Vec<Disposable>) {
        if let Some(slot) = self.get(id) {
            *slot.hold.lock().unwrap() = hold;
        }
    }

    pub fn set_events(&self, id: &str, events: Vec<LogEvent>) {
        if let Some(slot) = self.get(id) {
            *slot.events.lock().unwrap() = events;
        }
    }

    pub fn set_output(&self, id: &str, output: String) {
        if let Some(slot) = self.get(id) {
            *slot.output.lock().unwrap() = output;
        }
    }

    pub fn park_idle(&self, id: &str, output: String, cancelled: bool) {
        let Some(slot) = self.get(id) else {
            return;
        };
        if slot.dispose.load(Ordering::Relaxed) {
            self.dispose(id, output, cancelled);
            return;
        }
        if cancelled {
            slot.cancelled.store(true, Ordering::Relaxed);
        }
        *slot.output.lock().unwrap() = output;
        *slot.parked_at.lock().unwrap() = Some(Instant::now());
        slot.set_life(SubagentLife::Idle);
        slot.wake.notify_waiters();
        self.changed(id);
    }

    pub fn finish(&self, id: &str, output: String, cancelled: bool) {
        self.dispose(id, output, cancelled);
    }

    pub fn dispose(&self, id: &str, output: String, cancelled: bool) {
        let Some(slot) = self.get(id) else {
            return;
        };
        slot.dispose.store(true, Ordering::Relaxed);
        if cancelled {
            slot.cancelled.store(true, Ordering::Relaxed);
        }
        *slot.output.lock().unwrap() = output;
        slot.set_life(SubagentLife::Done);
        if let Some(turn) = slot.turn.lock().unwrap().as_ref() {
            turn.cancel();
        }
        slot.hold.lock().unwrap().clear();
        // 隔离的工作树收尾：没改动或已经合回去就删，还有没合的改动就留着（分支在）。只收一次。
        if let Some(iso) = slot.isolated.lock().unwrap().take() {
            match dock_sandbox::space::settle_isolated(&iso) {
                Ok(s) if !s.removed => tracing::info!(
                    target: "dock::task", agent = %id, branch = %s.branch,
                    "隔离工作树还有没合回去的改动，留着"
                ),
                Ok(_) => {}
                Err(e) => {
                    tracing::warn!(target: "dock::task", agent = %id, "隔离工作树收尾失败：{e}")
                }
            }
        }
        slot.wake.notify_waiters();
        // 发给它自己的通知（它起的后台任务跑完了）没人取了，一起丢掉。
        self.inbox.lock().unwrap().notices.retain(|q| q.to != id);
        self.changed(id);
    }

    pub fn mark_cancelled(&self, id: &str) -> bool {
        self.request_dispose(id)
    }

    pub fn request_dispose(&self, id: &str) -> bool {
        let Some(slot) = self.get(id) else {
            return false;
        };
        if slot.life() == SubagentLife::Done {
            return false;
        }
        slot.dispose.store(true, Ordering::Relaxed);
        slot.cancelled.store(true, Ordering::Relaxed);
        if let Some(turn) = slot.turn.lock().unwrap().as_ref() {
            turn.cancel();
        }
        slot.wake.notify_waiters();
        true
    }

    /// 收掉 `parent` 派的、正在跑的孩子（Stop / 新会话）。返回收掉的 id。
    ///
    /// 协调器只管孩子的**第一轮**：第一轮交回结果后它就从协调器的账上下来了，被
    /// `send_message` 叫起来的后续轮只在 `drive_child` 里跑，按会话取消够不着。
    /// 这里按槽位直接停。与协调器同一口径：workflow 派的归那次 run 管，不收；
    /// 空闲的没在干活，不收。
    pub fn cancel_running_children_of(&self, parent: &str) -> Vec<String> {
        self.close_team_wakes(parent);
        let running: Vec<String> = self
            .inner
            .lock()
            .unwrap()
            .iter()
            .filter(|(_, s)| {
                s.parent == parent && s.life() == SubagentLife::Running && !s.owner.is_workflow()
            })
            .map(|(id, _)| id.clone())
            .collect();
        running
            .into_iter()
            .filter(|id| self.request_dispose(id))
            .collect()
    }

    /// 页 `page` 换了会话：它派的孩子跟旧会话走，从这一页脱离。返回脱离的 id。
    ///
    /// `parent` 记的是页身份，换会话后不变，不脱离的话旧会话的孩子会接着往这一页的
    /// 信箱投通知、出现在新会话的 `list_agents` 和子代理列表里。在跑的停掉、空闲的
    /// 收掉（对话已落在旧会话的 `subagents/<id>/`，回到那段会话还能接着聊），信箱里
    /// 它们还没送到的通知一起丢掉。workflow 派的归那次 run 管，不动。
    pub fn detach_children_of(&self, page: &str) -> Vec<String> {
        self.close_team_wakes(page);
        let ids: Vec<String> = self
            .inner
            .lock()
            .unwrap()
            .iter()
            .filter(|(_, s)| {
                s.parent == page
                    && !s.owner.is_workflow()
                    && !s.detached.swap(true, Ordering::Relaxed)
            })
            .map(|(id, _)| id.clone())
            .collect();
        for id in &ids {
            let Some(slot) = self.get(id) else { continue };
            match slot.life() {
                SubagentLife::Running => {
                    self.request_dispose(id);
                }
                SubagentLife::Idle => {
                    let output = slot.output.lock().unwrap().clone();
                    self.dispose(id, output, false);
                }
                SubagentLife::Done => {}
            }
        }
        if !ids.is_empty() {
            self.inbox.lock().unwrap().notices.retain(|q| {
                q.to != page || !notice_child(&q.notice).is_some_and(|c| ids.iter().any(|i| i == c))
            });
        }
        ids
    }

    /// `id` 跟着旧会话从页上脱离了（见 [`Self::detach_children_of`]）。
    pub fn is_detached(&self, id: &str) -> bool {
        self.get(id)
            .is_some_and(|s| s.detached.load(Ordering::Relaxed))
    }

    /// 复活前丢掉一份已脱离、已收完尾的槽位：它属于别的会话（或这段会话的上一次打开），
    /// 内存里那份不作数，要从当前会话的落盘目录接。
    ///
    /// 还在收尾的不删（返回 `Err`）：它这一轮的采样还没回来，手上可能正在送回报——槽位
    /// 没了，回报就退回第 1 页的信箱；复活也会改走「从盘上接」，而内存里那个还活着。
    pub fn forget_detached(&self, id: &str) -> Result<(), String> {
        let mut map = self.inner.lock().unwrap();
        let Some(slot) = map.get(id) else {
            return Ok(());
        };
        if !slot.detached.load(Ordering::Relaxed) {
            return Ok(());
        }
        if slot.life() != SubagentLife::Done {
            return Err(format!("子代理 {id} 正在收尾，稍后再接着聊"));
        }
        map.remove(id);
        Ok(())
    }

    pub fn request_interrupt(&self, id: &str) -> InterruptOutcome {
        let Some(slot) = self.get(id) else {
            return InterruptOutcome::Missing;
        };
        match slot.life() {
            SubagentLife::Done => InterruptOutcome::Settled,
            SubagentLife::Idle => InterruptOutcome::Settled,
            SubagentLife::Running => {
                slot.interrupt.store(true, Ordering::Relaxed);
                if let Some(turn) = slot.turn.lock().unwrap().as_ref() {
                    turn.cancel();
                }
                slot.wake.notify_waiters();
                InterruptOutcome::Requested
            }
        }
    }

    /// Returns `true` if the child was already running (message waits for
    /// this turn). `false` means it was idle: life flips to running now.
    pub fn enqueue_queued(&self, id: &str, message: String) -> Result<bool, String> {
        self.enqueue_inbound(id, Inbound::from_parent(message))
    }

    /// 同 [`Self::enqueue_queued`]，带上是谁发的（兄弟发的进同一个队列）。
    pub fn enqueue_inbound(&self, id: &str, message: Inbound) -> Result<bool, String> {
        let slot = self
            .get(id)
            .ok_or_else(|| format!("unknown subagent {id}"))?;
        if slot.life() == SubagentLife::Done || slot.dispose.load(Ordering::Relaxed) {
            return Err(format!("subagent {id} is done; message was not delivered"));
        }
        let running = slot.life() == SubagentLife::Running;
        slot.queued.lock().unwrap().push_back(message);
        if !running {
            slot.set_life(SubagentLife::Running);
        }
        notify_inbox(&slot);
        if !running {
            self.changed(id);
        }
        Ok(running)
    }

    /// 用户发给子代理的消息。返回 `true` = 孩子在跑：作为插话进它自己会话的
    /// 收件箱，下一个步骤边界并进这一轮（不取消，长命令转后台让路）。`false` =
    /// 它在 idle：life 翻成 running，下一轮开跑。
    pub fn push_urgent(&self, id: &str, message: String) -> Result<bool, String> {
        let slot = self
            .get(id)
            .ok_or_else(|| format!("unknown subagent {id}"))?;
        if slot.life() == SubagentLife::Done || slot.dispose.load(Ordering::Relaxed) {
            return Err(format!("subagent {id} is done; message was not delivered"));
        }
        let running = slot.life() == SubagentLife::Running;
        let sessions = slot.sessions.lock().unwrap().clone();
        match sessions {
            Some(sessions) if running => {
                sessions.push_steer(message, Vec::new());
                if let Some(turn) = slot.turn.lock().unwrap().as_ref() {
                    turn.request_yield();
                }
            }
            _ => {
                *slot.urgent.lock().unwrap() = Some(message);
                if !running {
                    slot.set_life(SubagentLife::Running);
                }
            }
        }
        notify_inbox(&slot);
        if !running {
            self.changed(id);
        }
        Ok(running)
    }

    /// Queued count and whether an urgent payload is waiting.
    pub fn inbox_pending(&self, id: &str) -> (usize, bool) {
        let Some(slot) = self.get(id) else {
            return (0, false);
        };
        let queued = slot.queued.lock().unwrap().len();
        let urgent = slot.urgent.lock().unwrap().is_some();
        (queued, urgent)
    }

    /// 下一轮的开头：先是 idle 时收到的那条，再是这一轮收尾后才到、没赶上并进去
    /// 的插话（在孩子自己会话的收件箱里，按到达顺序合成一条）。
    pub fn take_urgent(&self, id: &str) -> Option<String> {
        let slot = self.get(id)?;
        if let Some(u) = slot.urgent.lock().unwrap().take() {
            return Some(u);
        }
        let sessions = slot.sessions.lock().unwrap().clone()?;
        let stranded: Vec<String> = sessions.take_steers().into_iter().map(|s| s.text).collect();
        (!stranded.is_empty()).then(|| stranded.join("\n\n"))
    }

    pub fn take_queued(&self, id: &str) -> Option<Inbound> {
        self.get(id)
            .and_then(|s| s.queued.lock().unwrap().pop_front())
    }

    /// 在跑的孩子在下一步边界取走父级排队的消息（全部，按到达顺序）。
    ///
    /// 只在孩子 `Running` 时取：idle 的孩子由 `wait_next` 拿消息开下一轮，
    /// 这里抢走就会让那一轮起不来。
    pub fn take_queued_for_step(&self, id: &str) -> Vec<Inbound> {
        let Some(slot) = self.get(id) else {
            return Vec::new();
        };
        if slot.life() != SubagentLife::Running || slot.disposed() {
            return Vec::new();
        }
        // 闲着时收着的兄弟消息：它被别人叫起来了，下一步一并读到（开跑前没赶上的那批）。
        let mut drained: Vec<Inbound> = std::mem::take(&mut *slot.held.lock().unwrap());
        drained.extend(slot.queued.lock().unwrap().drain(..));
        drained
    }

    /// 兄弟发来、不叫醒的一条：收着，等它下一轮开跑时一起带上（[`Self::take_held`]）。
    pub fn hold_for_next_turn(&self, id: &str, message: Inbound) -> Result<(), String> {
        let slot = self
            .get(id)
            .ok_or_else(|| format!("unknown subagent {id}"))?;
        if slot.life() == SubagentLife::Done || slot.disposed() {
            return Err(format!("subagent {id} is done; message was not delivered"));
        }
        slot.held.lock().unwrap().push(message);
        Ok(())
    }

    /// 这一轮开跑前取走收着的兄弟消息（按到达顺序）。
    pub fn take_held(&self, id: &str) -> Vec<Inbound> {
        self.get(id)
            .map(|s| std::mem::take(&mut *s.held.lock().unwrap()))
            .unwrap_or_default()
    }

    /// 派活时定下它属于哪一组（`None` = 不在组里）。写进落盘抬头。
    pub fn set_team(&self, id: &str, team: Option<String>) {
        let Some(slot) = self.get(id) else {
            return;
        };
        *slot.team.lock().unwrap() = team;
        self.write_meta(id);
    }

    pub fn team_of(&self, id: &str) -> Option<String> {
        self.get(id).and_then(|s| s.team.lock().unwrap().clone())
    }

    /// 和 `id` 同一父级、同一组、还能续的兄弟（不含它自己；脱离的不算）。
    pub fn teammates_of(&self, id: &str) -> Vec<SubagentSnap> {
        let Some(me) = self.get(id) else {
            return Vec::new();
        };
        let Some(team) = me.team.lock().unwrap().clone() else {
            return Vec::new();
        };
        let mut mates: Vec<SubagentSnap> = self
            .inner
            .lock()
            .unwrap()
            .iter()
            .filter(|(other, s)| {
                other.as_str() != id
                    && s.parent == me.parent
                    && !s.detached.load(Ordering::Relaxed)
                    && s.life() != SubagentLife::Done
                    && s.team.lock().unwrap().as_deref() == Some(team.as_str())
            })
            .map(|(other, s)| snap(other, s))
            .collect();
        mates.sort_by_key(|s| s.started_wall);
        mates
    }

    pub fn set_ceiling(&self, id: &str, ceiling: CapabilityMode) {
        if let Some(slot) = self.get(id) {
            *slot.ceiling.lock().unwrap() = ceiling;
        }
    }

    pub fn ceiling_of(&self, id: &str) -> CapabilityMode {
        self.get(id)
            .map(|s| *s.ceiling.lock().unwrap())
            .unwrap_or(CapabilityMode::ReadOnly)
    }

    pub fn set_cap_base(&self, id: &str, base: CapabilityMode) {
        if let Some(slot) = self.get(id) {
            *slot.cap_base.lock().unwrap() = Some(base);
        }
    }

    pub fn set_parent_page(&self, id: &str, page: cordis::Context) {
        if let Some(slot) = self.get(id) {
            *slot.parent_page.lock().unwrap() = Some(page);
        }
    }

    /// `id` 是不是派它的那一页的预设里，组 `team` 声明的枢纽（按角色认）。父页还没挂上、
    /// 预设没声明枢纽都算不是。
    pub fn is_declared_hub(&self, id: &str, team: &str) -> bool {
        let Some(slot) = self.get(id) else {
            return false;
        };
        let Some(page) = slot.parent_page.lock().unwrap().clone() else {
            return false;
        };
        let Some(presets) =
            page.get::<crate::agent::presets::AgentPresets>(crate::names::AGENT_PRESETS)
        else {
            return false;
        };
        let preset = presets.current();
        preset
            .teams
            .as_deref()
            .unwrap_or_default()
            .iter()
            .any(|t| t.name == team && t.hub.as_deref() == Some(slot.subagent_type.as_str()))
    }

    /// 在派 `id` 的那一页记一条兄弟互发（`from` → `id`）。
    pub fn note_sibling_message(&self, from: &str, to: &str, text: &str) {
        // 两边同一个父级，先看发件人的：它正在跑、发着话，父页早挂上了；收件人可能
        // 刚派出来、runner 还没走到挂父页那一步。
        let page_of = |id: &str| {
            self.get(id)
                .and_then(|s| s.parent_page.lock().unwrap().clone())
        };
        let page = page_of(from)
            .or_else(|| page_of(to))
            .and_then(|ctx| ctx.get::<Sessions>(crate::names::SESSIONS));
        if let Some(page) = page {
            page.append(dock_base::types::agent_message_notice(from, to, text));
        }
    }

    pub fn cap_base(&self, id: &str) -> Option<CapabilityMode> {
        self.get(id).and_then(|s| *s.cap_base.lock().unwrap())
    }

    /// 记一条组内互发。父级没插话以来已经满 [`TEAM_HOP_LIMIT`] 条就拒（不记）。
    pub fn take_team_hop(&self, parent: &str, team: &str) -> Result<u32, String> {
        let mut book = self.teams.lock().unwrap();
        let n = book
            .hops
            .entry((parent.to_string(), team.to_string()))
            .or_default();
        if *n >= TEAM_HOP_LIMIT {
            return Err(format!(
                "组「{team}」在父级没插话的情况下已经互发了 {TEAM_HOP_LIMIT} 条；先把结论用 send_message 回报给 {parent}，等它接着安排"
            ));
        }
        *n += 1;
        Ok(*n)
    }

    /// 父级插话了（给组员发了话）：这一组的互发重新计数。
    pub fn reset_team_hops(&self, parent: &str, team: &str) {
        self.teams
            .lock()
            .unwrap()
            .hops
            .remove(&(parent.to_string(), team.to_string()));
    }

    /// 兄弟现在能不能叫醒 `parent` 名下闲着的组员。Stop 之后关上，父级下一次开一轮
    /// （[`Self::reopen_team_wakes`]）才放开——不然 Stop 之后还在收尾的组员一句话
    /// 就把用户叫停的活又叫起来了。
    pub fn team_wakes_open(&self, parent: &str) -> bool {
        !self.teams.lock().unwrap().closed.contains(parent)
    }

    /// Stop / 换会话：关上兄弟叫醒，清掉 `parent` 名下各组的计数和收着没送的兄弟消息。
    pub(super) fn close_team_wakes(&self, parent: &str) {
        {
            let mut book = self.teams.lock().unwrap();
            book.closed.insert(parent.to_string());
            book.hops.retain(|(p, _), _| p != parent);
        }
        for slot in self.inner.lock().unwrap().values() {
            if slot.parent == parent {
                slot.held.lock().unwrap().clear();
            }
        }
    }

    /// `parent` 开了新的一轮：兄弟又可以叫醒闲着的组员了。`None` = 所有会话。
    /// 用户开了新的一轮，互发计数也从头算。
    pub fn reopen_team_wakes(&self, parent: Option<&str>) {
        let mut book = self.teams.lock().unwrap();
        match parent {
            Some(p) => {
                book.closed.remove(p);
                book.hops.retain(|(owner, _), _| owner != p);
            }
            None => {
                book.closed.clear();
                book.hops.clear();
            }
        }
    }

    /// 子代理发给父级的消息（`send_message` 子→父方向）的落点。
    ///
    /// workflow 的孩子**不进父信箱**：run 还在跑时把中间结论推给主线程，主线程
    /// 就会在半份结果上开一轮。它们攒进 run 自己的队列，由 workflow host 取走
    /// 折进快照和滚动区 `Notice`。
    pub fn push_report(&self, from: &str, output: &str) {
        // 跟着旧会话脱离了：这一页现在是别的会话，不收它的话。
        if self.is_detached(from) {
            return;
        }
        let owner = self.get(from).map(|slot| {
            slot.reported_this_turn.store(true, Ordering::Relaxed);
            slot.owner.clone()
        });
        if let Some(run_id) = owner.as_ref().and_then(|o| o.workflow_run_id()) {
            self.workflow_inbox
                .lock()
                .unwrap()
                .entry(run_id.to_string())
                .or_default()
                .push(WorkflowReport {
                    agent_id: from.to_string(),
                    output: output.to_string(),
                });
            return;
        }
        let parent = self.parent_of(from);
        self.enqueue_from(
            self.get(from).as_deref(),
            &parent,
            ParentNotice::Report {
                from: from.to_string(),
                output: output.to_string(),
            },
            true,
        );
    }

    /// 取走某次 run 攒下的子代理上报。
    pub fn take_workflow_reports(&self, run_id: &str) -> Vec<WorkflowReport> {
        self.workflow_inbox
            .lock()
            .unwrap()
            .remove(run_id)
            .unwrap_or_default()
    }

    /// 一次 run 收尾：**整条 run 唯一**一条进父信箱的通知，收件人是跑这个 run 的会话。
    #[allow(clippy::too_many_arguments)] // 一条通知的字段，拆结构体只是搬家
    pub fn push_workflow_done(
        &self,
        parent: &str,
        name: String,
        status: String,
        elapsed_ms: u64,
        summary: String,
        reports: Vec<WorkflowReport>,
        dropped_reports: usize,
    ) {
        self.enqueue(
            parent,
            ParentNotice::WorkflowDone {
                name,
                status,
                elapsed_ms,
                summary,
                reports,
                dropped_reports,
            },
            true,
        );
    }

    pub fn reset_reported(&self, id: &str) {
        if let Some(slot) = self.get(id) {
            slot.reported_this_turn.store(false, Ordering::Relaxed);
        }
    }

    /// Mailbox children that end a turn without messaging the parent still reach it.
    ///
    /// One notice per finished turn: the child is idle and continuable, plus
    /// its turn text when it did not message the parent (the parent cannot see assistant
    /// text otherwise). Callers that already delivered the result inline
    /// ([`Self::consume_completion`]) drop it again.
    ///
    /// 这一轮已经回报过、没失败也没被取消时，通知**不叫醒**父级（#166）：结果已经随
    /// 回报送到、父级也为它开过一轮，再叫醒只会让它空说一句「已收到」。通知照样留着，
    /// 父级下一次采样带上，它照样知道孩子闲下来了。没回报（通知带着回合正文，是父级
    /// 拿到结果的唯一途径）、回报后失败或被取消（父级该知道）的照旧叫醒。
    pub fn push_turn_end(&self, id: &str, output: Option<String>, cancelled: bool) {
        let Some(slot) = self.get(id) else {
            return;
        };
        if slot.detached.load(Ordering::Relaxed) {
            return;
        }
        let notice = ParentNotice::TurnEnd {
            id: id.to_string(),
            subagent_type: slot.subagent_type.clone(),
            description: slot.description.clone(),
            duration_ms: slot.turn_started_at.lock().unwrap().elapsed().as_millis() as u64,
            cancelled,
            output,
        };
        // 用户自己开的一轮（界面上跟子代理聊）：结果照样送达，但不替用户叫醒父级。
        // 组员不走「回报过就不叫醒」：组里互相等着时谁都不会再找父级，不叫醒的话整组
        // 闲下来、父级也不醒，会话就静默挂住了。
        let in_team = slot.team.lock().unwrap().is_some();
        let quiet = slot.user_turn.load(Ordering::Relaxed)
            || (!in_team
                && slot.reported_this_turn.load(Ordering::Relaxed)
                && !cancelled
                && !slot.failed.load(Ordering::Relaxed));
        let parent = slot.parent.clone();
        self.enqueue_from(Some(&slot), &parent, notice, !quiet);
    }

    /// 后台任务 `job_id` 跑完的通知，进起它的那一页 `page` 的信箱；`wakes` 才叫醒那一页。
    pub fn push_job_done(&self, page: &str, job_id: &str, text: String, wakes: bool) {
        let notice = ParentNotice::JobDone {
            job_id: job_id.to_string(),
            text,
        };
        self.enqueue(page, notice, wakes);
    }

    /// `monitor` 的一批事件。`wakes` 才叫醒那一页。
    pub fn push_job_event(&self, page: &str, text: String, wakes: bool) {
        self.enqueue(page, ParentNotice::JobEvent { text }, wakes);
    }

    /// 插件送来的话（`host.followup`）。`wakes` 才叫醒那一页。
    pub fn push_plugin_notice(&self, page: &str, plugin: &str, text: String, wakes: bool) {
        let notice = ParentNotice::Plugin {
            plugin: plugin.to_string(),
            text,
        };
        self.enqueue(page, notice, wakes);
    }

    /// 会话 `session` 眼下哪一页都没显示：替它收着 `job_id` 的跑完通知。
    pub fn hold_job_done(&self, session: &str, job_id: &str, text: String) {
        self.held_jobs
            .lock()
            .unwrap()
            .entry(session.to_string())
            .or_default()
            .push((job_id.to_string(), text));
    }

    /// 会话 `session` 回到了 `page`：把替它收着的跑完通知送进这一页的信箱。不叫醒：
    /// 用户刚把这段会话翻出来，下一次采样带上就行。回送进去的条数。
    pub fn release_held_jobs(&self, session: &str, page: &str) -> usize {
        let held = self
            .held_jobs
            .lock()
            .unwrap()
            .remove(session)
            .unwrap_or_default();
        let n = held.len();
        for (job_id, text) in held {
            self.push_job_done(page, &job_id, text, false);
        }
        n
    }

    /// 撤掉还没送到的 `job_id` 跑完通知：模型已经交代过它（见 `Jobs::mark_reported`）。
    pub fn retract_job_done(&self, job_id: &str) {
        for held in self.held_jobs.lock().unwrap().values_mut() {
            held.retain(|(id, _)| id != job_id);
        }
        self.inbox.lock().unwrap().notices.retain(
            |q| !matches!(&q.notice, ParentNotice::JobDone { job_id: queued, .. } if queued == job_id),
        );
    }

    /// 孩子 `from` 发给 `parent` 的一条：同 [`Self::enqueue`]，但拿着信箱锁再认一次
    /// 「脱离了没有」。[`Self::detach_children_of`] 先打标、再拿信箱锁清掉它们的通知；这里
    /// 前面那次检查之后、入箱之前正好换了会话的话，要么入箱在清理之前（被清掉），要么在
    /// 之后（这里看得到标记，不入箱）。两把锁不同时拿，不会互锁。
    fn enqueue_from(
        &self,
        from: Option<&ChildSlot>,
        parent: &str,
        notice: ParentNotice,
        wakes: bool,
    ) {
        {
            let mut inbox = self.inbox.lock().unwrap();
            if from.is_some_and(|slot| slot.detached.load(Ordering::Relaxed)) {
                return;
            }
            inbox.notices.push_back(Queued {
                to: parent.to_string(),
                notice,
                wakes,
            });
        }
        if wakes {
            self.notify_parent(parent);
        }
    }

    /// 放进 `parent` 的信箱；`wakes` 才叫醒它。
    fn enqueue(&self, parent: &str, notice: ParentNotice, wakes: bool) {
        self.inbox.lock().unwrap().notices.push_back(Queued {
            to: parent.to_string(),
            notice,
            wakes,
        });
        if wakes {
            self.notify_parent(parent);
        }
    }

    /// Drop the queued turn-end notice for `id`: the caller already has the
    /// result (inline foreground spawn).
    pub fn consume_completion(&self, id: &str) {
        self.inbox.lock().unwrap().notices.retain(
            |q| !matches!(&q.notice, ParentNotice::TurnEnd { id: queued, .. } if queued == id),
        );
    }

    /// 取走会话 `parent` 的全部通知（按到达顺序，叫不叫醒的都取），别的会话的留着。
    pub fn drain_notices(&self, parent: &str) -> Vec<ParentNotice> {
        let mut inbox = self.inbox.lock().unwrap();
        let (mine, rest): (VecDeque<_>, VecDeque<_>) =
            inbox.notices.drain(..).partition(|q| q.to == parent);
        inbox.notices = rest;
        mine.into_iter().map(|q| q.notice).collect()
    }

    /// Dock 退出前：所有还挂着隔离工作树的孩子（闲着的、在跑的）一起收尾——没改动或已合回的删掉，
    /// 还有没合的改动提交进它的分支留着。不然退出后这些树就一直留在 `$DOCK_HOME/worktrees/` 下。
    /// 回留下来的分支。
    pub fn settle_all_isolated(&self) -> Vec<String> {
        let trees: Vec<(String, dock_sandbox::space::Isolated)> = self
            .inner
            .lock()
            .unwrap()
            .iter()
            .filter_map(|(id, slot)| {
                slot.isolated
                    .lock()
                    .unwrap()
                    .take()
                    .map(|iso| (id.clone(), iso))
            })
            .collect();
        let mut kept = Vec::new();
        for (id, iso) in trees {
            match dock_sandbox::space::settle_isolated(&iso) {
                Ok(s) if !s.removed => kept.push(s.branch),
                Ok(_) => {}
                Err(e) => {
                    tracing::warn!(target: "dock::task", agent = %id, "退出时收工作树失败：{e}")
                }
            }
        }
        kept
    }

    /// Dispose children that have been idle and unaddressed for longer than
    /// `ttl`. Their slot and transcript survive, so `resume_from` keeps
    /// working.
    pub fn sweep_idle(&self, ttl: Duration) -> Vec<String> {
        let mut swept = Vec::new();
        for (id, slot) in self.inner.lock().unwrap().iter() {
            if slot.life() != SubagentLife::Idle || slot.disposed() {
                continue;
            }
            // 常驻角色不等 TTL：观察者要整场会话保持可继续。
            if slot.keep_alive.load(Ordering::Relaxed) {
                continue;
            }
            let parked = *slot.parked_at.lock().unwrap();
            if parked.is_none_or(|at| at.elapsed() < ttl) {
                continue;
            }
            if slot.queued.lock().unwrap().is_empty() && slot.urgent.lock().unwrap().is_none() {
                swept.push(id.clone());
            }
        }
        for id in &swept {
            let output = self
                .get(id)
                .map(|s| s.output.lock().unwrap().clone())
                .unwrap_or_default();
            self.dispose(id, output, false);
        }
        swept
    }

    /// Wake the actor of session `parent`. `notify_one` stores a permit so a
    /// notice pushed in the window between the actor's `has_parent_notices`
    /// check and its `notified()` registration is not lost.
    fn notify_parent(&self, parent: &str) {
        let wake = self.parent_wake(parent);
        wake.notify_waiters();
        wake.notify_one();
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum InterruptOutcome {
    Requested,
    Settled,
    Missing,
}

fn notify_inbox(slot: &ChildSlot) {
    slot.wake.notify_waiters();
    // `notify_waiters` does not store a permit. `notify_one` covers the
    // window where `wait_next` has not registered yet.
    slot.wake.notify_one();
}

/// 这条通知是哪个孩子发的（回报 / 回合结束）；后台任务、插件、workflow 收尾不算。
pub(super) fn notice_child(notice: &ParentNotice) -> Option<&str> {
    match notice {
        ParentNotice::Report { from, .. } => Some(from),
        ParentNotice::TurnEnd { id, .. } => Some(id),
        _ => None,
    }
}

pub(super) fn snap(id: &str, s: &ChildSlot) -> SubagentSnap {
    let life = s.life();
    SubagentSnap {
        id: id.into(),
        description: s.description.clone(),
        subagent_type: s.subagent_type.clone(),
        done: life == SubagentLife::Done,
        idle: life == SubagentLife::Idle,
        cancelled: s.cancelled.load(Ordering::Relaxed),
        output: s.output.lock().unwrap().clone(),
        started_at: *s.started_at.lock().unwrap(),
        parent: s.parent.clone(),
        tool_call_id: s.tool_call_id.lock().unwrap().clone(),
        failed: s.failed.load(Ordering::Relaxed),
        settled_at: *s.settled_at.lock().unwrap(),
        started_wall: *s.started_wall.lock().unwrap(),
        context: *s.context.lock().unwrap(),
        model: s.model.lock().unwrap().clone(),
        effort: s.effort.lock().unwrap().clone(),
        lineage: s.lineage.lock().unwrap().clone(),
        merges: s.merges.lock().unwrap().clone(),
        promoted_to: s.promoted_to.lock().unwrap().clone(),
    }
}

/// [`ChildStore::take_settled`] 拿走的、已经收掉的子代理。
pub struct SettledChild {
    pub description: String,
    pub subagent_type: String,
    pub workflow: bool,
    pub events: Vec<LogEvent>,
    pub times: Vec<std::time::SystemTime>,
    pub started_wall: std::time::SystemTime,
    pub tool_call_id: Option<String>,
    pub lineage: Option<crate::session::lineage::Lineage>,
    pub merges: Vec<crate::session::lineage::Merge>,
}

/// 落盘抬头里的回报最多这么多字（完整对话在 `chat_history.jsonl`）。
const META_OUTPUT_CHARS: usize = 4000;

fn unix_ms(t: std::time::SystemTime) -> u64 {
    t.duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

fn cap_chars(s: &str, max: usize) -> String {
    match s.char_indices().nth(max) {
        Some((at, _)) => format!("{}…", &s[..at]),
        None => s.to_string(),
    }
}
