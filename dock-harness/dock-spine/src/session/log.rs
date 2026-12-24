use std::borrow::Cow;
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Instant, SystemTime};

use cordis::{plugin, Context, Inject, Plugin};
use dock_sandbox::space::Space;

use crate::host::permissions::RunApproval;
use crate::host::settings::AppSettings;
use crate::names::{
    SESSIONS, SESSION_CHILD_EVENT, SESSION_COMPACTION, SESSION_EVENT, SESSION_PAGE_EVENT,
    SESSION_RESET, SESSION_RETRY, SESSION_TOOL_INPUT, SESSION_TOOL_OUTPUT, SESSION_TURN_END,
    SETTINGS,
};
use crate::session::compaction::{
    CompactPhase, CompactProgress, CompactStatus, CompactTrigger, PageCompaction,
};
pub use dock_base::types::{is_main_identity, ROOT_IDENTITY, TAB_IDENTITY_PREFIX};
use dock_base::types::{
    LogEvent, COMMAND_CALL_PREFIX, COMPACT_NOTICE, STEER_REMINDER, TURN_STOPPED_REMINDER,
};
use dock_base::usage::{PromptUsage, TokenUsage as CallUsage, UsageLedger, UsageTotals};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TokenUsage {
    pub prompt: u64,
    pub completion: u64,
    pub window: u64,
    pub official: bool,
}

impl TokenUsage {
    pub fn context_used(self) -> u64 {
        self.prompt.saturating_add(self.completion)
    }
}

/// 上一次主循环采样结束时的上下文锚点（Grok `total_tokens` /
/// `estimate_at_last_response`，Codex `last_token_usage.total_tokens`）。
///
/// 上游报的 input + output 就是下一次请求的起点：这次的输出（含推理）会原样
/// 回放进去。之后追加的工具结果、提醒等按本地估算补上，见
/// [`crate::prompt::context_usage::context_tokens_used`]。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ContextAnchor {
    /// 上游报的这次调用 prompt + completion。
    pub tokens: u64,
    /// 同一时刻模型历史（不含 system / 工具表）的本地估算。
    pub history_estimate: u64,
}

/// 摘要流式计数的事件节流间隔。
const COMPACTION_EMIT_EVERY: std::time::Duration = std::time::Duration::from_millis(250);

/// 同一个工具调用的参数片段最多多久推一段（中间到的拼在一起）。上游按 token 切片，
/// 大参数（`write_file` 的整份文件）一秒能有上百片；每片一条事件会把网关的推送缓冲挤满，
/// 挤掉的是别的事件。第一段马上推（面板要尽早跟过去）。
const TOOL_INPUT_EMIT_EVERY: std::time::Duration = std::time::Duration::from_millis(50);

/// 一个还在写的工具调用：推到第几段、上次什么时候推的、还没推出去的片段。
#[derive(Default)]
struct ToolInputCursor {
    chunk: u32,
    emitted: Option<Instant>,
    held: String,
}

static STEER_SEQ: AtomicU64 = AtomicU64::new(1);

/// 一条还没送达的插话（[`Sessions::push_steer`]）。
#[derive(Clone, Debug)]
pub struct Steer {
    pub id: String,
    pub text: String,
    pub images: Vec<dock_base::types::UserImage>,
}

/// A previous conversation, kept so `/resume` can restore it.
#[derive(Clone, Debug)]
pub struct ArchivedSession {
    pub id: String,
    pub title: String,
    pub events: Vec<LogEvent>,
    pub times: Vec<SystemTime>,
    /// Model-history head after compact. Display `events` stay the full transcript.
    pub compact_prefix: Option<Vec<LogEvent>>,
    /// Display index from which new events are appended onto [`Self::compact_prefix`].
    pub compact_from: usize,
    /// Agent preset id active when archived. `None` on sessions saved before this field.
    pub preset_id: Option<String>,
    /// 落盘时这一页选的模型与推理强度。`None` = 老会话，或那一页没有 `settings`。
    pub sampling: Option<Sampling>,
    /// 会话在哪干活（`meta.json` 的 `sandbox` / `workdir`）。`None` = 就在归档目录里，
    /// 也是老会话的样子。
    pub place: Option<Place>,
    /// 这一页的沙箱开没开（`meta.json` 的 `sandbox_enabled`）。`None` = 老会话，或那一页
    /// 没有 `settings`：恢复时按配置的默认（`[sandbox] enabled`）。
    pub sandbox_enabled: Option<bool>,
    /// 这个会话从哪分出来的（`meta.json` 的 `lineage`）。`None` = 根会话，或老会话。
    pub lineage: Option<crate::session::lineage::Lineage>,
}

/// 一次采样**实际发出去**的请求头：系统提示、工具表，和带了多少条历史（`model_history` 的前几条）。
/// fork 出来的子代理照抄它，请求前缀才和父会话逐字节一致（docs/SUBAGENT-FORK.md 7.2）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RequestHead {
    pub system: String,
    pub tools: Vec<dock_base::types::ToolSpec>,
    pub history: usize,
}

/// 固定请求头：系统提示 + 工具表（fork 出来的子代理一生都用父会话的这一份）。
pub type FixedHead = (String, Vec<dock_base::types::ToolSpec>);

/// fork 的种子：父会话最近一次请求的头，和那次请求带的历史本身。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ForkHead {
    pub system: String,
    pub tools: Vec<dock_base::types::ToolSpec>,
    pub history: Vec<LogEvent>,
}

/// 会话的位置：沙箱工作区，和工作区里的当前目录。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Place {
    pub space: Space,
    pub cwd: PathBuf,
}

/// 一个会话选的模型 + 推理强度（`meta.json` 的 `model` / `effort`）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Sampling {
    /// 模型目录（`config.toml`）里的 id。
    pub model: String,
    /// 推理强度；`"none"` = 思考关着；空 = 这个模型不发强度。
    pub effort: String,
}

/// 分叉用的快照（[`Sessions::fork_snapshot`] 取、[`Sessions::seed_fork`] 种）：显示日志
/// 截到某一轮结束，压缩状态在截断点之前的才带上。值传递，分叉之后两边各写各的。
#[derive(Clone, Debug)]
pub struct ForkSnapshot {
    pub events: Vec<LogEvent>,
    pub times: Vec<SystemTime>,
    pub compact_prefix: Option<Vec<LogEvent>>,
    pub compact_from: usize,
    /// 截到了日志末尾：后面没有被切掉的轮次（来源还在跑时，这份带着半截的那一轮）。
    pub whole: bool,
    /// 来源会话的标题（用户起过的名字，没起过是 `None`）。
    pub title: Option<String>,
    /// 切在来源的第几条显示事件之后；按第几条用户消息切的（`through_user`）。
    pub cut: usize,
    pub through_user: Option<usize>,
    /// 来源会话自己的来源（算树根用）。
    pub source_lineage: Option<crate::session::lineage::Lineage>,
    /// 新会话的来源：分叉的一方（[`crate::Tabs::fork_session`]）填好再交给 [`Sessions::seed_fork`]。
    pub lineage: Option<crate::session::lineage::Lineage>,
}

/// 这条事件进不进模型上下文。
///
/// [`LogEvent::Notice`] 和 [`LogEvent::TurnEnd`] 是**只给用户看**的：滚动区 / GUI
/// 拿来渲染，但它们既不该占上下文，也不该让模型觉得需要回应。只滤这两类——
/// [`Sessions::model_history`] 是采样看到的全部，漏在这里就等于漏进模型。
/// 一条消息最多带多少张图（合并排队图时的上限）。
const MAX_USER_IMAGES_PER_MESSAGE: usize = 8;

/// 按事件顺序取出每条用户消息带的图：返回的第 N 行对应第 N 条用户消息。
///
/// 采样只读这个侧栏（`model_user_images`），所以恢复会话 / 应用压缩快照时
/// 必须按事件重建 —— 留空行就等于「那些图在下一轮不见了」。
fn user_image_rows(events: &[LogEvent]) -> Vec<Vec<dock_base::types::UserImage>> {
    events
        .iter()
        .filter_map(|e| match e {
            LogEvent::User(msg) => Some(msg.images.clone()),
            _ => None,
        })
        .collect()
}

fn model_visible(event: &LogEvent) -> bool {
    !matches!(event, LogEvent::Notice { .. } | LogEvent::TurnEnd(_))
}

/// 命令结果给模型看最多这么多字；用户那边的卡片是全文。
const COMMAND_RESULT_CHARS: usize = 8_000;

/// 这条事件在模型历史里的样子，`None` = 模型看不到。
///
/// 用户用命令直接跑的工具（[`COMMAND_CALL_PREFIX`]）改写成一条说明：它前面没有模型的
/// `tool_calls`，原样发是一条没人认领的工具结果；替模型补一条调用也不行——开着思考的
/// 上游要求带工具调用的消息附上推理内容，补不出来。只看事件本身，每次改写出来都一样，
/// 不会动已经发出去的前缀。
fn for_model(event: &LogEvent) -> Option<Cow<'_, LogEvent>> {
    match event {
        LogEvent::ToolExecute {
            id,
            name,
            arguments,
            content,
            ..
        } if id.starts_with(COMMAND_CALL_PREFIX) => {
            let mut shown: String = content.chars().take(COMMAND_RESULT_CHARS).collect();
            if shown.len() < content.len() {
                shown.push_str("\n…（后面还有，用户看得到全文）");
            }
            Some(Cow::Owned(LogEvent::SystemReminder(format!(
                "<system-reminder>\n上面这句是用户的命令，已经直接跑了工具 {name}（参数 {arguments}），\
                 不是你调用的，不用再跑一遍。结果：\n{shown}\n</system-reminder>"
            ))))
        }
        _ => model_visible(event).then_some(Cow::Borrowed(event)),
    }
}

fn llm_output_is_empty(out: &dock_base::types::LlmOutput) -> bool {
    out.text.is_empty()
        && out.reasoning.is_empty()
        && out.reasoning_items.is_empty()
        && out.thinking_blocks.is_empty()
        && out.tool_calls.is_empty()
}

/// Session log. DSH `ctx.sessions`; Grok conversation folders on disk after
/// [`Sessions::attach_disk`].
#[derive(Clone)]
pub struct Sessions {
    ctx: Context,
    events: Arc<Mutex<Vec<LogEvent>>>,
    times: Arc<Mutex<Vec<SystemTime>>>,
    archive: Arc<Mutex<Vec<ArchivedSession>>>,
    next_id: Arc<Mutex<u64>>,
    usage: Arc<Mutex<TokenUsage>>,
    ledger: Arc<Mutex<UsageLedger>>,
    pending_call: Arc<Mutex<Option<PendingCall>>>,
    /// `None` = 上游没报过用量，或模型历史刚被整段改写（压缩、换会话、清空），
    /// 旧锚点对不上新历史，此时占用全靠估算，下一次采样再落新锚点。
    context_anchor: Arc<Mutex<Option<ContextAnchor>>>,
    turn_started: Arc<Mutex<Option<Instant>>>,
    pending_images: Arc<Mutex<Vec<dock_base::types::UserImage>>>,
    /// 还没落进历史的图（排队中 / 插话等待送达）：摘要 → 像素。
    /// 客户端要在这段时间显示缩略图，就按摘要来取（`item/image`）。
    unpublished_images: Arc<Mutex<std::collections::HashMap<String, dock_base::types::UserImage>>>,
    user_images: Arc<Mutex<Vec<Vec<dock_base::types::UserImage>>>>,
    /// Set by [`Self::rewind_inflight_user`] so a dying turn cannot append
    /// onto the previous assistant bubble (Grok cancel-rewind fence).
    rewound: Arc<AtomicBool>,
    /// 最近一次撤回撤掉的只是一条插话：它并进的那一轮还在记录里，
    /// [`Self::end_turn`] 要照常给那一轮收尾（栅栏只拦被撤插话的残余输出）。
    steer_rewound: Arc<AtomicBool>,
    /// 这次采样的正文不进记录（[`Self::mute_llm_text`]）：回合末的 todo 记账步。
    /// 那一步只该留下 `todo_write`，模型顺嘴的「好的」不是给用户的第二条回复，
    /// 也不该进下一轮的 `model_history()`。
    llm_text_muted: Arc<AtomicBool>,
    /// Bumped on every log mutation so the TUI can invalidate layout caches
    /// without cloning the event vector.
    events_rev: Arc<AtomicU64>,
    /// Child isolates skip `session/event` so the parent TUI is not flooded.
    emit: bool,
    /// Stable id for dynamic Cordis ownership (DSH `plugin.sessionId`).
    identity: Arc<str>,
    /// Set after auto-compact fails or stays over the threshold until the
    /// next real user turn (Grok `auto_compact_suppressed`). Manual compact
    /// ignores this.
    auto_compact_suppressed: Arc<AtomicBool>,
    compacting: Arc<AtomicBool>,
    /// 当前（或最近一次）压缩的进展，见 [`Self::compaction`]。
    compaction: Arc<Mutex<Option<CompactProgress>>>,
    /// 上一次发 [`SESSION_COMPACTION`] 的时刻：摘要流式计数按它节流。
    compaction_emitted: Arc<Mutex<Option<Instant>>>,
    /// 这一次采样里每个工具调用推参数片段的进度（[`SESSION_TOOL_INPUT`]，按
    /// [`TOOL_INPUT_EMIT_EVERY`] 节流）。每次采样开始清空。
    tool_input: Arc<Mutex<std::collections::HashMap<String, ToolInputCursor>>>,
    /// Optional live-thread title (gateway `thread/rename` / `thread/start`).
    /// Empty means derive from the first user message, same as `/resume`.
    display_title: Arc<Mutex<Option<String>>>,
    /// User follow-up prompts waiting in the session actor (not GoalSummary).
    queued_followups: Arc<AtomicUsize>,
    /// 插话收件箱：一轮进行中送来的用户消息，循环在下一个步骤边界取走
    /// （[`Self::take_steers`]），落成 [`STEER_REMINDER`] + `User`。
    steers: Arc<Mutex<VecDeque<Steer>>>,
    /// 侧边聊天写进来、还没落进日志的笔记（这一页在跑时先放这，下一个步骤边界
    /// 或这一轮收尾后落，见 [`Self::push_side_note`]）。
    side_notes: Arc<Mutex<Vec<String>>>,
    /// One-shot wire addons paired with a specific next user bubble
    /// (display `/loop …` vs `loop_schedule_instruction`, or a scheduled-fire
    /// reminder). Hidden from the pager as [`LogEvent::SystemReminder`].
    pending_user_addons: Arc<Mutex<VecDeque<(String, String)>>>,
    /// 同 `pending_user_addons` 的配法：哪条提问开始跑时，这一轮按什么批（定时任务）。
    pending_run_approvals: Arc<Mutex<VecDeque<(String, RunApproval)>>>,
    /// 这一页正在跑的这一轮按什么批；`None` = 跟这一页的档位走。每条用户消息进来
    /// 时重新定：是挂过的那条就生效，否则（人发的、插话）撤掉。
    run_approval: Arc<Mutex<Option<RunApproval>>>,
    /// When set, archive / live snapshots write Grok-style folders under
    /// `$DOCK_HOME/sessions/<cwd-key>/`. Isolated child logs stay memory-only.
    /// 子代理的落盘目录（`<父会话>/subagents/<id>/`）：设了就把这份日志写到那里，
    /// 不写会话抬头、不进搜索索引。见 [`Self::attach_child_dir`]。
    child_dir: Arc<Mutex<Option<PathBuf>>>,
    disk_cwd: Arc<Mutex<Option<PathBuf>>>,
    /// 这一页（或子代理）的工作目录。`None` = 跟随进程 cwd，也就是 TUI 单页的
    /// 现状；钉住之后，工具、系统提示、子进程都按它走，进程 cwd 再变也不影响。
    /// 读取走 [`crate::session::cwd::session_cwd`]，不要直接读这个字段。
    workspace_cwd: Arc<Mutex<Option<PathBuf>>>,
    /// 这一页的沙箱工作区（cwd 在它里面移动）。`None` = 原地、跟着 cwd 走（子代理、
    /// 测试里的裸会话）；挂盘（[`Self::attach_disk`]）、`/cd`、开页时定下来。
    space: Arc<Mutex<Option<Space>>>,
    live_id: Arc<Mutex<String>>,
    /// Preset id stamped into `meta.json` on save / archive. Updated by the TUI.
    live_preset_id: Arc<Mutex<Option<String>>>,
    /// 这个会话的来源（docs/SUBAGENT-FORK.md 第 4 节）。`None` = 根会话。
    lineage: Arc<Mutex<Option<crate::session::lineage::Lineage>>>,
    /// 最近一次采样实际发出的请求头（fork 的种子）。
    last_head: Arc<Mutex<Option<RequestHead>>>,
    /// fork 出来的子代理一生都用这份系统提示和工具表（父会话的），不自己拼：前缀不动，缓存才中。
    fixed_head: Arc<Mutex<Option<FixedHead>>>,
    /// 历史前缀是抄来的（fork）：前导提醒不再往首条用户消息之前插，只追加在尾部。
    prefix_locked: Arc<AtomicBool>,
    /// 这段会话当前按哪个预设在跑（请求头拼出来时的，或之后叠加上去的）。中途换预设时
    /// 不重拼请求头，追加一段叠加说明（docs/SUBAGENT-FORK.md 2.1）；压缩时清掉、并回系统提示。
    active_preset: Arc<Mutex<Option<String>>>,
    /// Compacted prefix sent to the sampler. `None` = display log is the model history.
    compact_prefix: Arc<Mutex<Option<Vec<LogEvent>>>>,
    compact_from: Arc<Mutex<usize>>,
    compact_images: Arc<Mutex<Vec<Vec<dock_base::types::UserImage>>>>,
    /// Successful compact cycles (for flush-once-per-cycle gating).
    compaction_count: Arc<AtomicU64>,
    /// Compaction cycle when memory was last flushed.
    last_flush_compaction: Arc<AtomicU64>,
    /// Last accepted flush markdown (for delta flushes).
    last_flush_content: Arc<Mutex<Option<String>>>,
    /// User-facing page that owns a child log (`main` / `main#N`).
    /// Main and tab sessions leave this empty and report their own identity.
    page_home: Arc<Mutex<Option<String>>>,
    /// 最近一次 LLM 采样的传输与延迟遥测（仅内存快照，不落盘）。
    sample_telemetry: Arc<Mutex<Option<dock_base::llm_error::SampleTelemetry>>>,
    /// 当前正在进行的采样重试 / 恢复状态提示（仅内存状态，不落盘）。
    retry_status: Arc<Mutex<Option<String>>>,
    /// 最近一次采样走订阅通道用的账号 `(provider, 账号 id)`（仅内存）。
    sample_account: Arc<Mutex<Option<(String, String)>>>,
}

/// Official SSE usage held until [`Sessions::finish_llm`] so one sample is
/// one ledger row even if the stream repeats the usage object.
struct PendingCall {
    usage: CallUsage,
    model: String,
    cost_usd_ticks: Option<i64>,
}

/// 按 `[model.<id>.pricing]` 估一次调用的费用。`None` = 没配单价。
///
/// 这里认的是**发给上游的 slug**（`pending.model`），不是目录 id：两个目录条目
/// 可以指向同一个上游模型，价是上游模型的属性。找不到 slug 时退回按目录 id 匹配，
/// 那是 `api_model` 省略时的常态。
fn estimated_cost_ticks(wire_model: &str, usage: &dock_base::usage::TokenUsage) -> Option<i64> {
    let catalog = dock_base::config::load_catalog();
    let pricing = catalog
        .iter()
        .find(|m| m.wire_model() == wire_model)
        .or_else(|| catalog.iter().find(|m| m.id == wire_model))
        .and_then(|m| m.pricing)?;
    let uncached = usage
        .prompt_tokens
        .saturating_sub(usage.cached_prompt_tokens)
        .saturating_sub(usage.cache_creation_prompt_tokens);
    Some(pricing.cost_ticks(
        uncached,
        usage.cached_prompt_tokens,
        usage.cache_creation_prompt_tokens,
        usage.completion_tokens,
    ))
}

pub use dock_base::types::TurnEndStatus;

/// [`SESSION_TURN_END`] 的载荷：哪一页的一轮结束了、怎么结束的。
#[derive(Clone, Debug)]
pub struct PageTurnEnd {
    pub page: Arc<str>,
    pub status: TurnEndStatus,
}

/// [`SESSION_RETRY`] 的载荷：哪一页的 LLM 采样进入重试或故障切换阶段（`None` = 已恢复或结束）。
#[derive(Clone, Debug)]
pub struct PageRetry {
    pub page: Arc<str>,
    pub status: Option<String>,
}

/// [`SESSION_PAGE_EVENT`] 的载荷：哪一页（`main` / `main#N`）发了哪条事件。
#[derive(Clone, Debug)]
pub struct PageLogEvent {
    pub page: Arc<str>,
    pub event: Arc<LogEvent>,
    /// [`Sessions::insert_preamble`] 把它放在了首条用户消息**之前**：插到已有的首条
    /// 用户消息前面（日志里的位置比它到达的时刻早），或者日志里还没有用户消息、
    /// 它排在将来那条之前。其余事件都是追加在尾部的，为 `false`。投影据此标
    /// `item/system_reminder.placement`，界面才能按模型实际看到的顺序排。
    pub preamble: bool,
}

/// [`SESSION_TOOL_INPUT`] 的载荷：哪一页的哪次工具调用的参数又流进来一段。
///
/// 只推不记（不进日志、不落盘）：模型还在写参数时给界面实时看的。收尾时
/// [`LogEvent::LlmStream`] 里的 `tool_calls` 才算数——`llm/stream` 可能改写、
/// 采样也可能中途失败，所以这里推过的调用不一定真的会开始。
#[derive(Clone, Debug)]
pub struct PageToolInput {
    pub page: Arc<str>,
    /// 工具调用 id：和随后开始的那次调用相同（除非 `llm/stream` 改写了它）。
    pub call_id: String,
    pub name: String,
    /// 这次调用的第几段（从 0 起）。中途接入的接收方据此认出前面漏了，别拿残缺的
    /// 后半截去拼。
    pub chunk: u32,
    /// 原样的 JSON 片段：按 `chunk` 依次拼起来是参数的一个前缀。
    pub delta: String,
}

/// [`SESSION_TOOL_OUTPUT`] 的载荷：哪一页的哪次工具调用（现在只有前台 `bash`）又产出了
/// 一段输出。只推不记：给界面在命令跑着时看的，结果以工具返回的为准。
#[derive(Clone, Debug)]
pub struct PageToolOutput {
    pub page: Arc<str>,
    pub call_id: String,
    pub name: String,
    /// 这次调用的第几段（从 0 起）。
    pub chunk: u32,
    /// 原样的输出（stdout / stderr 按到达顺序混在一起，带 ANSI 转义）。
    pub delta: String,
    /// 上一段和这一段之间丢掉的字节数：命令刷屏、一次攒得太多时只留结尾。
    pub skipped: u64,
}

/// [`SESSION_CHILD_EVENT`] 的载荷：哪个子代理（`child` 是它的 agent id）的会话
/// 发了哪条事件。
#[derive(Clone, Debug)]
pub struct ChildLogEvent {
    pub child: Arc<str>,
    pub event: Arc<LogEvent>,
}

/// [`crate::LLM_FINISHED`] 的载荷：哪一页（或哪个子代理）刚收尾的一次采样——最终的
/// 输出（`llm/stream` 改写之后的）、上游报的用量和费用。流式 delta 不发这个；一次
/// 采样只发一次。插件做成本 / 缓存命中统计、复盘每一步，读这一份。
#[derive(Clone, Debug)]
pub struct LlmFinished {
    pub identity: Arc<str>,
    pub main: bool,
    pub output: Arc<dock_base::types::LlmOutput>,
    /// 发给上游的模型 slug；上游没报用量时为空。
    pub model: String,
    /// 上游没报用量时为 `None`。
    pub usage: Option<CallUsage>,
    /// 这一轮开始到这次采样收尾的毫秒数。
    pub elapsed_ms: Option<u64>,
    /// 上游报的或按单价估的费用（USD ticks，1e10 = 1 美元）。
    pub cost_usd_ticks: Option<i64>,
}

/// 正在流的那一格（[`Sessions::begin_llm`] 放下的 [`LogEvent::LlmStream`]）的下标。
///
/// 流到一半时，别的来源可能已经往这一页追加了只给人看的 [`LogEvent::Notice`]（工作流
/// 的上报卡、收尾卡都是异步来的）。以前只认「最后一条」，于是这一次采样的正文和工具
/// 调用一个都写不进去：工具照样跑了，结果却成了没有调用的孤儿，下一轮回放时被丢掉，
/// 模型既不记得自己调过、也看不到结果。Notice 不进模型历史，跳过去找；中间夹了
/// 别的事件（工具结果、用户消息）说明这一格早就收尾了，不认。
fn inflight_llm_index(events: &[LogEvent]) -> Option<usize> {
    let at = events
        .iter()
        .rposition(|e| !matches!(e, LogEvent::Notice { .. }))?;
    matches!(events[at], LogEvent::LlmStream(_)).then_some(at)
}

impl Sessions {
    pub fn new(ctx: Context) -> Self {
        Self::with_identity(ctx, ROOT_IDENTITY, true)
    }

    /// 第 `index` 个分页的会话（`index >= 2`；第一页就是 [`Self::new`]）。
    /// 与主会话同级：照发 TUI 事件、系统提示照给目录，只是换一个身份。
    pub fn tab(ctx: Context, index: usize) -> Self {
        Self::with_identity(ctx, format!("{TAB_IDENTITY_PREFIX}{index}"), true)
    }

    /// The user-facing page (`main` / `main#N`) this context belongs to.
    pub fn page_of(ctx: &Context) -> Option<String> {
        ctx.get::<Sessions>(SESSIONS).and_then(|s| s.ui_page())
    }

    /// True after [`Self::attach_disk`]. Those sessions persist; tab plans must
    /// not be deleted out from under them.
    pub fn on_disk(&self) -> bool {
        self.disk_cwd.lock().unwrap().is_some()
    }

    /// 用户面的会话（根会话或分页），不是子代理。
    pub fn is_main(&self) -> bool {
        is_main_identity(&self.identity)
    }

    /// 这份会话挂在哪个 ctx 上（子代理是它自己隔离的那个）。只给测试看服务的去留。
    #[cfg(test)]
    pub(crate) fn ctx_for_tests(&self) -> Context {
        self.ctx.clone()
    }

    /// Nested subagent log: same API, no TUI events.
    pub fn isolated(ctx: Context) -> Self {
        Self::isolated_as(ctx, format!("child-{}", uuid::Uuid::now_v7().as_simple()))
    }

    pub fn isolated_as(ctx: Context, identity: impl Into<String>) -> Self {
        Self::with_identity(ctx, identity, false)
    }

    fn with_identity(ctx: Context, identity: impl Into<String>, emit: bool) -> Self {
        Self {
            ctx,
            events: Arc::new(Mutex::new(Vec::new())),
            times: Arc::new(Mutex::new(Vec::new())),
            archive: Arc::new(Mutex::new(Vec::new())),
            next_id: Arc::new(Mutex::new(1)),
            // 窗口从 **0（未知）** 起步，不预先塞一个 128_000。
            //
            // `context_usage::window_size` 把任何非零的会话窗口当权威值，直接
            // 返回、不再查目录；而真正的窗口要到第一次组请求时才由
            // `http::…` 的 `set_window` 写进来。于是冷启动那一段顶栏显示的是
            // 种子值 128K，聊一句之后才跳成 config 里配的 1M——看起来像是窗口
            // 自己变了。`project_instructions` / `workflow` / `skills` 早就写成
            // `filter(|w| *w > 0).or_else(查目录)`，本来就把 0 当"还不知道"；
            // 是这颗种子把那套兜底全废掉了。
            //
            // 0 对下游是安全的：`set_window` 只接受 `> 0`，
            // `compact::exceeds_threshold` 对 window == 0 直接返回 false。
            usage: Arc::new(Mutex::new(TokenUsage::default())),
            ledger: Arc::new(Mutex::new(UsageLedger::default())),
            pending_call: Arc::new(Mutex::new(None)),
            context_anchor: Arc::new(Mutex::new(None)),
            turn_started: Arc::new(Mutex::new(None)),
            pending_images: Arc::new(Mutex::new(Vec::new())),
            unpublished_images: Arc::new(Mutex::new(std::collections::HashMap::new())),
            user_images: Arc::new(Mutex::new(Vec::new())),
            rewound: Arc::new(AtomicBool::new(false)),
            steer_rewound: Arc::new(AtomicBool::new(false)),
            llm_text_muted: Arc::new(AtomicBool::new(false)),
            events_rev: Arc::new(AtomicU64::new(0)),
            emit,
            identity: Arc::from(identity.into()),
            auto_compact_suppressed: Arc::new(AtomicBool::new(false)),
            compacting: Arc::new(AtomicBool::new(false)),
            compaction: Arc::new(Mutex::new(None)),
            compaction_emitted: Arc::new(Mutex::new(None)),
            tool_input: Arc::new(Mutex::new(std::collections::HashMap::new())),
            display_title: Arc::new(Mutex::new(None)),
            queued_followups: Arc::new(AtomicUsize::new(0)),
            steers: Arc::new(Mutex::new(VecDeque::new())),
            side_notes: Arc::new(Mutex::new(Vec::new())),
            pending_user_addons: Arc::new(Mutex::new(VecDeque::new())),
            pending_run_approvals: Arc::new(Mutex::new(VecDeque::new())),
            run_approval: Arc::new(Mutex::new(None)),
            disk_cwd: Arc::new(Mutex::new(None)),
            child_dir: Arc::new(Mutex::new(None)),
            workspace_cwd: Arc::new(Mutex::new(None)),
            space: Arc::new(Mutex::new(None)),
            live_id: Arc::new(Mutex::new(String::new())),
            live_preset_id: Arc::new(Mutex::new(None)),
            lineage: Arc::new(Mutex::new(None)),
            last_head: Arc::new(Mutex::new(None)),
            fixed_head: Arc::new(Mutex::new(None)),
            prefix_locked: Arc::new(AtomicBool::new(false)),
            active_preset: Arc::new(Mutex::new(None)),
            compact_prefix: Arc::new(Mutex::new(None)),
            compact_from: Arc::new(Mutex::new(0)),
            compact_images: Arc::new(Mutex::new(Vec::new())),
            compaction_count: Arc::new(AtomicU64::new(0)),
            last_flush_compaction: Arc::new(AtomicU64::new(0)),
            last_flush_content: Arc::new(Mutex::new(None)),
            page_home: Arc::new(Mutex::new(None)),
            sample_telemetry: Arc::new(Mutex::new(None)),
            retry_status: Arc::new(Mutex::new(None)),
            sample_account: Arc::new(Mutex::new(None)),
        }
    }

    /// Page this log should surface prompts on. Tabs are their own page.
    /// A subagent copies the spawning page so its permission prompt opens there.
    pub fn ui_page(&self) -> Option<String> {
        if self.is_main() {
            Some(self.identity().to_string())
        } else {
            self.page_home.lock().unwrap().clone()
        }
    }

    pub fn pin_page_home(&self, page: impl Into<String>) {
        *self.page_home.lock().unwrap() = Some(page.into());
    }

    /// 把这一页的工作目录钉在 `cwd` 上。子代理在起步时继承父会话钉住的值。
    pub fn pin_workspace_cwd(&self, cwd: impl Into<PathBuf>) {
        *self.workspace_cwd.lock().unwrap() = Some(cwd.into());
    }

    /// 钉住的工作目录；`None` 表示跟随进程 cwd。
    pub fn workspace_cwd(&self) -> Option<PathBuf> {
        self.workspace_cwd.lock().unwrap().clone()
    }

    /// 这一页的沙箱工作区。没定过就是 cwd 上的原地工作区。
    pub fn space(&self) -> Space {
        self.space
            .lock()
            .unwrap()
            .clone()
            .unwrap_or_else(|| Space::in_place(self.own_cwd()))
    }

    /// 定过的工作区；`None` = 原地、跟着 cwd 走。子代理、新开的页从这里继承。
    pub fn pinned_space(&self) -> Option<Space> {
        self.space.lock().unwrap().clone()
    }

    /// 把这一页放进工作区 `space`。cwd 由调用方另外钉。
    pub fn pin_space(&self, space: Space) {
        *self.space.lock().unwrap() = Some(space);
    }

    /// 这一页的会话归档在哪个项目名下（`$DOCK_HOME/sessions/<它>/`）。不落盘是 `None`。
    pub fn disk_home(&self) -> Option<PathBuf> {
        self.disk_cwd.lock().unwrap().clone()
    }

    /// 落盘要另记的位置：工作区不是归档目录上的原地工作区，或 cwd 不在工作区根上。
    /// 都是默认的就不记，`meta.json` 和以前一样。
    fn place_snapshot(&self) -> Option<Place> {
        let space = self.space();
        let cwd = self.own_cwd();
        let home = self.disk_home();
        if space.is_in_place() && home.as_deref() == Some(space.home.as_path()) && cwd == space.root
        {
            return None;
        }
        Some(Place { space, cwd })
    }

    /// 恢复会话时回到它记的位置；没记（老会话、默认位置）就回归档目录。工作区已经不在了
    /// （工作树删了）也回归档目录。只对落盘的会话做。
    fn apply_place(&self, place: Option<&Place>) {
        let Some(home) = self.disk_home() else {
            return;
        };
        let (space, cwd) = match place {
            Some(p) if p.space.root.is_dir() => {
                let cwd = if p.cwd.is_dir() {
                    p.cwd.clone()
                } else {
                    p.space.root.clone()
                };
                (p.space.clone(), cwd)
            }
            _ => (Space::in_place(home.clone()), home),
        };
        let moved_home = self.space().home != space.home;
        self.pin_space(space.clone());
        self.pin_workspace_cwd(cwd);
        if moved_home {
            if let Some(presets) = self
                .ctx
                .get::<crate::agent::presets::AgentPresets>(crate::names::AGENT_PRESETS)
            {
                presets.set_workspace_root(&space.home);
            }
        }
    }

    /// Stamp the active agent preset into subsequent `meta.json` writes.
    pub fn set_preset_id(&self, id: Option<String>) {
        *self.live_preset_id.lock().unwrap() = id.filter(|s| !s.trim().is_empty());
    }

    /// Preset stamped on the live session (also set by `/resume` when meta has one).
    pub fn preset_id(&self) -> Option<String> {
        self.live_preset_id.lock().unwrap().clone()
    }

    /// 这一页此刻的模型与推理强度，落盘时盖进 `meta.json`。`settings` 在调用点
    /// live-lookup：子代理、测试里的裸会话没有它，就不记。
    fn sampling_snapshot(&self) -> Option<Sampling> {
        let settings = self.ctx.get::<AppSettings>(SETTINGS)?;
        let model = settings.model();
        if model.trim().is_empty() {
            return None;
        }
        let effort = if settings.thinking() {
            settings.effort()
        } else {
            "none".into()
        };
        Some(Sampling { model, effort })
    }

    /// 工作区 / 当前目录刚换过：马上写进 `meta.json`（见 [`Self::persist_sampling`]）。
    pub fn persist_place(&self) {
        self.persist_live();
    }

    /// 模型 / 推理强度刚改过：马上写进 `meta.json`，不等下一条事件。切完就关掉
    /// 的会话，下次开还是切过的那一份。还没说过话的会话照旧不落盘。
    pub fn persist_sampling(&self) {
        self.persist_live();
    }

    /// 沙箱刚开 / 关：马上写进 `meta.json`（见 [`Self::persist_sampling`]）。
    pub fn persist_sandbox(&self) {
        self.persist_live();
    }

    /// 这一页的沙箱开关，落盘时盖进 `meta.json`。没有 `settings`（子代理、裸会话）不记。
    fn sandbox_snapshot(&self) -> Option<bool> {
        Some(self.ctx.get::<AppSettings>(SETTINGS)?.sandbox())
    }

    /// 恢复会话时把它的沙箱开关切回来：开着沙箱的会话，Dock 重启后接着审计、接着限制，
    /// 不会悄悄变成没沙箱。老会话没记，按配置的默认（和新开的页一样）。
    fn apply_sandbox(&self, enabled: Option<bool>) {
        let Some(settings) = self.ctx.get::<AppSettings>(SETTINGS) else {
            return;
        };
        settings.set_sandbox(
            enabled.unwrap_or_else(|| dock_base::config::load_sandbox_config().enabled),
        );
    }

    /// 把会话记下的模型与推理强度切回这一页。fail-open：模型已经不在目录里就
    /// 留着当前的（换成一个没端点的名字，下一轮就是 404）；强度不在这个模型的
    /// 档位里就用模型默认档。
    fn apply_sampling(&self, sampling: &Sampling) {
        let Some(settings) = self.ctx.get::<AppSettings>(SETTINGS) else {
            return;
        };
        if dock_base::config::lookup_model(&sampling.model).is_none() {
            return;
        }
        settings.set_model(sampling.model.clone());
        match sampling.effort.as_str() {
            "none" => {
                settings.set_thinking(false);
                settings.set_effort("none");
            }
            effort if settings.effort_choices().iter().any(|e| e == effort) => {
                settings.set_thinking(true);
                settings.set_effort(effort);
            }
            _ => {}
        }
    }

    /// `preset_id` field on an archived session, if present.
    ///
    /// Use this (not [`Self::preset_id`] after [`Self::restore`]) when calling
    /// [`crate::session::resume_preset::apply_restored_preset`]: restore leaves
    /// a startup seed alone when meta omitted the field.
    pub fn archived_preset_id(&self, id: &str) -> Option<String> {
        self.archive
            .lock()
            .unwrap()
            .iter()
            .find(|s| s.id == id)
            .and_then(|s| s.preset_id.clone())
    }

    /// 记下这一步实际发出的请求头（`history` = 带了多少条 `model_history`）。
    pub fn remember_head(
        &self,
        system: &str,
        tools: &[dock_base::types::ToolSpec],
        history: usize,
    ) {
        let mut head = self.last_head.lock().unwrap();
        if let Some(h) = head.as_mut() {
            if h.system == system && h.tools == tools {
                h.history = history;
                return;
            }
        }
        *head = Some(RequestHead {
            system: system.to_string(),
            tools: tools.to_vec(),
            history,
        });
    }

    /// 最近一次采样实际发出的请求头。
    pub fn last_head(&self) -> Option<RequestHead> {
        self.last_head.lock().unwrap().clone()
    }

    /// fork 的种子：最近一次请求的头 + 那次请求带的那几条历史。还没采样过、或历史被改短了
    /// （压缩、撤回）回 `None`。
    pub fn fork_head(&self) -> Option<ForkHead> {
        let head = self.last_head()?;
        let history = self.model_history();
        if history.len() < head.history {
            return None;
        }
        Some(ForkHead {
            system: head.system,
            tools: head.tools,
            history: history[..head.history].to_vec(),
        })
    }

    /// 固定请求头：之后每一步都用它，不再拼系统提示和工具表。
    pub fn set_fixed_head(&self, system: String, tools: Vec<dock_base::types::ToolSpec>) {
        *self.fixed_head.lock().unwrap() = Some((system, tools));
    }

    pub fn fixed_head(&self) -> Option<FixedHead> {
        self.fixed_head.lock().unwrap().clone()
    }

    /// 这段会话当前按哪个预设在跑（见字段说明）。
    pub fn active_preset(&self) -> Option<String> {
        self.active_preset.lock().unwrap().clone()
    }

    pub fn set_active_preset(&self, id: Option<String>) {
        *self.active_preset.lock().unwrap() = id;
    }

    /// 历史前缀是抄来的：前导提醒只追加在尾部（见 [`Self::insert_preamble`]）。
    pub fn lock_prefix(&self) {
        self.prefix_locked.store(true, Ordering::Relaxed);
    }

    /// 这个会话的来源；根会话（用户新开的对话）没有。
    pub fn lineage(&self) -> Option<crate::session::lineage::Lineage> {
        self.lineage.lock().unwrap().clone()
    }

    /// 记下来源。来源出生时写一次（分叉、派子代理时），之后不改；新开对话时随 [`Self::clear`] 清掉。
    pub fn set_lineage(&self, lineage: Option<crate::session::lineage::Lineage>) {
        *self.lineage.lock().unwrap() = lineage;
        // 已经落盘的会话马上写进 meta.json（分出来一句话没说就关掉，来源也在）。
        self.persist_live();
    }

    /// Seed `live_preset_id` from [`crate::agent::presets::AgentPresets::current_id`]
    /// when still unset so the first persist stamps a real id (old metas stay
    /// loadable with the field absent).
    pub fn seed_preset_if_unset(&self, current_id: &str) {
        let trimmed = current_id.trim();
        if trimmed.is_empty() {
            return;
        }
        let mut live = self.live_preset_id.lock().unwrap();
        if live.is_none() {
            *live = Some(trimmed.to_string());
        }
    }

    /// Load `$DOCK_HOME/sessions/<cwd>/` into the resume list and start writing
    /// this log there. `<cwd>` 是这个会话自己的工作目录（钉住的，没钉就是进程
    /// cwd）——分页各落到各自项目下。No-op for isolated child logs. Safe to call
    /// more than once (replaces the list).
    pub fn attach_disk(&self) {
        if !self.emit {
            return;
        }
        // 按工作区的项目目录归档：工作区里 `/cd` 到哪都还是同一个项目，工作树也归原项目。
        let space = self.space();
        let home = space.home.clone();
        self.pin_space(space);
        let loaded = crate::session::persist::load_cwd(&home);
        *self.archive.lock().unwrap() = loaded;
        *self.live_id.lock().unwrap() = crate::session::persist::new_id();
        *self.disk_cwd.lock().unwrap() = Some(home);
    }

    /// [`Self::attach_disk`] 的反面：这一页从此只在内存里，不落盘、没有会话 id（预览用的
    /// 临时页，见 `Tabs::mount_scratch`）。已经写过盘的不动。
    pub fn detach_disk(&self) {
        *self.disk_cwd.lock().unwrap() = None;
        self.live_id.lock().unwrap().clear();
        self.archive.lock().unwrap().clear();
    }

    /// Restore the newest on-disk session for this cwd (Grok `--resume`).
    /// Archives a non-empty live log first. Usage ledger still resets.
    pub fn resume_latest(&self) -> bool {
        let id = self.archived().into_iter().next().map(|s| s.id);
        self.archive_current();
        id.is_some_and(|id| self.restore(&id))
    }

    /// Restore a specific on-disk / archived id. Same ledger rule as [`Self::restore`].
    pub fn resume_id(&self, id: &str) -> bool {
        self.archive_current();
        self.restore(id)
    }

    /// Whether `cwd` has this session on disk. Does not touch the live log.
    /// `cwd` 是要开页的那一页的工作目录（[`crate::session_cwd`]），不是进程 cwd。
    pub fn can_adopt_archived(id: &str, cwd: &Path) -> bool {
        if id.is_empty() {
            return false;
        }
        crate::session::persist::load_session(id, cwd).is_some()
    }

    /// 这个会话的工作目录：钉住的值，没钉就是进程 cwd。
    fn own_cwd(&self) -> PathBuf {
        self.workspace_cwd()
            .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")))
    }

    /// Load one on-disk session of this page's cwd into an **empty** log and
    /// keep writing back to that same id.
    ///
    /// A new tab starts empty. [`Self::resume_id`] would archive that empty log
    /// first; once `live_id` is set, persisting an empty log deletes the folder.
    /// This skips the archive step and refuses a log that already has events,
    /// so opening history on a page cannot wipe the thread it is adopting.
    pub fn adopt_archived(&self, id: &str) -> bool {
        let cwd = self.space().home;
        if !self.emit || !Self::can_adopt_archived(id, &cwd) {
            return false;
        }
        if !self.events.lock().unwrap().is_empty() {
            return false;
        }
        let loaded = crate::session::persist::load_cwd(&cwd);
        if !loaded.iter().any(|s| s.id == id) {
            return false;
        }
        *self.archive.lock().unwrap() = loaded;
        *self.disk_cwd.lock().unwrap() = Some(cwd);
        self.restore(id)
    }

    /// Queue a hidden model-only reminder for the next user bubble whose
    /// visible text equals `expected_user` (so a queued `/loop` cannot steal
    /// an unrelated follow-up).
    pub fn arm_user_addon(&self, expected_user: impl Into<String>, text: impl Into<String>) {
        self.pending_user_addons
            .lock()
            .unwrap()
            .push_back((expected_user.into(), text.into()));
    }

    /// 正文是 `expected_user` 的那条提问开始跑时，这一轮按 `approval` 批（定时任务的
    /// 无人值守运行）。配法同 [`Self::arm_user_addon`]。
    pub fn arm_run_approval(&self, expected_user: impl Into<String>, approval: RunApproval) {
        self.pending_run_approvals
            .lock()
            .unwrap()
            .push_back((expected_user.into(), approval));
    }

    /// 这一页正在跑的这一轮是不是无人值守的运行（见 [`Self::arm_run_approval`]）。
    pub fn run_approval(&self) -> Option<RunApproval> {
        self.run_approval.lock().unwrap().clone()
    }

    pub fn identity(&self) -> &str {
        &self.identity
    }

    /// A per-tab waterfall handler may act only when `identity` is this page.
    ///
    /// Listeners are process-global (`Context::waterfall` passes no isolate
    /// filter). [`dock_base::types::is_main_identity`] is true for every tab,
    /// so it does not keep page 2's turn out of page 1's handler.
    pub fn turn_is_this_page(ctx: &Context, identity: &str) -> bool {
        ctx.get::<Sessions>(SESSIONS)
            .is_some_and(|sessions| sessions.identity() == identity)
    }

    pub fn set_queued_followups(&self, n: usize) {
        self.queued_followups.store(n, Ordering::Relaxed);
    }

    pub fn has_queued_followups(&self) -> bool {
        self.queued_followups.load(Ordering::Relaxed) > 0
    }

    /// 收一条插话，返回它的 id（排队面板里撤回 / 列出用）。只进收件箱，不碰
    /// 日志：送达由循环在步骤边界做（[`Self::append_steer`]）。
    pub fn push_steer(&self, text: String, images: Vec<dock_base::types::UserImage>) -> String {
        let id = format!("steer-{}", STEER_SEQ.fetch_add(1, Ordering::Relaxed));
        self.steers.lock().unwrap().push_back(Steer {
            id: id.clone(),
            text,
            images,
        });
        id
    }

    pub fn has_steers(&self) -> bool {
        !self.steers.lock().unwrap().is_empty()
    }

    /// 还没送达的插话（按到达顺序），给排队面板列出来。
    pub fn pending_steers(&self) -> Vec<Steer> {
        self.steers.lock().unwrap().iter().cloned().collect()
    }

    /// 全部取走：循环送达，或这一轮已经结束时由会话 actor 转成排队的消息。
    pub fn take_steers(&self) -> Vec<Steer> {
        self.steers.lock().unwrap().drain(..).collect()
    }

    /// 撤回一条还没送达的插话。
    pub fn take_steer(&self, id: &str) -> Option<Steer> {
        let mut steers = self.steers.lock().unwrap();
        let at = steers.iter().position(|s| s.id == id)?;
        steers.remove(at)
    }

    /// 把一条插话落进日志：[`STEER_REMINDER`] 紧跟着那条 `User`（带它自己的图）。
    /// 只在步骤边界调——不能夹在 tool_calls 和它们的结果之间。
    ///
    /// 图片槽（[`Self::queue_user_images`]）可能正被一条排队的消息占着：借用完
    /// 原样放回去，不让插话把别人的图带走。
    pub fn append_steer(&self, steer: Steer) {
        self.append(LogEvent::SystemReminder(STEER_REMINDER.into()));
        let held = std::mem::replace(&mut *self.pending_images.lock().unwrap(), steer.images);
        self.append(LogEvent::User(steer.text.into()));
        *self.pending_images.lock().unwrap() = held;
    }

    /// 侧边聊天的笔记，这一页正在跑：先收着，循环在下一个步骤边界落（和插话同一处，
    /// 不会夹在 tool_calls 和结果之间）；这一轮没等到边界就收尾了，会话 actor
    /// 收尾后落。闲着的页直接 [`Self::append_side_note`]。
    pub fn push_side_note(&self, note: String) {
        self.side_notes.lock().unwrap().push(note);
    }

    pub fn has_side_notes(&self) -> bool {
        !self.side_notes.lock().unwrap().is_empty()
    }

    pub fn take_side_notes(&self) -> Vec<String> {
        std::mem::take(&mut *self.side_notes.lock().unwrap())
    }

    /// 把一段侧边聊天笔记落进日志（[`dock_base::types::side_note_reminder`]）。
    /// 只在步骤边界或会话 actor 闲着时调。
    ///
    /// 不走撤回栅栏：栅栏挡的是一轮被撤之后还在路上的尾巴，而这里没有在跑的一轮；
    /// 用户在 Esc 撤回之后写进来的笔记也要留下。
    pub fn append_side_note(&self, note: &str) {
        let event = LogEvent::SystemReminder(dock_base::types::side_note_reminder(note));
        self.events.lock().unwrap().push(event.clone());
        self.times.lock().unwrap().push(SystemTime::now());
        self.bump_events_rev();
        self.emit_session(event);
        self.persist_live();
    }

    /// Monotonic generation for scrollback / layout cache invalidation.
    pub fn events_rev(&self) -> u64 {
        self.events_rev.load(Ordering::Relaxed)
    }

    /// Cheap occupancy cache key: log generation + last token usage.
    pub fn occupancy_stamp(&self) -> (u64, TokenUsage) {
        (self.events_rev(), self.usage())
    }

    fn bump_events_rev(&self) {
        self.events_rev.fetch_add(1, Ordering::Relaxed);
    }

    /// Borrow the live log without cloning. Do not re-enter `Sessions` from `f`.
    pub fn with_log<R>(&self, f: impl FnOnce(&[LogEvent], &[SystemTime]) -> R) -> R {
        let events = self.events.lock().unwrap();
        let times = self.times.lock().unwrap();
        f(&events, &times)
    }

    pub fn seed(&self, events: Vec<LogEvent>) {
        self.seed_with_times(events, Vec::new());
    }

    /// 同 [`Self::seed`]，带上每条事件原来的时刻（复活子代理时从盘上读回来的）；条数对不上就
    /// 都算现在。
    pub fn seed_with_times(&self, events: Vec<LogEvent>, times: Vec<SystemTime>) {
        // 从盘上读回来的用户图是懒加载的引用：活会话要像素。
        let mut events = events;
        crate::session::attachments::hydrate_events(&mut events);
        let n = events.len();
        let times = if times.len() == n {
            times
        } else {
            vec![SystemTime::now(); n]
        };
        *self.events.lock().unwrap() = events;
        *self.times.lock().unwrap() = times;
        self.reset_compact();
        *self.context_anchor.lock().unwrap() = None;
        *self.compaction.lock().unwrap() = None;
        self.bump_events_rev();
        self.persist_live();
    }

    pub fn usage(&self) -> TokenUsage {
        *self.usage.lock().unwrap()
    }

    pub fn ledger(&self) -> UsageLedger {
        self.ledger.lock().unwrap().clone()
    }

    pub fn prompt_usage(&self) -> PromptUsage {
        PromptUsage::from(&*self.ledger.lock().unwrap())
    }

    /// 记录最近一次 LLM 采样的传输、首字延迟（TTFT）与上游限流头遥测。
    pub fn record_sample_telemetry(&self, telemetry: dock_base::llm_error::SampleTelemetry) {
        *self.sample_telemetry.lock().unwrap() = Some(telemetry);
    }

    /// 读取最近一次 LLM 采样的遥测快照。
    pub fn last_sample_telemetry(&self) -> Option<dock_base::llm_error::SampleTelemetry> {
        self.sample_telemetry.lock().unwrap().clone()
    }

    /// 记下这一页这次采样用的订阅账号（`None` = 这次不走订阅通道 / 还没发）。
    pub fn set_sample_account(&self, account: Option<(String, String)>) {
        *self.sample_account.lock().unwrap() = account;
    }

    /// 这一页最近一次采样用的订阅账号：失败恢复时冷却它（见 `RequestError::account`）。
    pub fn last_sample_account(&self) -> Option<(String, String)> {
        self.sample_account.lock().unwrap().clone()
    }

    /// 设置当前正在进行的采样重试或自愈恢复提示；通过 [`SESSION_RETRY`] 广播给界面，不落盘。
    pub fn set_retry_status(&self, status: Option<String>) {
        let changed = {
            let mut guard = self.retry_status.lock().unwrap();
            if *guard == status {
                false
            } else {
                *guard = status.clone();
                true
            }
        };
        if changed && self.emit {
            self.ctx.emit(
                SESSION_RETRY,
                PageRetry {
                    page: self.identity.clone(),
                    status,
                },
            );
        }
    }

    /// 读取当前正在进行的采样重试状态文案（供 TUI 状态行显示）。
    pub fn retry_status(&self) -> Option<String> {
        self.retry_status.lock().unwrap().clone()
    }

    fn clear_retry_status(&self) {
        if self.retry_status.lock().unwrap().is_some() {
            self.set_retry_status(None);
        }
    }

    /// Fold a child isolate's ledger into this session. Does not bump
    /// `main_loop_model_calls` (Grok `record_subagent`).
    pub fn fold_subagent_ledger(&self, child: &UsageLedger) {
        if child.totals.model_calls == 0 && !child.incomplete {
            return;
        }
        let rows: Vec<(String, UsageTotals)> = child
            .by_model
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        self.ledger
            .lock()
            .unwrap()
            .record_subagent(&rows, child.incomplete);
    }

    /// 记一次**旁路**调用的用量：压缩这类隔离掉 `"sessions"`、因而不经
    /// `begin_llm` / `finish_llm` 的采样。
    ///
    /// 不记的话，一次压缩（整段历史、几乎零命中的满价请求）在 `/usage` 里一个
    /// token 都看不见，而它之后那次全量重算的成本又只能摊在主循环头上。
    pub fn record_side_call(
        &self,
        model: &str,
        usage: &dock_base::usage::TokenUsage,
        api_duration_ms: Option<u64>,
        reported_cost_ticks: Option<i64>,
    ) {
        if usage.prompt_tokens == 0 && usage.completion_tokens == 0 {
            return;
        }
        let model = if model.trim().is_empty() {
            "unknown"
        } else {
            model
        };
        let cost = dock_base::usage::CallCost::pick(
            reported_cost_ticks,
            estimated_cost_ticks(model, usage),
        );
        self.ledger
            .lock()
            .unwrap()
            .record_side_call(model, usage, api_duration_ms, cost);
    }

    pub fn turn_elapsed(&self) -> Option<std::time::Duration> {
        self.turn_started.lock().unwrap().map(|t| t.elapsed())
    }

    pub fn set_window(&self, window: u64) {
        if window > 0 {
            self.usage.lock().unwrap().window = window;
        }
    }

    pub fn append(&self, event: LogEvent) {
        let is_user = matches!(event, LogEvent::User(_));
        let event = if is_user {
            self.rewound.store(false, Ordering::Relaxed);
            self.steer_rewound.store(false, Ordering::Relaxed);
            let imgs = std::mem::take(&mut *self.pending_images.lock().unwrap());
            // 消息自带图优先（事件里已经带了），否则用收件箱里排着的那些。
            let event = match event {
                LogEvent::User(mut msg) => {
                    if msg.images.is_empty() {
                        msg.images = imgs;
                    } else if !imgs.is_empty() {
                        // 消息自己带了图：收件箱里排队的那一份不能凭空丢掉，
                        // 接到后面去（多出来的按上限截掉）。
                        msg.images.extend(imgs);
                        if msg.images.len() > MAX_USER_IMAGES_PER_MESSAGE {
                            msg.images.truncate(MAX_USER_IMAGES_PER_MESSAGE);
                            tracing::warn!(
                                "一条消息里的图超过 {} 张，多余的丢掉",
                                MAX_USER_IMAGES_PER_MESSAGE
                            );
                        }
                    }
                    // 摘要算一次就够：投影、取图、落盘都靠它定位同一张图。
                    for img in msg.images.iter_mut() {
                        if img.digest.is_none() {
                            img.digest = Some(crate::session::attachments::digest_of(&img.data));
                        }
                    }
                    LogEvent::User(msg)
                }
                other => other,
            };
            if let LogEvent::User(msg) = &event {
                // 采样用的图槽和事件按序一一对应（`model_user_images` 靠这个对齐）。
                self.user_images.lock().unwrap().push(msg.images.clone());
                // 已经落进历史：不用再从「未送达」那张表里找了。
                if !msg.images.is_empty() {
                    let mut map = self.unpublished_images.lock().unwrap();
                    for img in msg.images.iter() {
                        if let Some(digest) = img.digest.as_deref() {
                            map.remove(digest);
                        }
                    }
                }
            }
            event
        } else {
            if self.rewound.load(Ordering::Relaxed) {
                return;
            }
            event
        };
        self.events.lock().unwrap().push(event.clone());
        self.times.lock().unwrap().push(SystemTime::now());
        self.bump_events_rev();
        self.emit_session(event.clone());
        if let LogEvent::User(user_msg) = &event {
            let approval = {
                let mut q = self.pending_run_approvals.lock().unwrap();
                q.iter()
                    .position(|(expected, _)| expected == &user_msg.text)
                    .map(|i| q.remove(i).unwrap().1)
            };
            *self.run_approval.lock().unwrap() = approval;
            let addon = {
                let mut q = self.pending_user_addons.lock().unwrap();
                q.iter()
                    .position(|(expected, _)| expected == &user_msg.text)
                    .map(|i| q.remove(i).unwrap().1)
            };
            if let Some(addon) = addon {
                let reminder = LogEvent::SystemReminder(addon);
                self.events.lock().unwrap().push(reminder.clone());
                self.times.lock().unwrap().push(SystemTime::now());
                self.bump_events_rev();
                self.emit_session(reminder);
            }
        }
        self.persist_live();
    }

    /// 放一条整场对话的背景（工作区规约、长期记忆）：本会话还没向模型发过任何
    /// 请求时，插到第一条用户消息**之前**；否则和 [`Self::append`] 一样追加。
    ///
    /// 只在「什么都还没发」时往前插：那时插在哪都改写不到已经发出去、被上游缓存
    /// 过的前缀，而排在用户消息之前能让每个新会话的请求头逐字节相同，跨会话命中
    /// 前缀缓存。有过任何一条模型输出（失败的也算——请求已经出去了），或模型历史
    /// 从压缩头开始，就退回追加。
    pub fn insert_preamble(&self, event: LogEvent) {
        if matches!(event, LogEvent::User(_)) || self.rewound.load(Ordering::Relaxed) {
            return self.append(event);
        }
        // 锁序与 `model_history` 一致：先压缩头，再事件表。
        let compacted = self.compact_prefix.lock().unwrap().is_some();
        // 还没有用户消息时追加在尾部，位置本来就在（将来的）首条用户消息之前：
        // 模型同样先看到它，也算前导（记在即将开的那一轮上）。回放按日志位置
        // 判出的是同一个结论，刷新前后不变。
        let at = {
            let mut events = self.events.lock().unwrap();
            let sent = compacted
                || self.prefix_locked.load(Ordering::Relaxed)
                || events.iter().any(|e| matches!(e, LogEvent::LlmStream(_)));
            let at = if sent {
                None
            } else {
                Some(
                    events
                        .iter()
                        .position(|e| matches!(e, LogEvent::User(_)))
                        .unwrap_or(events.len()),
                )
            };
            if let Some(at) = at {
                events.insert(at, event.clone());
            }
            at
        };
        let Some(at) = at else {
            return self.append(event);
        };
        {
            let mut times = self.times.lock().unwrap();
            let at = at.min(times.len());
            times.insert(at, SystemTime::now());
        }
        self.bump_events_rev();
        self.emit_session_placed(event, true);
        self.persist_live();
    }

    /// 这一页的一轮跑完了。[`crate::LoopHandle`] 的每个入口结束时调一次。
    ///
    /// 记一条 [`LogEvent::TurnEnd`]（随会话落盘，关着的会话回放靠它），再发
    /// [`SESSION_TURN_END`]。模型请求失败不是 `Err`（错误在 `LlmOutput.error`
    /// 里，循环照常收尾），所以 `Completed` 而本轮最后一次采样带错误时记成失败。
    /// 撤回了这一轮（`rewind_inflight_user`）时只推事件不落盘：那一轮已经不在
    /// 记录里了。
    pub fn end_turn(&self, status: TurnEndStatus) {
        if !self.emit {
            return;
        }
        self.clear_retry_status();
        let status = match status {
            TurnEndStatus::Completed => match self.last_sample_error() {
                Some(error) => TurnEndStatus::Failed(error),
                None => TurnEndStatus::Completed,
            },
            other => other,
        };
        let event = LogEvent::TurnEnd(status.clone());
        let steer_only = self.steer_rewound.swap(false, Ordering::Relaxed);
        if self.rewound.load(Ordering::Relaxed) && !steer_only {
            self.emit_session(event);
        } else {
            // 撤掉的只是插话：循环已经停下，没有残余输出要拦了，撤掉栅栏给它并进的
            // 那一轮收尾。
            self.rewound.store(false, Ordering::Relaxed);
            if status == TurnEndStatus::Cancelled && self.turn_was_cut() {
                self.append(LogEvent::SystemReminder(TURN_STOPPED_REMINDER.into()));
            }
            self.append(event);
        }
        self.ctx.emit(
            SESSION_TURN_END,
            PageTurnEnd {
                page: self.identity.clone(),
                status,
            },
        );
    }

    /// 这一轮（开这一轮的那条用户消息之后，插话不算开新的一轮）有没有模型说过的
    /// 话或跑过的工具——被停止时才有东西可能被切断。只算模型和工具，不算循环自己
    /// 落的提醒。
    fn turn_was_cut(&self) -> bool {
        let events = self.events.lock().unwrap();
        let from = turn_opener(&events).map_or(0, |i| i + 1);
        events[from..].iter().any(|e| match e {
            LogEvent::ToolExecute { .. } => true,
            LogEvent::LlmStream(out) => {
                !out.text.is_empty() || !out.reasoning.is_empty() || !out.tool_calls.is_empty()
            }
            _ => false,
        })
    }

    /// 本轮（最后一条用户消息之后）最后一次采样的错误。
    pub(crate) fn last_sample_error(&self) -> Option<String> {
        let events = self.events.lock().unwrap();
        events
            .iter()
            .rev()
            .take_while(|e| !matches!(e, LogEvent::User(_) | LogEvent::TurnEnd(_)))
            .find_map(|e| match e {
                LogEvent::LlmStream(out) => Some(out.error.clone()),
                _ => None,
            })
            .flatten()
    }

    fn emit_session(&self, event: LogEvent) {
        self.emit_session_placed(event, false);
    }

    /// [`Self::emit_session`]，`preamble` 见 [`PageLogEvent::preamble`]。
    fn emit_session_placed(&self, event: LogEvent, preamble: bool) {
        if !self.emit {
            // 子代理的会话不进 TUI 的会话事件，单发一条带 agent id 的。
            if !self.is_main() {
                self.ctx.emit(
                    SESSION_CHILD_EVENT,
                    ChildLogEvent {
                        child: self.identity.clone(),
                        event: Arc::new(event),
                    },
                );
            }
            return;
        }
        // 先发带页身份的一份，再发老的 `session/event`（Rhai `host.on` 的契约，载荷
        // 不能改）。两份共用同一个 `LogEvent`：流式输出每个 delta 都是一整段文本，
        // 白克隆一次太贵——监听器是同步跑完的，发完就能拿回独占。
        let shared = Arc::new(event);
        self.ctx.emit(
            SESSION_PAGE_EVENT,
            PageLogEvent {
                page: self.identity.clone(),
                event: shared.clone(),
                preamble,
            },
        );
        let event = Arc::try_unwrap(shared).unwrap_or_else(|still| (*still).clone());
        self.ctx.emit(SESSION_EVENT, event);
    }

    pub fn queue_user_images(&self, images: Vec<dock_base::types::UserImage>) {
        *self.pending_images.lock().unwrap() = images;
    }

    /// 登记还没落进历史的图（排队中 / 插话等待送达）：按摘要能取到像素。
    ///
    /// 落进历史后 [`Self::append`] 会把它从这儿摘掉 —— 那时它已经是事件的一部分，
    /// 走会话内的那条路取。
    pub fn publish_images(&self, images: Vec<dock_base::types::UserImage>) {
        let mut map = self.unpublished_images.lock().unwrap();
        for img in images {
            let digest = match img.digest.clone() {
                Some(d) => d,
                None => continue,
            };
            map.insert(digest, img);
        }
    }

    /// 还没落进历史的那张图（按摘要）。
    pub fn unpublished_image(&self, digest: &str) -> Option<dock_base::types::UserImage> {
        self.unpublished_images.lock().unwrap().get(digest).cloned()
    }

    pub fn user_images(&self) -> Vec<Vec<dock_base::types::UserImage>> {
        self.user_images.lock().unwrap().clone()
    }

    pub fn user_image_count(&self) -> u64 {
        self.user_images
            .lock()
            .unwrap()
            .iter()
            .map(|row| row.len() as u64)
            .sum()
    }

    pub fn events(&self) -> Vec<LogEvent> {
        self.events.lock().unwrap().clone()
    }

    /// 最近一条用户消息的正文（智能授权拿它当「用户要做什么」）。不整份拷日志。
    /// 最近 `n` 条用户消息（旧的在前，含最后一条）。
    pub fn recent_user_texts(&self, n: usize) -> Vec<String> {
        let mut out: Vec<String> = self
            .events
            .lock()
            .unwrap()
            .iter()
            .rev()
            .filter_map(|e| match e {
                LogEvent::User(m) => Some(m.text.clone()),
                _ => None,
            })
            .take(n)
            .collect();
        out.reverse();
        out
    }

    pub fn last_user_text(&self) -> Option<String> {
        self.events
            .lock()
            .unwrap()
            .iter()
            .rev()
            .find_map(|e| match e {
                LogEvent::User(m) => Some(m.text.clone()),
                _ => None,
            })
    }

    /// 模型下一次采样看得到的历史（[`Self::model_history`] 那一份）里满足 `pred` 的系统
    /// 提醒，按先后。撤回、压缩之后旧提醒可能已经不在了。只拷命中的那几条。
    pub fn model_reminders(&self, pred: impl Fn(&str) -> bool) -> Vec<String> {
        let pick = |e: &LogEvent| match e {
            LogEvent::SystemReminder(t) if pred(t) => Some(t.clone()),
            _ => None,
        };
        let prefix = self.compact_prefix.lock().unwrap();
        let Some(prefix) = prefix.as_ref() else {
            return self
                .events
                .lock()
                .unwrap()
                .iter()
                .filter_map(pick)
                .collect();
        };
        let from = *self.compact_from.lock().unwrap();
        let events = self.events.lock().unwrap();
        let start = from.min(events.len());
        prefix
            .iter()
            .chain(events[start..].iter())
            .filter_map(pick)
            .collect()
    }

    /// 按先后把模型下一次采样看得到的历史（[`Self::model_history`] 那一份）逐条交给 `f`，
    /// 不整份拷贝。`f` 在锁里跑：只看，别回头碰这个会话。
    pub(crate) fn for_each_model_event(&self, mut f: impl FnMut(&LogEvent)) {
        let prefix = self.compact_prefix.lock().unwrap();
        let Some(prefix) = prefix.as_ref() else {
            self.events
                .lock()
                .unwrap()
                .iter()
                .filter_map(for_model)
                .for_each(|event| f(&event));
            return;
        };
        let from = *self.compact_from.lock().unwrap();
        let events = self.events.lock().unwrap();
        let start = from.min(events.len());
        prefix.iter().for_each(&mut f);
        events[start..]
            .iter()
            .filter_map(for_model)
            .for_each(|event| f(&event));
    }

    /// History sent to the sampler. After compact this is the summary prefix
    /// plus turns that landed after the visible notice — not the pager log.
    pub fn model_history(&self) -> Vec<LogEvent> {
        let prefix = self.compact_prefix.lock().unwrap();
        let Some(prefix) = prefix.as_ref() else {
            let events = self.events.lock().unwrap();
            return events
                .iter()
                .filter_map(for_model)
                .map(Cow::into_owned)
                .collect();
        };
        let from = *self.compact_from.lock().unwrap();
        let events = self.events.lock().unwrap();
        let start = from.min(events.len());
        let mut out = prefix.clone();
        out.extend(
            events[start..]
                .iter()
                .filter_map(for_model)
                .map(Cow::into_owned),
        );
        out
    }

    /// Images aligned with [`Self::model_history`] user rows (not the pager log).
    pub fn model_user_images(&self) -> Vec<Vec<dock_base::types::UserImage>> {
        let prefix = self.compact_prefix.lock().unwrap();
        let Some(prefix) = prefix.as_ref() else {
            return self.user_images();
        };
        let prefix_users = prefix
            .iter()
            .filter(|e| matches!(e, LogEvent::User(_)))
            .count();
        let mut out = self.compact_images.lock().unwrap().clone();
        out.resize(prefix_users, Vec::new());
        let from = *self.compact_from.lock().unwrap();
        let events = self.events.lock().unwrap();
        let images = self.user_images.lock().unwrap();
        let mut user_i = 0usize;
        for (i, event) in events.iter().enumerate() {
            if matches!(event, LogEvent::User(_)) {
                if i >= from {
                    out.push(images.get(user_i).cloned().unwrap_or_default());
                }
                user_i += 1;
            }
        }
        out
    }

    pub fn model_user_image_count(&self) -> u64 {
        self.model_user_images()
            .iter()
            .map(|row| row.len() as u64)
            .sum()
    }

    fn reset_compact(&self) {
        *self.compact_prefix.lock().unwrap() = None;
        *self.compact_from.lock().unwrap() = 0;
        self.compact_images.lock().unwrap().clear();
    }

    fn compact_snapshot(&self) -> (Option<Vec<LogEvent>>, usize) {
        (
            self.compact_prefix.lock().unwrap().clone(),
            *self.compact_from.lock().unwrap(),
        )
    }

    fn apply_compact_snapshot(&self, prefix: Option<Vec<LogEvent>>, from: usize) {
        let n = self.events.lock().unwrap().len();
        let from = from.min(n);
        *self.compact_from.lock().unwrap() = from;
        // 压缩前缀里的用户消息也可能带图：按事件重建，别留空行
        // （空行 = 那一轮的图在采样里消失了）。
        *self.compact_images.lock().unwrap() = prefix
            .as_ref()
            .map(|p| user_image_rows(p))
            .unwrap_or_default();
        *self.compact_prefix.lock().unwrap() = prefix;
    }

    pub fn times(&self) -> Vec<SystemTime> {
        self.times.lock().unwrap().clone()
    }

    /// 之后的采样正文不落进记录、不推给界面，直到再调一次 `false`。推理与工具调用
    /// 照常落。只给回合末的 todo 记账步用（见字段 `llm_text_muted`）。
    pub(crate) fn mute_llm_text(&self, muted: bool) {
        self.llm_text_muted.store(muted, Ordering::Relaxed);
    }

    /// Empty `llm/stream` slot the HTTP sampler fills via [`Self::apply_llm_delta`].
    pub fn begin_llm(&self) {
        if self.rewound.load(Ordering::Relaxed) {
            return;
        }
        {
            let mut usage = self.usage.lock().unwrap();
            usage.completion = 0;
            usage.official = false;
        }
        *self.pending_call.lock().unwrap() = None;
        self.tool_input.lock().unwrap().clear();
        *self.turn_started.lock().unwrap() = Some(Instant::now());
        self.append(LogEvent::LlmStream(dock_base::types::LlmOutput::default()));
    }

    pub fn apply_llm_delta(&self, delta: &dock_base::stream_acc::StreamDelta) {
        if self.rewound.load(Ordering::Relaxed) {
            return;
        }
        match delta {
            dock_base::stream_acc::StreamDelta::Text(text) => {
                if text.is_empty() || self.llm_text_muted.load(Ordering::Relaxed) {
                    return;
                }
                self.clear_retry_status();
                let mut events = self.events.lock().unwrap();
                let Some(at) = inflight_llm_index(&events) else {
                    return;
                };
                let LogEvent::LlmStream(out) = &mut events[at] else {
                    return;
                };
                out.text.push_str(text);
                {
                    let mut usage = self.usage.lock().unwrap();
                    if !usage.official {
                        usage.completion = Self::estimate_tokens(&out.text);
                    }
                }
                let event = events[at].clone();
                drop(events);
                self.bump_events_rev();
                self.emit_session(event);
            }
            dock_base::stream_acc::StreamDelta::Reasoning(text) => {
                if text.is_empty() {
                    return;
                }
                self.clear_retry_status();
                let mut events = self.events.lock().unwrap();
                let Some(at) = inflight_llm_index(&events) else {
                    return;
                };
                let LogEvent::LlmStream(out) = &mut events[at] else {
                    return;
                };
                out.reasoning.push_str(text);
                let event = events[at].clone();
                drop(events);
                self.bump_events_rev();
                self.emit_session(event);
            }
            dock_base::stream_acc::StreamDelta::Usage {
                tokens,
                official,
                model,
                cost_usd_ticks,
            } => {
                {
                    let mut usage = self.usage.lock().unwrap();
                    if tokens.prompt_tokens > 0 {
                        usage.prompt = tokens.prompt_tokens;
                    }
                    if tokens.completion_tokens > 0 {
                        usage.completion = tokens.completion_tokens;
                        if *official {
                            usage.official = true;
                        }
                    }
                }
                if *official && (tokens.prompt_tokens > 0 || tokens.completion_tokens > 0) {
                    *self.pending_call.lock().unwrap() = Some(PendingCall {
                        usage: tokens.clone(),
                        model: model.clone(),
                        cost_usd_ticks: *cost_usd_ticks,
                    });
                }
                // 只是「用量变了」的通知：发当前这条流的原样副本。以前发空的
                // `LlmStream`，按页投影的监听者（网关）会把它当成新一步开始，把
                // 已推送的文本基准清空，下一条完整文本就被整段重推一遍。
                let current = {
                    let events = self.events.lock().unwrap();
                    match inflight_llm_index(&events) {
                        Some(at) => events[at].clone(),
                        None => LogEvent::LlmStream(dock_base::types::LlmOutput::default()),
                    }
                };
                self.emit_session(current);
            }
            // 工具参数的片段不进日志：收尾时的 `tool_calls` 才算数（见 [`PageToolInput`]）。
            // 子代理的页不推：界面只跟着主会话的调用走。
            //
            // 节流：离上次推不到 [`TOOL_INPUT_EMIT_EVERY`] 的先攒着，下一段一起推。最后攒下
            // 的那点不补推——随后的 `item/tool_started` 带着完整参数。
            dock_base::stream_acc::StreamDelta::ToolInput {
                id, name, delta, ..
            } => {
                if !self.emit || delta.is_empty() {
                    return;
                }
                self.clear_retry_status();
                let (chunk, delta) = {
                    let mut calls = self.tool_input.lock().unwrap();
                    let cursor = calls.entry(id.clone()).or_default();
                    cursor.held.push_str(delta);
                    let now = Instant::now();
                    if cursor
                        .emitted
                        .is_some_and(|t| now.duration_since(t) < TOOL_INPUT_EMIT_EVERY)
                    {
                        return;
                    }
                    cursor.emitted = Some(now);
                    let chunk = cursor.chunk;
                    cursor.chunk += 1;
                    (chunk, std::mem::take(&mut cursor.held))
                };
                self.ctx.emit(
                    SESSION_TOOL_INPUT,
                    PageToolInput {
                        page: self.identity.clone(),
                        call_id: id.clone(),
                        name: name.clone(),
                        chunk,
                        delta,
                    },
                );
            }
        }
    }

    /// 前台命令跑着时又产出了一段输出：推给界面，不进日志（见 [`PageToolOutput`]）。
    /// 子代理的页不推，和工具参数片段一样。
    pub fn push_tool_output(
        &self,
        call_id: &str,
        name: &str,
        chunk: u32,
        delta: String,
        skipped: u64,
    ) {
        if !self.emit || delta.is_empty() {
            return;
        }
        self.ctx.emit(
            SESSION_TOOL_OUTPUT,
            PageToolOutput {
                page: self.identity.clone(),
                call_id: call_id.to_string(),
                name: name.to_string(),
                chunk,
                delta,
                skipped,
            },
        );
    }

    pub fn finish_llm(&self, output: &dock_base::types::LlmOutput) {
        self.clear_retry_status();
        if self.rewound.load(Ordering::Relaxed) {
            return;
        }
        let mut events = self.events.lock().unwrap();
        let Some(at) = inflight_llm_index(&events) else {
            drop(events);
            let _ = self.commit_pending_call();
            return;
        };
        let LogEvent::LlmStream(out) = &mut events[at] else {
            unreachable!("inflight_llm_index 只回 LlmStream 的下标");
        };
        // 流式 delta 先写下原文。调用方给出非空文本时以它为准，这样 `llm/stream`
        // 的改写能盖掉已经推给界面、也会进下一轮 `model_history()` 的那一份。
        // 空文本是「只收尾、不改已经流进来的字」（用量、只有工具调用）。
        if self.llm_text_muted.load(Ordering::Relaxed) {
            out.text.clear();
        } else if !output.text.is_empty() {
            out.text = output.text.clone();
        }
        // 流式 delta 可能在签名跨 chunk 时短暂拼进过密文残片；finish 时的
        // reasoning 已剥干净，始终以它为准（不只在 empty 时才写）。
        if !output.reasoning.is_empty() {
            out.reasoning = output.reasoning.clone();
        } else if !out.reasoning.is_empty() {
            out.reasoning = dock_base::types::visible_reasoning_text(&out.reasoning);
        }
        // 失败详情只落事件、不进 `text`：三条 wire builder 都以 `text` 非空或
        // 有 tool_call 为门槛，所以它天然不会被回放给模型。
        if out.error.is_none() {
            out.error = output.error.clone();
        }
        // Responses 的 reasoning item 原件只在 `response.completed` 里拿得到，
        // 没有对应的增量，所以只能在收尾时落进这一行。漏掉这句的后果是整条
        // 推理链存不进会话：下一轮回放不出来，而要求「带 tools 就必须回传
        // reasoning」的上游（DeepSeek thinking 模式）会直接 400。
        if out.reasoning_items.is_empty() {
            out.reasoning_items = output.reasoning_items.clone();
        }
        if out.thinking_blocks.is_empty() {
            out.thinking_blocks = output.thinking_blocks.clone();
        }
        if out.reasoning_ms.is_none() && !out.reasoning.is_empty() {
            out.reasoning_ms = self
                .turn_started
                .lock()
                .unwrap()
                .map(|t| t.elapsed().as_millis() as u64);
        }
        out.tool_calls = output.tool_calls.clone();
        let event = events[at].clone();
        drop(events);
        self.anchor_context();
        self.bump_events_rev();
        let call = self.commit_pending_call();
        let finished = match &event {
            LogEvent::LlmStream(out) => Some(Arc::new(out.clone())),
            _ => None,
        };
        self.emit_session(event);
        if let Some(output) = finished {
            let (model, usage, cost_usd_ticks) = match call {
                Some((model, usage, cost)) => (model, Some(usage), cost),
                None => (String::new(), None, None),
            };
            self.ctx.emit(
                crate::names::LLM_FINISHED,
                LlmFinished {
                    identity: self.identity.clone(),
                    main: self.is_main(),
                    output,
                    model,
                    usage,
                    elapsed_ms: self
                        .turn_started
                        .lock()
                        .unwrap()
                        .map(|t| t.elapsed().as_millis() as u64),
                    cost_usd_ticks,
                },
            );
        }
        self.persist_live();
    }

    /// 最近一条 `LlmStream` 是否已经产出过任何可见内容（正文 / 推理 / 推理原件 / 工具调用）。
    pub fn trailing_llm_has_output(&self) -> bool {
        let events = self.events.lock().unwrap();
        matches!(
            events.last(),
            Some(LogEvent::LlmStream(out)) if !llm_output_is_empty(out)
        )
    }

    /// 弹掉末尾一条纯报错、未产生任何正文 / 推理 / 工具调用的 `LlmStream` 占位记录。
    ///
    /// `agent/request-error` 触发自动压缩或备用模型重试前调用：避免历史里在
    /// 恢复成功的回复前面夹着一条红色「请求失败」记录。
    pub fn discard_trailing_failed_llm(&self) -> bool {
        let mut events = self.events.lock().unwrap();
        let should_pop = matches!(
            events.last(),
            Some(LogEvent::LlmStream(out))
                if out.error.is_some() && llm_output_is_empty(out)
        );
        if !should_pop {
            return false;
        }
        events.pop();
        // 时间戳和事件一一对应：只弹事件的话，之后每条事件都错拿前一条的时间（落盘也是错的）。
        {
            let mut times = self.times.lock().unwrap();
            if times.len() > events.len() {
                times.truncate(events.len());
            }
        }
        drop(events);
        self.bump_events_rev();
        self.persist_live();
        true
    }

    /// 这次采样上游报了用量：把它连同此刻的历史估算记成锚点。没报就留着旧锚点——
    /// 这次的输出比旧锚点多出来的部分照样落在估算增量里。
    fn anchor_context(&self) {
        let tokens = match self.pending_call.lock().unwrap().as_ref() {
            // 只报了 completion 的用量当不了起点，会把整段 prompt 算成 0。
            Some(call) if call.usage.prompt_tokens > 0 => call
                .usage
                .prompt_tokens
                .saturating_add(call.usage.completion_tokens),
            _ => return,
        };
        let history_estimate =
            crate::llm::compact::estimate_context_tokens("", &self.model_history());
        *self.context_anchor.lock().unwrap() = Some(ContextAnchor {
            tokens,
            history_estimate,
        });
    }

    pub(crate) fn context_anchor(&self) -> Option<ContextAnchor> {
        *self.context_anchor.lock().unwrap()
    }

    /// 把这次采样记进账本；返回（模型 slug、用量、费用）给 [`LlmFinished`]。
    fn commit_pending_call(&self) -> Option<(String, CallUsage, Option<i64>)> {
        let pending = self.pending_call.lock().unwrap().take()?;
        let model = if pending.model.trim().is_empty() {
            "unknown"
        } else {
            pending.model.as_str()
        };
        let duration_ms = self
            .turn_started
            .lock()
            .unwrap()
            .map(|t| t.elapsed().as_millis() as u64);
        let cost = dock_base::usage::CallCost::pick(
            pending.cost_usd_ticks,
            estimated_cost_ticks(model, &pending.usage),
        );
        self.ledger
            .lock()
            .unwrap()
            .record_main_loop_call(model, &pending.usage, duration_ms, cost);
        let ticks = match cost {
            dock_base::usage::CallCost::Reported(t) | dock_base::usage::CallCost::Estimated(t) => {
                Some(t)
            }
            _ => None,
        };
        Some((model.to_string(), pending.usage, ticks))
    }

    pub fn kinds(&self) -> Vec<&'static str> {
        self.events().iter().map(LogEvent::kind).collect()
    }

    /// Grok `RewindIfNoOutput`: true once the last user turn has assistant
    /// text, reasoning, tools, or a goal continuation.
    pub fn last_turn_has_output(&self) -> bool {
        let events = self.events.lock().unwrap();
        match events.iter().rposition(|e| matches!(e, LogEvent::User(_))) {
            None => false,
            Some(i) => inflight_has_output(&events[i + 1..]),
        }
    }

    /// [`Self::rewind_inflight_user`] 会不会成功——但**不克隆**日志。
    ///
    /// 快捷键条每帧都要问一次「现在能不能撤」，所以这里只上一次锁、反向扫到最近
    /// 一条 `User` 为止。用 `events()` 判会把整条会话（连同助手正文、工具结果、
    /// 图片）深拷贝一遍，每帧一次。
    pub fn has_undoable_send(&self) -> bool {
        let events = self.events.lock().unwrap();
        match events.iter().rposition(|e| matches!(e, LogEvent::User(_))) {
            None => false,
            Some(i) => !inflight_has_output(&events[i + 1..]),
        }
    }

    /// 撤回第 `n` 条用户消息（从 0 数，按显示日志）：它和它之后的对话全部删掉
    /// （内存与落盘），正文和图片还回来，让调用方放回输入框改了再发。
    ///
    /// 和 [`Self::rewind_inflight_user`] 的区别：那条只撤最后一条、且这一轮还没有
    /// 模型输出；这条撤任意一条，后面已经发生的对话一起丢。**工具已经做过的事
    /// （写过的文件、跑过的命令）不会撤销**——日志只是不再记得它们。
    ///
    /// 调用方要保证这一页没在跑（先取消、等它停下）。撤回点早于最近一次压缩时，
    /// 摘要里含有被删掉的内容，压缩一并作废，模型历史回到完整的显示日志。
    pub fn rewind_to_user(&self, n: usize) -> Option<(String, Vec<dock_base::types::UserImage>)> {
        let mut events = self.events.lock().unwrap();
        let start = events
            .iter()
            .enumerate()
            .filter(|(_, e)| matches!(e, LogEvent::User(_)))
            .nth(n)
            .map(|(i, _)| i)?;
        let text = match &events[start] {
            LogEvent::User(t) => t.clone(),
            _ => return None,
        };
        let start = with_steer_note(&events, start);
        events.truncate(start);
        self.times.lock().unwrap().truncate(start);
        let leftover = events.last().cloned();
        drop(events);
        let images = {
            let mut rows = self.user_images.lock().unwrap();
            let images = rows.get(n).cloned().unwrap_or_default();
            rows.truncate(n);
            images
        };
        let compacted_past = self.compact_prefix.lock().unwrap().is_some()
            && start < *self.compact_from.lock().unwrap();
        if compacted_past {
            self.reset_compact();
        }
        self.pending_images.lock().unwrap().clear();
        self.pending_user_addons.lock().unwrap().clear();
        self.pending_run_approvals.lock().unwrap().clear();
        *self.run_approval.lock().unwrap() = None;
        *self.pending_call.lock().unwrap() = None;
        *self.turn_started.lock().unwrap() = None;
        // 历史被整段改写，旧锚点对不上；下一次采样再落新的。
        *self.context_anchor.lock().unwrap() = None;
        // 栅栏：万一取消掉的那一轮还有尾巴在路上，下一条用户消息之前不让它写进来。
        self.rewound.store(true, Ordering::Relaxed);
        self.steer_rewound.store(false, Ordering::Relaxed);
        self.bump_events_rev();
        self.emit_session(leftover.unwrap_or(LogEvent::PreStep));
        self.persist_live();
        Some((text.text, images))
    }

    /// 分叉快照：显示日志截到第 `through_user` 条用户消息（从 0 数，和
    /// [`Self::rewind_to_user`] 同一套数法）那一轮结束——也就是下一条用户消息（连同它前面
    /// 的插话提示）之前；`None` 是整份。没有这条用户消息、或截出来没有对话时回 `None`。
    ///
    /// 压缩只在它的截断点不晚于分叉点时带上（摘要里没有分叉点之后的内容）；否则模型
    /// 历史回到截出来的完整显示日志，太长时下一轮照常自动压缩。
    pub fn fork_snapshot(&self, through_user: Option<usize>) -> Option<ForkSnapshot> {
        let events = self.events.lock().unwrap();
        let cut = match through_user {
            None => events.len(),
            Some(n) => {
                let mut users = events
                    .iter()
                    .enumerate()
                    .filter(|(_, e)| matches!(e, LogEvent::User(_)))
                    .map(|(i, _)| i)
                    .skip(n);
                users.next()?;
                match users.next() {
                    Some(next) => with_steer_note(&events, next),
                    None => events.len(),
                }
            }
        };
        let head = events[..cut].to_vec();
        let whole = cut == events.len();
        drop(events);
        if !crate::session::persist::has_conversation(&head) {
            return None;
        }
        let times = {
            let times = self.times.lock().unwrap();
            times[..cut.min(times.len())].to_vec()
        };
        let (prefix, from) = self.compact_snapshot();
        let (compact_prefix, compact_from) = match prefix {
            Some(prefix) if from <= cut => (Some(prefix), from),
            _ => (None, 0),
        };
        Some(ForkSnapshot {
            events: head,
            times,
            compact_prefix,
            compact_from,
            whole,
            title: self.live_title(),
            cut,
            through_user,
            source_lineage: self.lineage(),
            lineage: None,
        })
    }

    /// 把分叉快照种成这一页的会话（这一页应当是刚开的空页）并落盘。图片槽按事件重建，
    /// 压缩状态照快照恢复。
    pub fn seed_fork(&self, snapshot: ForkSnapshot) {
        let ForkSnapshot {
            mut events,
            times,
            mut compact_prefix,
            compact_from,
            lineage,
            ..
        } = snapshot;
        *self.lineage.lock().unwrap() = lineage;
        crate::session::attachments::hydrate_events(&mut events);
        if let Some(prefix) = compact_prefix.as_mut() {
            crate::session::attachments::hydrate_events(prefix);
        }
        let n = events.len();
        let times = if times.len() == n {
            times
        } else {
            vec![SystemTime::now(); n]
        };
        let last = events.last().cloned();
        *self.user_images.lock().unwrap() = user_image_rows(&events);
        *self.events.lock().unwrap() = events;
        *self.times.lock().unwrap() = times;
        self.pending_images.lock().unwrap().clear();
        *self.pending_call.lock().unwrap() = None;
        self.apply_compact_snapshot(compact_prefix, compact_from);
        *self.context_anchor.lock().unwrap() = None;
        *self.compaction.lock().unwrap() = None;
        self.bump_events_rev();
        self.emit_session(last.unwrap_or(LogEvent::PreStep));
        self.persist_live();
    }

    /// Drop the in-flight user turn when it has no model/tool output yet.
    /// Returns the restored prompt (Grok cancel-rewind).
    pub fn rewind_inflight_user(&self) -> Option<(String, Vec<dock_base::types::UserImage>)> {
        if self.last_turn_has_output() {
            return None;
        }
        let mut events = self.events.lock().unwrap();
        let Some(start) = events.iter().rposition(|e| matches!(e, LogEvent::User(_))) else {
            self.rewound.store(true, Ordering::Relaxed);
            self.steer_rewound.store(false, Ordering::Relaxed);
            *self.pending_call.lock().unwrap() = None;
            *self.turn_started.lock().unwrap() = None;
            return None;
        };
        if inflight_has_output(&events[start + 1..]) {
            return None;
        }
        let text = match &events[start] {
            LogEvent::User(t) => t.clone(),
            _ => return None,
        };
        let at = with_steer_note(&events, start);
        let steer_only = at != start;
        let start = at;
        let mut times = self.times.lock().unwrap();
        events.truncate(start);
        times.truncate(start);
        drop(times);
        let leftover = events.last().cloned();
        drop(events);
        let images = self.user_images.lock().unwrap().pop().unwrap_or_default();
        self.pending_images.lock().unwrap().clear();
        *self.pending_call.lock().unwrap() = None;
        *self.turn_started.lock().unwrap() = None;
        self.rewound.store(true, Ordering::Relaxed);
        self.steer_rewound.store(steer_only, Ordering::Relaxed);
        {
            let n = self.events.lock().unwrap().len();
            let mut from = self.compact_from.lock().unwrap();
            if *from > n {
                *from = n;
            }
        }
        self.bump_events_rev();
        if let Some(event) = leftover {
            self.emit_session(event);
        } else {
            self.emit_session(LogEvent::PreStep);
        }
        self.persist_live();
        Some((text.text, images))
    }

    pub fn take_pending_images(&self) -> Vec<dock_base::types::UserImage> {
        std::mem::take(&mut *self.pending_images.lock().unwrap())
    }

    pub fn clear(&self) {
        self.steers.lock().unwrap().clear();
        self.side_notes.lock().unwrap().clear();
        self.events.lock().unwrap().clear();
        self.times.lock().unwrap().clear();
        *self.turn_started.lock().unwrap() = None;
        self.pending_images.lock().unwrap().clear();
        self.user_images.lock().unwrap().clear();
        self.unpublished_images.lock().unwrap().clear();
        *self.pending_call.lock().unwrap() = None;
        self.rewound.store(false, Ordering::Relaxed);
        self.auto_compact_suppressed.store(false, Ordering::Relaxed);
        self.compacting.store(false, Ordering::Relaxed);
        *self.display_title.lock().unwrap() = None;
        *self.lineage.lock().unwrap() = None;
        *self.last_head.lock().unwrap() = None;
        *self.fixed_head.lock().unwrap() = None;
        self.prefix_locked.store(false, Ordering::Relaxed);
        *self.active_preset.lock().unwrap() = None;
        self.reset_compact();
        self.bump_events_rev();
        *self.ledger.lock().unwrap() = UsageLedger::default();
        *self.context_anchor.lock().unwrap() = None;
        *self.compaction.lock().unwrap() = None;
        {
            let mut usage = self.usage.lock().unwrap();
            let window = usage.window;
            *usage = TokenUsage {
                window,
                ..TokenUsage::default()
            };
        }
        self.persist_live();
        self.emit_reset();
    }

    /// 整份实时日志被换掉了（清空 / 恢复）。投影这一页的宿主（网关的线程）据此重建，
    /// 不管是谁换的——终端的 `/new` 不经过网关。载荷是这一页的身份。子代理不发。
    fn emit_reset(&self) {
        if self.emit {
            self.ctx.emit(SESSION_RESET, self.identity.to_string());
        }
    }

    pub fn auto_compact_suppressed(&self) -> bool {
        self.auto_compact_suppressed.load(Ordering::Relaxed)
    }

    pub fn set_auto_compact_suppressed(&self, on: bool) {
        self.auto_compact_suppressed.store(on, Ordering::Relaxed);
    }

    pub fn compaction_count(&self) -> u64 {
        self.compaction_count.load(Ordering::Relaxed)
    }

    pub fn bump_compaction_count(&self) {
        self.compaction_count.fetch_add(1, Ordering::Relaxed);
    }

    pub fn last_flush_compaction(&self) -> u64 {
        self.last_flush_compaction.load(Ordering::Relaxed)
    }

    pub fn mark_flushed_for_compaction(&self, cycle: u64) {
        self.last_flush_compaction.store(cycle, Ordering::Relaxed);
    }

    pub fn last_flush_content(&self) -> Option<String> {
        self.last_flush_content.lock().unwrap().clone()
    }

    pub fn set_last_flush_content(&self, content: Option<String>) {
        *self.last_flush_content.lock().unwrap() = content;
    }

    /// Drop a trailing empty `begin_llm` slot and insert interrupted
    /// [`dock_base::types::INTERRUPTED_TOOL_RESULT`] rows for any assistant
    /// `tool_calls` that never got a matching [`LogEvent::ToolExecute`].
    /// Stubs sit immediately after that assistant (and any results that did
    /// land), before a following user message.
    pub fn seal_incomplete_tool_calls(&self) {
        if self.rewound.load(Ordering::Relaxed) {
            return;
        }
        let mut events = self.events.lock().unwrap();
        let mut times = self.times.lock().unwrap();
        let mut changed = false;
        // 空着的那一格弹掉。尾巴上可能还压着流式途中到达的 Notice（见
        // [`inflight_llm_index`]）：卡片留下，只拿掉空格。
        while let Some(at) = inflight_llm_index(&events) {
            match &events[at] {
                LogEvent::LlmStream(out)
                    if out.text.is_empty()
                        && out.reasoning.is_empty()
                        && out.tool_calls.is_empty() =>
                {
                    events.remove(at);
                    if at < times.len() {
                        times.remove(at);
                    }
                    changed = true;
                }
                _ => break,
            }
        }
        let Some(asst_idx) = events.iter().rposition(|e| match e {
            LogEvent::LlmStream(out) => !out.tool_calls.is_empty(),
            _ => false,
        }) else {
            drop(times);
            if changed {
                let leftover = events.last().cloned();
                drop(events);
                self.bump_events_rev();
                if let Some(event) = leftover {
                    self.emit_session(event);
                }
                self.persist_live();
            }
            return;
        };
        let calls = match &events[asst_idx] {
            LogEvent::LlmStream(out) => out.tool_calls.clone(),
            _ => return,
        };
        let mut have = std::collections::HashSet::new();
        let mut insert_at = asst_idx + 1;
        for (i, event) in events.iter().enumerate().skip(asst_idx + 1) {
            match event {
                LogEvent::ToolExecute { id, .. } => {
                    have.insert(id.clone());
                    insert_at = i + 1;
                }
                // 只给人看的通知不进模型历史：工具跑着时落进来（组员互发、授权说明）的
                // 夹在调用和结果之间，跳过它接着认结果。
                LogEvent::Notice { .. } => {}
                _ => break,
            }
        }
        let missing: Vec<_> = calls
            .into_iter()
            .filter(|c| !have.contains(&c.id))
            .collect();
        if missing.is_empty() {
            drop(times);
            if changed {
                let leftover = events.last().cloned();
                drop(events);
                self.bump_events_rev();
                if let Some(event) = leftover {
                    self.emit_session(event);
                }
                self.persist_live();
            }
            return;
        }
        let now = SystemTime::now();
        for call in missing.into_iter().rev() {
            events.insert(
                insert_at,
                LogEvent::ToolExecute {
                    id: call.id,
                    name: call.name,
                    arguments: call.arguments,
                    content: dock_base::types::INTERRUPTED_TOOL_RESULT.into(),

                    images: Vec::new(),
                    is_error: true,
                },
            );
            times.insert(insert_at, now);
        }
        let event = events.get(insert_at).cloned();
        drop(times);
        drop(events);
        self.bump_events_rev();
        if let Some(event) = event {
            self.emit_session(event);
        }
        self.persist_live();
    }

    /// Exclusive compact lock so auto and `/compact` cannot overlap.
    pub fn try_begin_compact(&self) -> bool {
        self.compacting
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::Relaxed)
            .is_ok()
    }

    /// 压缩正在进行（自动或 `/compact`）。TUI 底栏读它显示「正在压缩」，
    /// 不然摘要采样那段时间界面看起来像卡住——只有跑完才追加完成通知。
    pub fn compacting(&self) -> bool {
        self.compacting.load(Ordering::Relaxed)
    }

    /// 当前（或最近一次）压缩的进展。换会话、清空之后是 `None`。
    pub fn compaction(&self) -> Option<CompactProgress> {
        self.compaction.lock().unwrap().clone()
    }

    pub(crate) fn compaction_start(
        &self,
        trigger: CompactTrigger,
        max_attempts: u32,
        before_tokens: u64,
    ) {
        *self.compaction.lock().unwrap() =
            Some(CompactProgress::start(trigger, max_attempts, before_tokens));
        self.emit_compaction(true);
    }

    pub(crate) fn compaction_phase(&self, phase: CompactPhase) {
        self.update_compaction(true, |p| p.phase = phase);
    }

    /// 开始第 `attempt` 次摘要（从 1 起）。`retry_reason` 是上一次没成的原因。
    pub(crate) fn compaction_attempt(&self, attempt: u32, retry_reason: Option<String>) {
        self.update_compaction(true, |p| {
            p.phase = CompactPhase::Summary;
            p.attempt = attempt;
            p.retry_reason = retry_reason;
            p.output_tokens = 0;
        });
    }

    /// 摘要又吐了一段。每段都记，事件最多 250ms 发一次。
    pub(crate) fn compaction_output(&self, output_tokens: u64) {
        self.update_compaction(false, |p| p.output_tokens = output_tokens);
    }

    pub(crate) fn compaction_finish(&self, status: CompactStatus, after_tokens: Option<u64>) {
        self.update_compaction(true, |p| {
            p.finished = Some(p.started.elapsed());
            p.status = status;
            p.after_tokens = after_tokens;
        });
        // 滚动区里那条「已压缩」要带上前后占用，布局缓存按 events_rev 认。
        self.bump_events_rev();
    }

    fn update_compaction(&self, force: bool, f: impl FnOnce(&mut CompactProgress)) {
        {
            let mut slot = self.compaction.lock().unwrap();
            // 跑完的那份是定格的结果，后来的零星更新（比如记忆 flush 不经压缩被
            // 调到）不该把它改回去。
            let Some(progress) = slot.as_mut().filter(|p| p.running()) else {
                return;
            };
            let before = progress.clone();
            f(progress);
            // 没变就不推（第一次尝试开始时阶段、次数都和开始时一样）。
            if *progress == before {
                return;
            }
        }
        self.emit_compaction(force);
    }

    fn emit_compaction(&self, force: bool) {
        if !self.emit {
            return;
        }
        {
            let mut last = self.compaction_emitted.lock().unwrap();
            let now = Instant::now();
            if !force && last.is_some_and(|t| now.duration_since(t) < COMPACTION_EMIT_EVERY) {
                return;
            }
            *last = Some(now);
        }
        let Some(progress) = self.compaction() else {
            return;
        };
        self.ctx.emit(
            SESSION_COMPACTION,
            PageCompaction {
                page: self.identity.clone(),
                progress,
            },
        );
    }

    pub fn end_compact(&self) {
        self.compacting.store(false, Ordering::Relaxed);
    }

    /// Keep the pager transcript. Store `prefix` as the sampler history head
    /// and append [`COMPACT_NOTICE`] so the TUI shows that a compact ran.
    pub fn replace_compacted(&self, prefix: Vec<LogEvent>) {
        // 压缩本来就让前缀缓存失效：顺手把冻结的请求头和预设叠加并回系统提示——下一步按
        // 当前预设重新拼（docs/SUBAGENT-FORK.md 2.1）。
        *self.fixed_head.lock().unwrap() = None;
        *self.active_preset.lock().unwrap() = None;
        let (old_users, old_images) = {
            let log = self.events.lock().unwrap();
            let images = self.user_images.lock().unwrap();
            let users: Vec<String> = log
                .iter()
                .filter_map(|e| match e {
                    LogEvent::User(t) => Some(t.text.clone()),
                    _ => None,
                })
                .collect();
            (users, images.clone())
        };
        let mut used = vec![false; old_users.len()];
        let mut mapped = Vec::new();
        for event in &prefix {
            if let LogEvent::User(text) = event {
                let img = old_users
                    .iter()
                    .enumerate()
                    .find(|(i, u)| {
                        !used[*i]
                            && (u.as_str() == text.text
                                || text.text == format!("<user_query>\n{u}\n</user_query>"))
                    })
                    .map(|(i, _)| {
                        used[i] = true;
                        old_images.get(i).cloned().unwrap_or_default()
                    })
                    .unwrap_or_default();
                mapped.push(img);
            }
        }
        *self.compact_images.lock().unwrap() = mapped;
        let already = matches!(
            self.events.lock().unwrap().last(),
            Some(LogEvent::LlmStream(out)) if out.text == COMPACT_NOTICE
        );
        if !already {
            self.append(LogEvent::LlmStream(dock_base::types::LlmOutput {
                text: COMPACT_NOTICE.into(),
                ..dock_base::types::LlmOutput::default()
            }));
        }
        let from = self.events.lock().unwrap().len();
        *self.compact_from.lock().unwrap() = from;
        *self.compact_prefix.lock().unwrap() = Some(prefix);
        *self.pending_call.lock().unwrap() = None;
        // 锚点量的是压缩**前**的历史。留着它，压缩后的占用还按旧数算，自动压缩
        // 会把自己判成「压了还超」而抑制到下一条用户消息（#154）。这里退回纯估算，
        // 下一次采样再落新锚点（Codex `recompute_token_usage`）。
        *self.context_anchor.lock().unwrap() = None;
        self.rewound.store(false, Ordering::Relaxed);
        self.bump_events_rev();
        self.persist_live();
    }

    fn estimate_tokens(text: &str) -> u64 {
        let mut ascii = 0u64;
        let mut other = 0u64;
        for c in text.chars() {
            if c.is_ascii() {
                ascii += 1;
            } else {
                other += 1;
            }
        }
        other + ascii.saturating_add(3) / 4
    }

    /// Snapshot the live log into the resume list. No-op when it has no
    /// conversation yet (empty, or only bookkeeping — see
    /// [`crate::session::persist::has_conversation`]).
    pub fn archive_current(&self) -> Option<ArchivedSession> {
        let events = self.events();
        if !crate::session::persist::has_conversation(&events) {
            return None;
        }
        self.persist_live();
        let id = self.take_archive_id();
        let title = self
            .live_title()
            .or_else(|| crate::session::persist::first_user_title(&events))
            .unwrap_or_else(|| id.clone());
        let times = self.times();
        let (compact_prefix, compact_from) = self.compact_snapshot();
        let item = ArchivedSession {
            id,
            title,
            events,
            times,
            compact_prefix,
            compact_from,
            preset_id: self.live_preset_id.lock().unwrap().clone(),
            sampling: self.sampling_snapshot(),
            place: self.place_snapshot(),
            sandbox_enabled: self.sandbox_snapshot(),
            lineage: self.lineage(),
        };
        self.write_archived(&item);
        self.archive.lock().unwrap().insert(0, item.clone());
        Some(item)
    }

    pub fn archived(&self) -> Vec<ArchivedSession> {
        self.archive.lock().unwrap().clone()
    }

    /// Replace the live log (Grok `/resume`). Emits the last event so the TUI redraws.
    pub fn restore(&self, id: &str) -> bool {
        let Some(item) = self
            .archive
            .lock()
            .unwrap()
            .iter()
            .find(|s| s.id == id)
            .cloned()
        else {
            return false;
        };
        let mut item = item;
        // 归档里的图是懒加载的引用：恢复成活会话时才读像素（采样、压缩要用）。
        crate::session::attachments::hydrate_events(&mut item.events);
        if let Some(prefix) = item.compact_prefix.as_mut() {
            crate::session::attachments::hydrate_events(prefix);
        }
        let last = item.events.last().cloned();
        let title = item.title.clone();
        // 图片槽按事件重建：恢复出来的会话，采样要看得见用户发过的图
        // （槽是「第 N 条用户消息 ↔ 第 N 组图」，顺序和事件里的一致）。
        let image_rows = user_image_rows(&item.events);
        *self.times.lock().unwrap() = item.times;
        *self.events.lock().unwrap() = item.events;
        *self.user_images.lock().unwrap() = image_rows;
        self.pending_images.lock().unwrap().clear();
        *self.pending_call.lock().unwrap() = None;
        self.rewound.store(false, Ordering::Relaxed);
        self.apply_compact_snapshot(item.compact_prefix, item.compact_from);
        // 锚点是上一个会话的，留着会让刚恢复的小会话一开口就被判超阈值。
        *self.context_anchor.lock().unwrap() = None;
        *self.compaction.lock().unwrap() = None;
        // Old sessions omit preset_id — keep the live preset as-is.
        if let Some(pid) = item.preset_id {
            *self.live_preset_id.lock().unwrap() = Some(pid);
        }
        // 老会话没记模型：这一页的设置照旧。
        if let Some(sampling) = &item.sampling {
            self.apply_sampling(sampling);
        }
        self.apply_place(item.place.as_ref());
        self.apply_sandbox(item.sandbox_enabled);
        *self.lineage.lock().unwrap() = item.lineage;
        self.bump_events_rev();
        *self.ledger.lock().unwrap() = UsageLedger::default();
        if let Some(event) = last {
            self.emit_session(event);
        }
        *self.display_title.lock().unwrap() = Some(title);
        if self.disk_cwd.lock().unwrap().is_some() {
            *self.live_id.lock().unwrap() = item.id;
        }
        self.emit_reset();
        true
    }

    /// Title shown for the live thread. Gateway and `/resume` share this.
    pub fn live_title(&self) -> Option<String> {
        self.display_title
            .lock()
            .unwrap()
            .as_ref()
            .map(|t| t.trim())
            .filter(|t| !t.is_empty())
            .map(|t| t.to_string())
    }

    pub fn set_live_title(&self, title: impl Into<String>) {
        let title = title.into();
        let trimmed = title.trim();
        *self.display_title.lock().unwrap() = if trimmed.is_empty() {
            None
        } else {
            Some(trimmed.chars().take(160).collect())
        };
        self.persist_live();
    }

    pub fn rename_archived(&self, id: &str, title: &str) -> Option<ArchivedSession> {
        let trimmed = title.trim();
        if trimmed.is_empty() {
            return None;
        }
        let title: String = trimmed.chars().take(160).collect();
        let mut archive = self.archive.lock().unwrap();
        let item = archive.iter_mut().find(|s| s.id == id)?;
        item.title = title;
        let saved = item.clone();
        drop(archive);
        if let Some(cwd) = self.disk_cwd.lock().unwrap().clone() {
            let _ = crate::session::persist::save_title(&saved.id, &saved.title, &cwd);
        }
        Some(saved)
    }

    pub fn remove_archived(&self, id: &str) -> Option<ArchivedSession> {
        let mut archive = self.archive.lock().unwrap();
        let idx = archive.iter().position(|s| s.id == id)?;
        let item = archive.remove(idx);
        drop(archive);
        if let Some(cwd) = self.disk_cwd.lock().unwrap().clone() {
            let _ = crate::session::persist::remove(&item.id, &cwd);
        }
        Some(item)
    }

    /// 当前这一份会话在磁盘上的 id（`persist_live` 写的那个），还没落过盘就是
    /// 空串。dashboard 用它把名册里的同一条去重——已经开着的会话不该在「历史」
    /// 里再出现一次。
    pub fn live_session_id(&self) -> String {
        self.live_id.lock().unwrap().clone()
    }

    /// 给上游当会话 id 用的（`prompt_cache_key`、订阅通道的会话路由头）：这一页的
    /// 会话 id；子代理（工作流里的也是）没有落盘 id，用它自己的身份——那就是它的
    /// agent id，唯一、resume 之后也不变。
    ///
    /// 主会话还没有 id 时是空串：`main` 这种身份每个进程都一样，拿它当键等于把
    /// 不相干的会话捆在一起。以前子代理一律是空串，它们的请求不带键也不带路由头，
    /// 在订阅通道上前缀缓存几乎不中。
    pub fn upstream_session_id(&self) -> String {
        let live = self.live_session_id();
        if live.is_empty() && !self.is_main() {
            return self.identity.to_string();
        }
        live
    }

    /// 不落盘的页（侧边聊天的旁问页）也要一个 id，网关按它把这一页当线程寻址。
    /// 只在还没有 id 时给，不挂盘、不建目录。
    pub fn assign_ephemeral_id(&self) {
        let mut live = self.live_id.lock().unwrap();
        if live.is_empty() {
            *live = format!("aside-{}", crate::session::persist::new_id());
        }
    }

    /// 已经有的落盘目录（不新建、不分配 id）：读这一页落过盘的东西（子代理）用。
    pub fn existing_session_dir(&self) -> Option<std::path::PathBuf> {
        let cwd = self.disk_cwd.lock().unwrap().clone()?;
        let live = self.live_id.lock().unwrap().clone();
        (!live.is_empty()).then(|| crate::session::persist::sessions_cwd_dir(&cwd).join(live))
    }

    /// 记忆笔记记来源会话（frontmatter 的 `sessions`）用的写法：这一页的日志目录相对
    /// `sessions/<cwd-key>/` 的路径——主会话是会话 id，子代理是 `<会话 id>/subagents/<agent id>`。
    /// 不分配 id、不建目录；没落盘（旁问页、还没写过盘）是 `None`。
    /// [`crate::session::persist::find_transcript`] 按它找回日志。
    pub(crate) fn transcript_ref(&self) -> Option<String> {
        let dir = self
            .child_dir
            .lock()
            .unwrap()
            .clone()
            .or_else(|| self.existing_session_dir())?;
        let root = dock_base::config::dock_home().join("sessions");
        let parts: Vec<String> = dir
            .strip_prefix(&root)
            .ok()?
            .components()
            .skip(1)
            .map(|c| c.as_os_str().to_string_lossy().into_owned())
            .collect();
        (!parts.is_empty()).then(|| parts.join("/"))
    }

    /// 这一页的日志（`chat_history.jsonl`）落在哪个目录：子代理是父会话目录下的
    /// `subagents/<id>/`（[`Self::attach_child_dir`]），主会话是 [`Self::disk_session_dir`]。
    /// 都没落盘是 `None`。压缩把段文件写在这里，并在摘要里指向这里的原始日志。
    pub(crate) fn transcript_dir(&self) -> Option<std::path::PathBuf> {
        if let Some(dir) = self.child_dir.lock().unwrap().clone() {
            return Some(dir);
        }
        self.disk_session_dir()
    }

    /// `$DOCK_HOME/sessions/<cwd-key>/<id>/` for the live thread, when disk-backed.
    pub fn disk_session_dir(&self) -> Option<std::path::PathBuf> {
        let cwd = self.disk_cwd.lock().unwrap().clone()?;
        let mut live = self.live_id.lock().unwrap();
        if live.is_empty() {
            *live = crate::session::persist::new_id();
        }
        let dir = crate::session::persist::sessions_cwd_dir(&cwd).join(live.as_str());
        let _ = std::fs::create_dir_all(&dir);
        Some(dir)
    }

    fn take_archive_id(&self) -> String {
        if self.disk_cwd.lock().unwrap().is_some() {
            let mut live = self.live_id.lock().unwrap();
            if live.is_empty() {
                *live = crate::session::persist::new_id();
            }
            let id = live.clone();
            *live = crate::session::persist::new_id();
            id
        } else {
            let mut next = self.next_id.lock().unwrap();
            let id = format!("s{next}");
            *next += 1;
            id
        }
    }

    fn write_archived(&self, item: &ArchivedSession) {
        let Some(cwd) = self.disk_cwd.lock().unwrap().clone() else {
            return;
        };
        let _ = crate::session::persist::save(item, &cwd);
    }

    /// 子代理日志写到 `dir`（父会话目录下的 `subagents/<id>/`）。之后每次变化整份重写，
    /// 和会话落盘同一个时机；种进来的历史（`resume_from`）也马上写一份。
    pub fn attach_child_dir(&self, dir: PathBuf) {
        *self.child_dir.lock().unwrap() = Some(dir);
        self.persist_live();
    }

    fn persist_child(&self, dir: &std::path::Path) {
        let events = self.events();
        if events.is_empty() {
            return;
        }
        let (compact_prefix, compact_from) = self.compact_snapshot();
        let _ = crate::session::persist::save_child(
            dir,
            &events,
            &self.times(),
            compact_prefix,
            compact_from,
        );
    }

    fn persist_live(&self) {
        if let Some(dir) = self.child_dir.lock().unwrap().clone() {
            self.persist_child(&dir);
            return;
        }
        let Some(cwd) = self.disk_cwd.lock().unwrap().clone() else {
            return;
        };
        let events = self.events();
        let mut live = self.live_id.lock().unwrap();
        if live.is_empty() {
            *live = crate::session::persist::new_id();
        }
        let id = live.clone();
        drop(live);
        // 空的、或只有后台记账的（见 `has_conversation`）：不写，写过的删掉——
        // 撤回第一条消息后只剩开场提醒，也是这种。
        if !crate::session::persist::has_conversation(&events) {
            let _ = crate::session::persist::remove(&id, &cwd);
            return;
        }
        if crate::session::persist::empty_llm_placeholder(&events) {
            return;
        }
        let title = self
            .live_title()
            .or_else(|| crate::session::persist::first_user_title(&events))
            .unwrap_or_else(|| id.clone());
        let (compact_prefix, compact_from) = self.compact_snapshot();
        let item = ArchivedSession {
            id,
            title,
            events,
            times: self.times(),
            compact_prefix,
            compact_from,
            preset_id: self.live_preset_id.lock().unwrap().clone(),
            sampling: self.sampling_snapshot(),
            place: self.place_snapshot(),
            sandbox_enabled: self.sandbox_snapshot(),
            lineage: self.lineage(),
        };
        let _ = crate::session::persist::save(&item, &cwd);
    }
}

/// 撤回第 `start` 条（一条 `User`）时连带它前面那条插话提示：提示只为那条
/// 消息而写，留着就成了一句没有下文的话。
fn with_steer_note(events: &[LogEvent], start: usize) -> usize {
    match start.checked_sub(1).map(|i| &events[i]) {
        Some(LogEvent::SystemReminder(t)) if t == STEER_REMINDER => start - 1,
        _ => start,
    }
}

/// 开这一轮的那条用户消息：最后一条不是插话的 `User`（插话紧跟在
/// [`STEER_REMINDER`] 后面，并进的是已经在跑的那一轮）。
fn turn_opener(events: &[LogEvent]) -> Option<usize> {
    (0..events.len())
        .rev()
        .find(|&i| matches!(events[i], LogEvent::User(_)) && with_steer_note(events, i) == i)
}

fn inflight_has_output(tail: &[LogEvent]) -> bool {
    tail.iter().any(|e| match e {
        LogEvent::ToolExecute { .. } | LogEvent::SystemReminder(_) => true,
        LogEvent::LlmStream(out) => {
            !out.text.is_empty() || !out.reasoning.is_empty() || !out.tool_calls.is_empty()
        }
        // Notice / TurnEnd 只是给用户看的，不算"这一轮产出过东西"。
        LogEvent::User(_)
        | LogEvent::PreStep
        | LogEvent::Prompt(_)
        | LogEvent::Notice { .. }
        | LogEvent::TurnEnd(_) => false,
    })
}

pub fn sessions() -> Plugin {
    plugin("sessions", Inject::new(), |ctx, _: &()| {
        Ok(Some(ctx.provide(SESSIONS, Sessions::new(ctx.clone()))?))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 自愈重发前弹掉那条失败占位：时间戳跟着弹，之后追加的事件拿的是自己的时间，
    /// 不是前一条的（落盘的 `times` 和事件一一对应）。
    #[tokio::test]
    async fn discarding_the_failed_placeholder_keeps_times_aligned() {
        let sessions = Sessions::new(Context::new());
        sessions.append(LogEvent::User("hi".into()));
        sessions.append(LogEvent::LlmStream(dock_base::types::LlmOutput {
            error: Some("429".into()),
            ..dock_base::types::LlmOutput::default()
        }));
        assert!(sessions.discard_trailing_failed_llm());
        assert_eq!(sessions.times().len(), sessions.events().len());
        sessions.append(LogEvent::SystemReminder("重发前的提醒".into()));
        assert_eq!(sessions.times().len(), sessions.events().len());
    }

    /// fork 的种子：最近一次请求带的那几条历史（不含之后追加的）；前缀锁住后，前导提醒
    /// 不再插到首条用户消息之前，只追加在尾部——抄来的前缀一个字节都不动。
    #[tokio::test]
    async fn fork_head_and_a_locked_prefix_keep_the_copied_history_intact() {
        let ctx = Context::new();
        let parent = Sessions::new(ctx.clone());
        assert!(parent.fork_head().is_none(), "还没采样过");
        parent.append(LogEvent::User("hi".into()));
        let sent = parent.model_history();
        parent.remember_head("SYS", &[], sent.len());
        parent.append(LogEvent::SystemReminder("之后才追加的".into()));
        let head = parent.fork_head().unwrap();
        assert_eq!(head.system, "SYS");
        assert_eq!(head.history, sent, "只带那次请求的历史");

        let child = Sessions::new(Context::new());
        child.seed_with_times(head.history.clone(), Vec::new());
        child.lock_prefix();
        child.insert_preamble(LogEvent::SystemReminder("规约".into()));
        let events = child.events();
        assert_eq!(
            events[..head.history.len()],
            head.history[..],
            "前缀没被插入打乱"
        );
        assert!(
            matches!(events.last(), Some(LogEvent::SystemReminder(t)) if t == "规约"),
            "追加在尾部：{events:?}"
        );

        // 没锁的会话（同样还没有助手消息）：前导提醒照旧插到首条用户消息之前。
        let unlocked = Sessions::new(Context::new());
        unlocked.seed_with_times(head.history.clone(), Vec::new());
        unlocked.insert_preamble(LogEvent::SystemReminder("规约".into()));
        assert!(matches!(&unlocked.events()[0], LogEvent::SystemReminder(t) if t == "规约"));
    }
    use dock_base::types::LogEvent;

    /// Responses 的 reasoning item 只在流收尾时才有，必须由 `finish_llm` 落进
    /// 会话行；漏了就等于整条推理链没存过，下一轮回放不出来。
    #[tokio::test]
    async fn finish_llm_stores_reasoning_items_for_replay() {
        let ctx = Context::new();
        let sessions = Sessions::new(ctx);
        sessions.append(LogEvent::User("go".into()));
        sessions.begin_llm();
        sessions.apply_llm_delta(&dock_base::stream_acc::StreamDelta::Reasoning(
            "plan".into(),
        ));
        sessions.finish_llm(&dock_base::types::LlmOutput {
            text: "answer".into(),
            reasoning: "plan".into(),
            tool_calls: vec![dock_base::types::ToolCall {
                id: "c1".into(),
                name: "bash".into(),
                arguments: "{}".into(),
            }],
            reasoning_items: vec![serde_json::json!({"type":"reasoning","id":"rs_1"})],
            ..dock_base::types::LlmOutput::default()
        });
        let out = sessions
            .model_history()
            .into_iter()
            .find_map(|e| match e {
                LogEvent::LlmStream(o) if !o.tool_calls.is_empty() => Some(o),
                _ => None,
            })
            .expect("assistant turn");
        assert_eq!(out.reasoning, "plan");
        assert_eq!(out.reasoning_items.len(), 1, "原件要落进会话：{out:?}");
        assert_eq!(out.reasoning_items[0]["id"], "rs_1");
    }

    /// 1×1 PNG（当图片用够用了）。
    fn tiny_image() -> dock_base::types::UserImage {
        let png = vec![
            0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48,
            0x44, 0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x02, 0x00, 0x00,
            0x00, 0x90, 0x77, 0x53, 0xde, 0x00, 0x00, 0x00, 0x0c, 0x49, 0x44, 0x41, 0x54, 0x08,
            0xd7, 0x63, 0xf8, 0xff, 0xff, 0x3f, 0x00, 0x05, 0xfe, 0x02, 0xfe, 0xa7, 0x35, 0x81,
            0x84, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
        ];
        dock_base::types::UserImage {
            mime: "image/png".into(),
            data: std::sync::Arc::from(png.into_boxed_slice()),
            width: 1,
            height: 1,
            digest: None,
        }
    }

    fn user_message(text: &str, images: Vec<dock_base::types::UserImage>) -> LogEvent {
        LogEvent::User(dock_base::types::UserMessage {
            text: text.into(),
            images,
        })
    }

    /// 恢复会话后，采样要看得见用户发过的图。
    ///
    /// 采样只读 `user_images` 侧栏（`model_user_images`），事件里的图不算数 ——
    /// 以前恢复时侧栏被填成空行，恢复出来的会话下一轮就把图忘了。
    #[tokio::test]
    async fn restored_session_keeps_user_images_for_sampling() {
        let sessions = Sessions::new(Context::new());
        let img = tiny_image();
        sessions.append(user_message("看这张图", vec![img.clone()]));
        let item = sessions.archive_current().expect("archive");
        sessions.clear();
        assert!(sessions.restore(&item.id));

        let rows = sessions.model_user_images();
        assert_eq!(rows.len(), 1, "{rows:?}");
        assert_eq!(rows[0].len(), 1, "{rows:?}");
        assert_eq!(rows[0][0].data.as_ref(), img.data.as_ref());
    }

    /// 压缩前缀里的图同样要在：压缩过的会话重开后，模型还得看得见那些图。
    #[tokio::test]
    async fn compact_snapshot_keeps_prefix_images() {
        let sessions = Sessions::new(Context::new());
        let img = tiny_image();
        let prefix = vec![user_message("压缩前那张图", vec![img.clone()])];
        sessions.apply_compact_snapshot(Some(prefix), 0);

        let rows = sessions.model_user_images();
        assert_eq!(rows.len(), 1, "{rows:?}");
        assert_eq!(rows[0].len(), 1, "{rows:?}");
        assert_eq!(rows[0][0].data.as_ref(), img.data.as_ref());
    }

    /// 消息自己带了图时，收件箱里排队的那一张要接上，不能凭空丢掉。
    #[tokio::test]
    async fn append_merges_queued_images_with_the_message_ones() {
        let sessions = Sessions::new(Context::new());
        let first = tiny_image();
        let mut second = tiny_image();
        second.mime = "image/jpeg".into();
        sessions.queue_user_images(vec![second.clone()]);
        sessions.append(user_message("两张图", vec![first.clone()]));

        let rows = sessions.user_images();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].len(), 2, "{rows:?}");
        assert_eq!(rows[0][0].data.as_ref(), first.data.as_ref());
        assert_eq!(rows[0][1].data.as_ref(), second.data.as_ref());
    }

    #[tokio::test]
    async fn archive_then_restore() {
        let ctx = Context::new();
        let sessions = Sessions::new(ctx);
        sessions.append(LogEvent::User("hello world".into()));
        let item = sessions.archive_current().expect("non-empty log archives");
        assert_eq!(item.title, "hello world");
        sessions.clear();
        assert!(sessions.events().is_empty());
        assert!(sessions.restore(&item.id));
        assert_eq!(sessions.events().len(), 1);
        assert_eq!(sessions.times().len(), 1);
    }

    #[tokio::test]
    async fn rename_and_remove_archived() {
        let ctx = Context::new();
        let sessions = Sessions::new(ctx);
        sessions.append(LogEvent::User("keep me".into()));
        let item = sessions.archive_current().unwrap();
        let renamed = sessions
            .rename_archived(&item.id, "  new title  ")
            .expect("archived rename");
        assert_eq!(renamed.title, "new title");
        assert_eq!(
            sessions.remove_archived(&item.id).unwrap().title,
            "new title"
        );
        assert!(sessions.archived().is_empty());
        assert!(sessions.rename_archived(&item.id, "gone").is_none());
    }

    #[tokio::test]
    async fn empty_log_does_not_archive() {
        let ctx = Context::new();
        let sessions = Sessions::new(ctx);
        assert!(sessions.archive_current().is_none());
        assert!(sessions.archived().is_empty());
    }

    #[test]
    fn user_addon_appends_hidden_reminder() {
        let root = Context::new();
        let sessions = Sessions::new(root);
        sessions.arm_user_addon("/loop 5m check", "wire instruction");
        sessions.append(LogEvent::User("/loop 5m check".into()));
        let events = sessions.events();
        assert_eq!(events.len(), 2);
        assert!(matches!(&events[0], LogEvent::User(t) if t == "/loop 5m check"));
        assert!(matches!(&events[1], LogEvent::SystemReminder(t) if t == "wire instruction"));
        sessions.arm_user_addon("/loop 1h x", "loop wire");
        sessions.append(LogEvent::User("hello".into()));
        assert_eq!(sessions.events().len(), 3);
        sessions.append(LogEvent::User("/loop 1h x".into()));
        assert!(matches!(
            sessions.events().last(),
            Some(LogEvent::SystemReminder(t)) if t == "loop wire"
        ));
    }

    #[test]
    fn events_rev_bumps_on_append_and_clear() {
        let root = Context::new();
        let sessions = Sessions::new(root);
        assert_eq!(sessions.events_rev(), 0);
        sessions.append(LogEvent::User("a".into()));
        let r1 = sessions.events_rev();
        assert!(r1 > 0);
        assert_eq!(sessions.occupancy_stamp().0, r1);
        sessions.append(LogEvent::User("b".into()));
        assert!(sessions.events_rev() > r1);
        sessions.clear();
        assert!(sessions.events_rev() > r1);
        sessions.with_log(|events, _| assert!(events.is_empty()));
    }

    #[tokio::test]
    async fn llm_deltas_patch_the_same_event() {
        let ctx = Context::new();
        let sessions = Sessions::new(ctx);
        sessions.begin_llm();
        sessions.apply_llm_delta(&dock_base::stream_acc::StreamDelta::Text("Hel".into()));
        sessions.apply_llm_delta(&dock_base::stream_acc::StreamDelta::Text("lo".into()));
        sessions.finish_llm(&dock_base::types::LlmOutput {
            text: "Hello".into(),
            ..dock_base::types::LlmOutput::default()
        });
        assert_eq!(sessions.events().len(), 1);
        match &sessions.events()[0] {
            LogEvent::LlmStream(out) => assert_eq!(out.text, "Hello"),
            other => panic!("{other:?}"),
        }
    }

    /// 流到一半来了一张只给人看的卡（工作流的上报 / 收尾卡是异步追加的）：这一次采样
    /// 的正文和工具调用照样落进那一格，工具结果有对应的调用，下一轮回放得出来。
    ///
    /// 以前只认「最后一条」：卡片一插进来，那一格就一直是空的，工具照样跑了，结果
    /// 却成了孤儿，回放时被丢掉（实测一次 `/code-review`：收尾卡插在那一格后面，
    /// 模型最后回答「输出被截断、无法确认测试是否通过」）。
    #[tokio::test]
    async fn a_notice_mid_stream_does_not_orphan_the_tool_call() {
        use dock_base::stream_acc::StreamDelta;
        use dock_base::types::{LlmOutput, NoticeKind, ToolCall};
        let ctx = Context::new();
        let sessions = Sessions::new(ctx);
        sessions.append(LogEvent::User("review".into()));
        sessions.begin_llm();
        sessions.apply_llm_delta(&StreamDelta::Reasoning("看一下".into()));
        sessions.append(LogEvent::Notice {
            kind: NoticeKind::WorkflowDone,
            title: "工作流 code-review · 完成".into(),
            body: "findings: 0".into(),
        });
        sessions.apply_llm_delta(&StreamDelta::Text("读一下测试输出".into()));
        let call = ToolCall {
            id: "call_1".into(),
            name: "read_file".into(),
            arguments: "{}".into(),
        };
        sessions.finish_llm(&LlmOutput {
            tool_calls: vec![call.clone()],
            ..LlmOutput::default()
        });

        let events = sessions.events();
        match &events[1] {
            LogEvent::LlmStream(out) => {
                assert_eq!(out.text, "读一下测试输出");
                assert_eq!(out.reasoning, "看一下");
                assert_eq!(out.tool_calls, vec![call]);
            }
            other => panic!("那一格该是这次采样：{other:?}"),
        }
        assert!(
            matches!(events[2], LogEvent::Notice { .. }),
            "卡片留在它到达的位置：{events:?}"
        );
        // 卡片不进模型历史，调用照样在：下一轮回放时工具结果有主。
        let history = sessions.model_history();
        assert!(
            history
                .iter()
                .any(|e| matches!(e, LogEvent::LlmStream(out) if out.tool_calls.len() == 1)),
            "{history:?}"
        );
    }

    /// 流式途中来了张卡、随后这一步什么都没产出就被停下：空着的那一格照样弹掉，
    /// 卡片留着。以前只看最后一条，卡片压在上面时空格留在记录里。
    #[tokio::test]
    async fn sealing_drops_an_empty_slot_under_a_notice() {
        use dock_base::types::NoticeKind;
        let ctx = Context::new();
        let sessions = Sessions::new(ctx);
        sessions.append(LogEvent::User("review".into()));
        sessions.begin_llm();
        sessions.append(LogEvent::Notice {
            kind: NoticeKind::WorkflowReport,
            title: "code-review · reviewer 上报".into(),
            body: "findings: 0".into(),
        });
        sessions.seal_incomplete_tool_calls();

        let events = sessions.events();
        assert!(
            !events.iter().any(|e| matches!(e, LogEvent::LlmStream(_))),
            "空格该弹掉：{events:?}"
        );
        assert!(
            matches!(events.last(), Some(LogEvent::Notice { .. })),
            "卡片留着：{events:?}"
        );
        assert_eq!(sessions.times().len(), events.len(), "时刻跟着事件对齐");
    }

    /// 工具参数的片段按调用编号推给界面，不进日志；同一个调用按间隔节流（攒着的拼进
    /// 下一段）；每次采样从 0 重新数。
    #[tokio::test]
    async fn tool_input_deltas_are_pushed_but_not_logged() {
        use dock_base::stream_acc::StreamDelta;
        let root = Context::new();
        let seen = Arc::new(Mutex::new(Vec::<(String, String, u32, String)>::new()));
        let _sub = {
            let seen = seen.clone();
            root.on(SESSION_TOOL_INPUT, move |e: &PageToolInput| {
                seen.lock().unwrap().push((
                    e.call_id.clone(),
                    e.name.clone(),
                    e.chunk,
                    e.delta.clone(),
                ));
            })
            .unwrap()
        };
        let sessions = Sessions::new(root.clone());
        let input = |id: &str, delta: &str| StreamDelta::ToolInput {
            index: 0,
            id: id.into(),
            name: "mcp_canvas__canvas_edit".into(),
            delta: delta.into(),
        };
        sessions.begin_llm();
        // 第一段马上推；紧跟着的先攒着，过了节流间隔和下一段一起推。
        sessions.apply_llm_delta(&input("c1", r#"{"add":["#));
        sessions.apply_llm_delta(&input("c1", "{},"));
        assert_eq!(seen.lock().unwrap().len(), 1, "紧跟着的一段先攒着");
        std::thread::sleep(TOOL_INPUT_EMIT_EVERY + std::time::Duration::from_millis(10));
        sessions.apply_llm_delta(&input("c1", "{}]}"));
        // 流到一半，日志里那条 LlmStream 还没有任何工具调用。
        match sessions.events().last() {
            Some(LogEvent::LlmStream(out)) => assert!(out.tool_calls.is_empty()),
            other => panic!("{other:?}"),
        }
        // 下一次采样：同一个 id 从 0 重新数（各家缺 id 时都叫 call-N）。
        sessions.begin_llm();
        sessions.apply_llm_delta(&input("c1", "{}"));
        let tool = "mcp_canvas__canvas_edit".to_string();
        assert_eq!(
            *seen.lock().unwrap(),
            [
                ("c1".into(), tool.clone(), 0, r#"{"add":["#.into()),
                ("c1".into(), tool.clone(), 1, "{},{}]}".into()),
                ("c1".into(), tool, 0, "{}".into()),
            ]
        );
        // 子代理（不发会话事件的页）不推。
        seen.lock().unwrap().clear();
        let child = Sessions::isolated(root);
        child.begin_llm();
        child.apply_llm_delta(&input("c9", "{}"));
        assert!(seen.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn official_usage_accumulates_on_the_ledger() {
        let ctx = Context::new();
        let sessions = Sessions::new(ctx);
        let mut tokens = dock_base::usage::TokenUsage {
            prompt_tokens: 100,
            completion_tokens: 10,
            cached_prompt_tokens: 40,
            reasoning_tokens: 3,
            ..dock_base::usage::TokenUsage::default()
        };
        sessions.begin_llm();
        sessions.apply_llm_delta(&dock_base::stream_acc::StreamDelta::Usage {
            tokens: dock_base::usage::TokenUsage {
                prompt_tokens: 80,
                ..dock_base::usage::TokenUsage::default()
            },
            official: false,
            model: String::new(),
            cost_usd_ticks: None,
        });
        sessions.apply_llm_delta(&dock_base::stream_acc::StreamDelta::Usage {
            tokens: tokens.clone(),
            official: true,
            model: "grok-4".into(),
            cost_usd_ticks: Some(70),
        });
        sessions.finish_llm(&dock_base::types::LlmOutput::default());
        assert_eq!(sessions.ledger().totals.model_calls, 1);
        assert_eq!(sessions.ledger().totals.input_tokens, 100);
        assert_eq!(sessions.ledger().totals.cached_read_tokens, 40);
        assert_eq!(sessions.ledger().totals.reasoning_tokens, 3);
        assert_eq!(sessions.usage().prompt, 100);
        assert!(sessions.usage().official);

        tokens.prompt_tokens = 50;
        tokens.completion_tokens = 5;
        tokens.cached_prompt_tokens = 10;
        tokens.reasoning_tokens = 1;
        sessions.begin_llm();
        sessions.apply_llm_delta(&dock_base::stream_acc::StreamDelta::Usage {
            tokens,
            official: true,
            model: "grok-4".into(),
            cost_usd_ticks: None,
        });
        sessions.finish_llm(&dock_base::types::LlmOutput::default());
        let u = sessions.prompt_usage();
        assert_eq!(u.totals.input_tokens, 150);
        assert_eq!(u.totals.output_tokens, 15);
        assert_eq!(u.totals.cached_read_tokens, 50);
        assert_eq!(u.totals.reasoning_tokens, 4);
        assert_eq!(u.num_turns, 2);
        assert!(u.totals.cost_is_partial);
        assert!(u.totals.cost_usd_ticks.is_none());

        sessions.clear();
        assert_eq!(sessions.ledger().totals.model_calls, 0);
    }

    #[tokio::test]
    async fn estimate_usage_does_not_hit_the_ledger() {
        let ctx = Context::new();
        let sessions = Sessions::new(ctx);
        sessions.begin_llm();
        sessions.apply_llm_delta(&dock_base::stream_acc::StreamDelta::Usage {
            tokens: dock_base::usage::TokenUsage {
                prompt_tokens: 12,
                ..dock_base::usage::TokenUsage::default()
            },
            official: false,
            model: String::new(),
            cost_usd_ticks: None,
        });
        sessions.finish_llm(&dock_base::types::LlmOutput::default());
        assert_eq!(sessions.ledger().totals.model_calls, 0);
        assert_eq!(sessions.usage().prompt, 12);
        assert!(!sessions.usage().official);
    }

    #[tokio::test]
    async fn subagent_ledger_folds_without_bumping_turns() {
        let ctx = Context::new();
        let parent = Sessions::new(ctx.clone());
        let child = Sessions::isolated(ctx);
        child.begin_llm();
        child.apply_llm_delta(&dock_base::stream_acc::StreamDelta::Usage {
            tokens: dock_base::usage::TokenUsage {
                prompt_tokens: 5,
                completion_tokens: 1,
                ..dock_base::usage::TokenUsage::default()
            },
            official: true,
            model: "child-model".into(),
            cost_usd_ticks: None,
        });
        child.finish_llm(&dock_base::types::LlmOutput::default());
        parent.fold_subagent_ledger(&child.ledger());
        assert_eq!(parent.ledger().main_loop_model_calls, 0);
        assert_eq!(parent.ledger().totals.model_calls, 1);
        assert_eq!(parent.ledger().totals.input_tokens, 5);
        assert_eq!(parent.ledger().by_model["child-model"].input_tokens, 5);
    }

    fn three_turns(sessions: &Sessions) {
        for (user, reply) in [("one", "r1"), ("two", "r2"), ("three", "r3")] {
            sessions.append(LogEvent::User(user.into()));
            sessions.append(LogEvent::LlmStream(dock_base::types::LlmOutput {
                text: reply.into(),
                ..dock_base::types::LlmOutput::default()
            }));
        }
    }

    /// 撤回任意一条：它和之后的全部删掉，正文和图片还回来，时间戳 / 图片行跟着对齐。
    /// 后面有模型输出也照撤（`rewind_inflight_user` 在这种情况下拒绝）。
    #[tokio::test]
    async fn rewind_to_user_truncates_from_that_message() {
        let sessions = Sessions::new(Context::new());
        sessions.queue_user_images(vec![dock_base::types::UserImage {
            digest: None,
            mime: "image/png".into(),
            data: std::sync::Arc::from(vec![1u8, 2, 3]),
            width: 1,
            height: 1,
        }]);
        three_turns(&sessions);
        assert!(
            sessions.rewind_inflight_user().is_none(),
            "最后一轮有输出，旧撤回不动"
        );
        let (text, images) = sessions.rewind_to_user(0).expect("第 1 条能撤");
        assert_eq!(text, "one");
        assert_eq!(images.len(), 1, "第 1 条带的图要还回来");
        assert!(sessions.events().is_empty(), "{:?}", sessions.events());
        assert!(sessions.times().is_empty());
        assert!(sessions.user_images().is_empty());
        assert!(sessions.rewind_to_user(0).is_none(), "没有第 1 条了");

        three_turns(&sessions);
        let (text, _) = sessions.rewind_to_user(2).unwrap();
        assert_eq!(text, "three");
        assert_eq!(sessions.events().len(), 4);
        assert_eq!(sessions.times().len(), 4);
        assert_eq!(sessions.user_images().len(), 2);
        assert!(sessions.rewind_to_user(5).is_none());
    }

    /// 撤回点早于压缩：摘要里有被删掉的内容，压缩作废，模型历史回到完整日志。
    /// 撤回点在压缩之后：压缩留着。
    #[tokio::test]
    async fn rewind_to_user_drops_a_compaction_it_reaches_into() {
        let sessions = Sessions::new(Context::new());
        three_turns(&sessions);
        sessions.replace_compacted(vec![LogEvent::SystemReminder("summary".into())]);
        sessions.append(LogEvent::User("four".into()));
        sessions.append(LogEvent::LlmStream(dock_base::types::LlmOutput {
            text: "r4".into(),
            ..dock_base::types::LlmOutput::default()
        }));

        sessions.rewind_to_user(3).unwrap();
        let history = sessions.model_history();
        assert!(
            matches!(&history[0], LogEvent::SystemReminder(t) if t == "summary"),
            "撤回点在压缩之后，摘要留着：{history:?}"
        );

        sessions.rewind_to_user(1).unwrap();
        let history = sessions.model_history();
        assert!(
            !history
                .iter()
                .any(|e| matches!(e, LogEvent::SystemReminder(t) if t == "summary")),
            "摘要概括了被删掉的轮次，必须作废：{history:?}"
        );
        assert!(
            matches!(&history[0], LogEvent::User(t) if t == "one"),
            "{history:?}"
        );
    }

    /// 分叉快照截到第 n 轮结束：下一条用户消息（连同它前面的插话提示）之前；种进新会话
    /// 后两边各走各的。压缩点不晚于分叉点才带上压缩。
    #[tokio::test]
    async fn fork_snapshot_cuts_after_that_turn_and_keeps_an_earlier_compaction() {
        let source = Sessions::new(Context::new());
        three_turns(&source);
        assert!(Sessions::new(Context::new()).fork_snapshot(None).is_none());
        assert!(source.fork_snapshot(Some(3)).is_none(), "没有第 4 条");

        let whole = source.fork_snapshot(None).unwrap();
        assert!(whole.whole);
        assert_eq!(whole.events.len(), 6);
        let last = source.fork_snapshot(Some(2)).unwrap();
        assert!(last.whole, "截到最后一轮就是整份");

        let first = source.fork_snapshot(Some(0)).unwrap();
        assert!(!first.whole);
        assert_eq!(first.events.len(), 2);
        assert_eq!(first.times.len(), 2);
        assert!(matches!(&first.events[1], LogEvent::LlmStream(out) if out.text == "r1"));

        // 第 4 条是插话：提示属于下一轮，截在提示之前。
        source.append(LogEvent::SystemReminder(STEER_REMINDER.into()));
        source.append(LogEvent::User("four".into()));
        let through_three = source.fork_snapshot(Some(2)).unwrap();
        assert_eq!(through_three.events.len(), 6, "{:?}", through_three.events);

        // 压缩在第 3 轮之后：截到第 3 轮带不上（摘要概括了不该带的），截到最后带上。
        source.replace_compacted(vec![LogEvent::SystemReminder("summary".into())]);
        source.append(LogEvent::User("five".into()));
        assert!(source
            .fork_snapshot(Some(2))
            .unwrap()
            .compact_prefix
            .is_none());
        let fork = Sessions::new(Context::new());
        fork.seed_fork(source.fork_snapshot(None).unwrap());
        assert_eq!(fork.events(), source.events());
        assert_eq!(fork.model_history(), source.model_history());
        assert!(
            matches!(&fork.model_history()[0], LogEvent::SystemReminder(t) if t == "summary"),
            "{:?}",
            fork.model_history()
        );

        fork.append(LogEvent::User("only in fork".into()));
        assert_eq!(
            source.events().len() + 1,
            fork.events().len(),
            "来源不受影响"
        );
    }

    #[tokio::test]
    async fn rewind_inflight_user_drops_user_without_output() {
        let ctx = Context::new();
        let sessions = Sessions::new(ctx);
        sessions.append(LogEvent::User("keep".into()));
        sessions.append(LogEvent::LlmStream(dock_base::types::LlmOutput {
            text: "reply".into(),
            ..dock_base::types::LlmOutput::default()
        }));
        sessions.append(LogEvent::User("undo me".into()));
        sessions.append(LogEvent::PreStep);
        sessions.begin_llm();
        let restored = sessions
            .rewind_inflight_user()
            .expect("no-output user rewinds");
        assert_eq!(restored.0, "undo me");
        assert_eq!(sessions.events().len(), 2);
        match &sessions.events()[0] {
            LogEvent::User(t) => assert_eq!(t, "keep"),
            other => panic!("{other:?}"),
        }
        assert!(sessions.rewind_inflight_user().is_none());
    }

    #[tokio::test]
    async fn rewind_skips_once_assistant_text_arrives() {
        let ctx = Context::new();
        let sessions = Sessions::new(ctx);
        sessions.append(LogEvent::User("keep me".into()));
        sessions.begin_llm();
        sessions.apply_llm_delta(&dock_base::stream_acc::StreamDelta::Text("Hi".into()));
        assert!(sessions.last_turn_has_output());
        assert!(sessions.rewind_inflight_user().is_none());
        assert_eq!(sessions.events().len(), 2);
    }

    #[tokio::test]
    async fn rewind_allows_error_only_llm_stream() {
        let ctx = Context::new();
        let sessions = Sessions::new(ctx);
        sessions.append(LogEvent::User("retry me".into()));
        sessions.append(LogEvent::LlmStream(dock_base::types::LlmOutput {
            error: Some("llm request failed: boom".into()),
            ..dock_base::types::LlmOutput::default()
        }));
        assert!(!sessions.last_turn_has_output());
        let restored = sessions
            .rewind_inflight_user()
            .expect("error-only stream does not block undo");
        assert_eq!(restored.0, "retry me");
        assert!(sessions.events().is_empty());
    }

    /// `has_undoable_send` 是底栏每帧问的那个谓词，必须和真正执行的
    /// `rewind_inflight_user` 同进退——否则会出现「写着 Esc:undo，按下去没反应」。
    #[tokio::test]
    async fn has_undoable_send_matches_rewind_outcome() {
        let ctx = Context::new();
        let sessions = Sessions::new(ctx);

        // 空会话：没得撤。
        assert!(!sessions.has_undoable_send());

        // 只有用户消息：可撤。
        sessions.append(LogEvent::User("retry me".into()));
        assert!(sessions.has_undoable_send());

        // 只有 error 的那一轮不算输出：仍可撤。
        sessions.append(LogEvent::LlmStream(dock_base::types::LlmOutput {
            error: Some("llm stream failed: boom".into()),
            ..dock_base::types::LlmOutput::default()
        }));
        assert!(sessions.has_undoable_send());

        // 有正文之后：撤不动，两个判定要一致。
        sessions.append(LogEvent::LlmStream(dock_base::types::LlmOutput {
            text: "ok".into(),
            ..dock_base::types::LlmOutput::default()
        }));
        assert!(!sessions.has_undoable_send());
        assert!(sessions.rewind_inflight_user().is_none());

        // 谓词说能撤，执行就得真能撤。
        let sessions2 = Sessions::new(Context::new());
        sessions2.append(LogEvent::User("undo me".into()));
        assert!(sessions2.has_undoable_send());
        assert_eq!(sessions2.rewind_inflight_user().unwrap().0, "undo me");
        assert!(!sessions2.has_undoable_send(), "撤完就不该再说能撤");
    }

    #[tokio::test]
    async fn rewind_blocks_when_assistant_text_is_present() {
        let ctx = Context::new();
        let sessions = Sessions::new(ctx);
        sessions.append(LogEvent::User("keep".into()));
        sessions.append(LogEvent::LlmStream(dock_base::types::LlmOutput {
            text: "ok".into(),
            ..dock_base::types::LlmOutput::default()
        }));
        assert!(sessions.last_turn_has_output());
        assert!(sessions.rewind_inflight_user().is_none());
        assert_eq!(sessions.events().len(), 2);
    }

    #[tokio::test]
    async fn seal_inserts_interrupted_results_before_following_user() {
        let ctx = Context::new();
        let sessions = Sessions::new(ctx);
        sessions.append(LogEvent::User("hi".into()));
        sessions.append(LogEvent::LlmStream(dock_base::types::LlmOutput {
            tool_calls: vec![
                dock_base::types::ToolCall {
                    id: "c1".into(),
                    name: "bash".into(),
                    arguments: "{}".into(),
                },
                dock_base::types::ToolCall {
                    id: "c2".into(),
                    name: "read".into(),
                    arguments: "{}".into(),
                },
            ],
            ..dock_base::types::LlmOutput::default()
        }));
        sessions.append(LogEvent::ToolExecute {
            id: "c1".into(),
            name: "bash".into(),
            arguments: "{}".into(),
            content: "ok".into(),

            images: Vec::new(),
            is_error: false,
        });
        sessions.append(LogEvent::User("follow-up".into()));
        sessions.seal_incomplete_tool_calls();
        let events = sessions.events();
        match &events[2] {
            LogEvent::ToolExecute { id, content, .. } => {
                assert_eq!(id, "c1");
                assert_eq!(content, "ok");
            }
            other => panic!("{other:?}"),
        }
        match &events[3] {
            LogEvent::ToolExecute { id, content, .. } => {
                assert_eq!(id, "c2");
                assert_eq!(content, dock_base::types::INTERRUPTED_TOOL_RESULT);
            }
            other => panic!("{other:?}"),
        }
        match &events[4] {
            LogEvent::User(t) => assert_eq!(t, "follow-up"),
            other => panic!("{other:?}"),
        }
    }

    /// 工具跑着的时候落进来的只给人看的 `Notice`（组员互发、授权说明）夹在调用和结果之间：
    /// 它不进模型历史，补结果时不能当成「结果到此为止」。以前扫到它就停，下一轮开头给
    /// 已经有结果的调用又补一条「已中断。」——同一个调用两条结果，模型还看到它被中断了。
    #[tokio::test]
    async fn seal_looks_past_notices_between_a_call_and_its_result() {
        let ctx = Context::new();
        let sessions = Sessions::new(ctx);
        sessions.append(LogEvent::User("hi".into()));
        sessions.append(LogEvent::LlmStream(dock_base::types::LlmOutput {
            tool_calls: vec![
                dock_base::types::ToolCall {
                    id: "c1".into(),
                    name: "send_message".into(),
                    arguments: "{}".into(),
                },
                dock_base::types::ToolCall {
                    id: "c2".into(),
                    name: "read".into(),
                    arguments: "{}".into(),
                },
            ],
            ..dock_base::types::LlmOutput::default()
        }));
        sessions.append(dock_base::types::agent_message_notice("a", "b", "hi"));
        sessions.append(LogEvent::ToolExecute {
            id: "c1".into(),
            name: "send_message".into(),
            arguments: "{}".into(),
            content: "delivered".into(),
            images: Vec::new(),
            is_error: false,
        });
        sessions.seal_incomplete_tool_calls();
        let results: Vec<(String, String)> = sessions
            .events()
            .iter()
            .filter_map(|e| match e {
                LogEvent::ToolExecute { id, content, .. } => Some((id.clone(), content.clone())),
                _ => None,
            })
            .collect();
        assert_eq!(
            results,
            [
                ("c1".to_string(), "delivered".to_string()),
                (
                    "c2".to_string(),
                    dock_base::types::INTERRUPTED_TOOL_RESULT.to_string()
                ),
            ],
            "有结果的不补，缺的照补、排在已有结果后面"
        );
    }

    #[tokio::test]
    async fn seal_drops_trailing_empty_llm_stream() {
        let ctx = Context::new();
        let sessions = Sessions::new(ctx);
        sessions.append(LogEvent::User("hi".into()));
        sessions.begin_llm();
        sessions.seal_incomplete_tool_calls();
        assert_eq!(sessions.events().len(), 1);
    }

    #[tokio::test]
    async fn compact_keeps_pager_log_and_shortens_model_history() {
        let ctx = Context::new();
        let sessions = Sessions::new(ctx);
        sessions.append(LogEvent::User("first".into()));
        sessions.append(LogEvent::ToolExecute {
            id: "c1".into(),
            name: "read_file".into(),
            arguments: "{}".into(),
            content: "secret body".into(),

            images: Vec::new(),
            is_error: false,
        });
        sessions.append(LogEvent::User("second".into()));
        let prefix = vec![
            LogEvent::User("first".into()),
            LogEvent::SystemReminder("summary of earlier turns".into()),
            LogEvent::LlmStream(dock_base::types::LlmOutput {
                text: dock_base::types::COMPACT_NOTICE.into(),
                ..dock_base::types::LlmOutput::default()
            }),
        ];
        sessions.replace_compacted(prefix);
        let display = sessions.events();
        assert!(
            display.iter().any(|e| matches!(
                e,
                LogEvent::ToolExecute { content, .. } if content.contains("secret body")
            )),
            "{display:?}"
        );
        assert!(display.iter().any(|e| matches!(
            e,
            LogEvent::LlmStream(o) if o.text == dock_base::types::COMPACT_NOTICE
        )));
        let model = sessions.model_history();
        assert!(!model.iter().any(|e| matches!(
            e,
            LogEvent::ToolExecute { content, .. } if content.contains("secret body")
        )));
        assert!(model.iter().any(|e| matches!(
            e,
            LogEvent::SystemReminder(t) if t.contains("summary of earlier")
        )));
        sessions.append(LogEvent::User("after compact".into()));
        assert!(sessions.events().iter().any(|e| matches!(
            e,
            LogEvent::User(t) if t == "after compact"
        )));
        assert!(sessions.model_history().iter().any(|e| matches!(
            e,
            LogEvent::User(t) if t == "after compact"
        )));
    }

    #[tokio::test]
    async fn notice_stays_on_the_pager_and_out_of_model_history() {
        let ctx = Context::new();
        let sessions = Sessions::new(ctx);
        sessions.append(LogEvent::User("hi".into()));
        sessions.append(LogEvent::Notice {
            kind: dock_base::types::NoticeKind::WorkflowReport,
            title: "deep-research · planner 上报".into(),
            body: "阶段性结论".into(),
        });
        let pager = sessions.events();
        assert!(
            pager.iter().any(|e| matches!(
                e,
                LogEvent::Notice { title, .. } if title.contains("planner")
            )),
            "{pager:?}"
        );
        let model = sessions.model_history();
        assert!(
            !model.iter().any(|e| matches!(e, LogEvent::Notice { .. })),
            "Notice 进了模型历史就会把主线程叫醒：{model:?}"
        );
        assert!(model
            .iter()
            .any(|e| matches!(e, LogEvent::User(t) if t == "hi")));
    }

    /// 前导只在「什么都还没发」时往前插；发过之后退回追加，已发出的前缀一字节
    /// 不动。时间戳跟着事件一起插，两张表始终对齐。
    #[tokio::test]
    async fn preamble_goes_first_only_until_something_is_sent() {
        let ctx = Context::new();
        let sessions = Sessions::new(ctx);
        sessions.append(LogEvent::User("hi".into()));
        sessions.append(LogEvent::PreStep);
        sessions.insert_preamble(LogEvent::SystemReminder("rules".into()));
        sessions.insert_preamble(LogEvent::SystemReminder("memory".into()));
        assert_eq!(
            sessions.kinds(),
            ["system-reminder", "system-reminder", "user", "pre-step"],
            "还没发过：排在首条用户消息之前，且保持插入顺序"
        );
        assert!(matches!(
            &sessions.events()[..2],
            [LogEvent::SystemReminder(a), LogEvent::SystemReminder(b)]
                if a == "rules" && b == "memory"
        ));
        assert_eq!(sessions.times().len(), sessions.events().len());

        sessions.append(LogEvent::LlmStream(dock_base::types::LlmOutput {
            text: "ok".into(),
            ..Default::default()
        }));
        sessions.insert_preamble(LogEvent::SystemReminder("rules v2".into()));
        assert!(
            matches!(sessions.events().last(), Some(LogEvent::SystemReminder(t)) if t == "rules v2"),
            "发过之后要追加在尾部：{:?}",
            sessions.kinds()
        );
        assert_eq!(sessions.times().len(), sessions.events().len());
    }

    /// 还没有用户消息时：前导块追加在尾部，位置仍在将来那条用户消息之前，标
    /// `preamble = true`；用户消息到了之后的再插，照样插到它前面。
    #[tokio::test]
    async fn a_preamble_before_any_user_message_is_still_marked_preamble() {
        let root = Context::new();
        let seen = Arc::new(Mutex::new(Vec::<(String, bool)>::new()));
        let _sub = {
            let seen = seen.clone();
            root.on(SESSION_PAGE_EVENT, move |e: &PageLogEvent| {
                if let LogEvent::SystemReminder(t) = &*e.event {
                    seen.lock().unwrap().push((t.clone(), e.preamble));
                }
            })
            .unwrap()
        };
        let sessions = Sessions::new(root.clone());
        sessions.insert_preamble(LogEvent::SystemReminder("boot".into()));
        sessions.append(LogEvent::User("hi".into()));
        sessions.insert_preamble(LogEvent::SystemReminder("rules".into()));
        assert_eq!(
            sessions.kinds(),
            ["system-reminder", "system-reminder", "user"]
        );
        assert!(matches!(
            &sessions.events()[..2],
            [LogEvent::SystemReminder(a), LogEvent::SystemReminder(b)]
                if a == "boot" && b == "rules"
        ));
        assert_eq!(sessions.times().len(), sessions.events().len());
        assert_eq!(
            *seen.lock().unwrap(),
            [("boot".to_string(), true), ("rules".to_string(), true)]
        );
    }

    /// 真插到前面的那几条在 `session/page-event` 上带 `preamble = true`；发过之后
    /// 退回追加的、以及普通追加的都是 `false`。
    #[tokio::test]
    async fn page_events_mark_which_reminders_were_inserted_as_preamble() {
        let root = Context::new();
        let seen = Arc::new(Mutex::new(Vec::<(String, bool)>::new()));
        let _sub = {
            let seen = seen.clone();
            root.on(SESSION_PAGE_EVENT, move |e: &PageLogEvent| {
                if let LogEvent::SystemReminder(t) = &*e.event {
                    seen.lock().unwrap().push((t.clone(), e.preamble));
                }
            })
            .unwrap()
        };
        let sessions = Sessions::new(root.clone());
        sessions.append(LogEvent::User("hi".into()));
        sessions.insert_preamble(LogEvent::SystemReminder("rules".into()));
        sessions.append(LogEvent::SystemReminder("mcp".into()));
        sessions.append(LogEvent::LlmStream(dock_base::types::LlmOutput {
            text: "ok".into(),
            ..Default::default()
        }));
        sessions.insert_preamble(LogEvent::SystemReminder("rules v2".into()));
        assert_eq!(
            *seen.lock().unwrap(),
            [
                ("rules".to_string(), true),
                ("mcp".to_string(), false),
                ("rules v2".to_string(), false),
            ]
        );
    }

    /// 每条会话事件发两份：带页身份的 `session/page-event`，和载荷不变的老
    /// `session/event`（Rhai `host.on` 的契约）。子代理的隔离日志两份都不发。
    #[tokio::test]
    async fn events_are_tagged_with_their_page() {
        let root = Context::new();
        let tagged = Arc::new(Mutex::new(Vec::<(String, LogEvent)>::new()));
        let plain = Arc::new(Mutex::new(Vec::<LogEvent>::new()));
        let _a = {
            let tagged = tagged.clone();
            root.on(SESSION_PAGE_EVENT, move |e: &PageLogEvent| {
                tagged
                    .lock()
                    .unwrap()
                    .push((e.page.to_string(), (*e.event).clone()));
            })
            .unwrap()
        };
        let _b = {
            let plain = plain.clone();
            root.on(SESSION_EVENT, move |e: &LogEvent| {
                plain.lock().unwrap().push(e.clone());
            })
            .unwrap()
        };
        let page = root.isolate("sessions");
        Sessions::tab(page.clone(), 2).append(LogEvent::User("二".into()));
        Sessions::new(root.clone()).append(LogEvent::User("一".into()));
        Sessions::isolated(root.clone()).append(LogEvent::User("孩子".into()));

        let tagged = tagged.lock().unwrap();
        let pages: Vec<&str> = tagged.iter().map(|(p, _)| p.as_str()).collect();
        assert_eq!(pages, ["main#2", "main"]);
        assert!(matches!(&tagged[0].1, LogEvent::User(t) if t == "二"));
        assert_eq!(plain.lock().unwrap().len(), 2, "老事件照发、载荷不变");
    }

    /// 一轮结束记进会话（随它落盘），但不进模型历史。模型请求失败不是 `Err`，
    /// 循环照常收尾成 Completed——以本轮最后一次采样为准改记成失败；上一轮的
    /// 错误不沿用。
    #[tokio::test]
    async fn end_turn_records_the_outcome_and_folds_in_sampling_errors() {
        let sessions = Sessions::tab(Context::new().isolate("sessions"), 1);
        let turn_ends = |s: &Sessions| {
            s.events()
                .into_iter()
                .filter_map(|e| match e {
                    LogEvent::TurnEnd(status) => Some(status),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        sessions.append(LogEvent::User("hi".into()));
        sessions.append(LogEvent::LlmStream(dock_base::types::LlmOutput {
            error: Some("HTTP 404 model not found".into()),
            ..dock_base::types::LlmOutput::default()
        }));
        sessions.end_turn(TurnEndStatus::Completed);
        sessions.append(LogEvent::User("again".into()));
        sessions.append(LogEvent::LlmStream(dock_base::types::LlmOutput {
            error: Some("transient".into()),
            ..dock_base::types::LlmOutput::default()
        }));
        sessions.append(LogEvent::LlmStream(dock_base::types::LlmOutput {
            text: "ok".into(),
            ..dock_base::types::LlmOutput::default()
        }));
        sessions.end_turn(TurnEndStatus::Completed);
        sessions.append(LogEvent::User("stop".into()));
        sessions.append(LogEvent::LlmStream(dock_base::types::LlmOutput {
            text: "partial".into(),
            ..dock_base::types::LlmOutput::default()
        }));
        sessions.end_turn(TurnEndStatus::Cancelled);

        assert_eq!(
            turn_ends(&sessions),
            [
                TurnEndStatus::Failed("HTTP 404 model not found".into()),
                TurnEndStatus::Completed,
                TurnEndStatus::Cancelled,
            ]
        );
        assert!(
            !sessions
                .model_history()
                .iter()
                .any(|e| matches!(e, LogEvent::TurnEnd(_))),
            "TurnEnd 进了模型历史"
        );
    }

    /// 被停止、而且已经说了一半 / 跑过工具的一轮：末尾记一条停止提示（进模型
    /// 历史），模型下一条消息时知道上一轮是被有意打断的，不是正常收尾。什么都
    /// 还没产出的、正常结束的，都不记。
    #[tokio::test]
    async fn a_stopped_turn_with_output_tells_the_model_it_was_stopped() {
        let sessions = Sessions::tab(Context::new().isolate("sessions"), 1);
        let stops = |s: &Sessions| {
            s.model_history()
                .iter()
                .filter(|e| matches!(e, LogEvent::SystemReminder(t) if t == TURN_STOPPED_REMINDER))
                .count()
        };
        sessions.append(LogEvent::User("done".into()));
        sessions.append(LogEvent::LlmStream(dock_base::types::LlmOutput {
            text: "完整的回答".into(),
            ..dock_base::types::LlmOutput::default()
        }));
        sessions.end_turn(TurnEndStatus::Completed);
        assert_eq!(stops(&sessions), 0, "正常结束不记");

        sessions.append(LogEvent::User("nothing yet".into()));
        sessions.end_turn(TurnEndStatus::Cancelled);
        assert_eq!(stops(&sessions), 0, "还没有输出就停：没有东西被切断");

        sessions.append(LogEvent::User("cut".into()));
        sessions.append(LogEvent::LlmStream(dock_base::types::LlmOutput {
            text: "我先改一下配".into(),
            ..dock_base::types::LlmOutput::default()
        }));
        sessions.end_turn(TurnEndStatus::Cancelled);
        assert_eq!(stops(&sessions), 1);
        let events = sessions.events();
        assert!(
            matches!(
                &events[events.len() - 2..],
                [LogEvent::SystemReminder(t), LogEvent::TurnEnd(TurnEndStatus::Cancelled)]
                    if t == TURN_STOPPED_REMINDER
            ),
            "{events:?}"
        );
    }

    /// 先有输出、再来一条插话、插话之后还没输出就被停：前半轮照样可能断在半截，
    /// 要记停止提示。以前从最后一条 `User`（就是那条插话）往后找输出，什么都
    /// 找不到，提示就漏了。
    #[tokio::test]
    async fn a_turn_stopped_right_after_a_steer_still_gets_the_stop_note() {
        let sessions = Sessions::tab(Context::new().isolate("sessions"), 1);
        sessions.append(LogEvent::User("先做 A".into()));
        sessions.append(LogEvent::LlmStream(dock_base::types::LlmOutput {
            text: "在做 A".into(),
            ..dock_base::types::LlmOutput::default()
        }));
        let id = sessions.push_steer("改做 B".into(), Vec::new());
        sessions.append_steer(sessions.take_steer(&id).unwrap());
        sessions.end_turn(TurnEndStatus::Cancelled);

        let events = sessions.events();
        assert!(
            matches!(
                &events[events.len() - 2..],
                [LogEvent::SystemReminder(t), LogEvent::TurnEnd(TurnEndStatus::Cancelled)]
                    if t == TURN_STOPPED_REMINDER
            ),
            "{events:?}"
        );
    }

    /// 同上，但 Esc 把那条还没输出的插话收回了输入框：撤掉的只是插话，它并进的
    /// 那一轮还在记录里，停止提示和 `TurnEnd` 照记；被撤的插话的半截回复仍然
    /// 挡在栅栏外。以前整轮都被栅栏挡住，前半轮的输出后面什么都没有。
    #[tokio::test]
    async fn rewinding_a_steer_on_stop_still_closes_the_turn_it_joined() {
        let sessions = Sessions::tab(Context::new().isolate("sessions"), 1);
        sessions.append(LogEvent::User("先做 A".into()));
        sessions.append(LogEvent::LlmStream(dock_base::types::LlmOutput {
            text: "在做 A".into(),
            ..dock_base::types::LlmOutput::default()
        }));
        let id = sessions.push_steer("改做 B".into(), Vec::new());
        sessions.append_steer(sessions.take_steer(&id).unwrap());

        let (text, _) = sessions.rewind_inflight_user().expect("插话还没输出，能撤");
        assert_eq!(text, "改做 B");
        // 被切断的那次采样（回应的是被撤掉的插话）随后才到：不能落进来。
        sessions.append(LogEvent::LlmStream(dock_base::types::LlmOutput {
            text: "好，改做".into(),
            ..dock_base::types::LlmOutput::default()
        }));
        sessions.end_turn(TurnEndStatus::Cancelled);

        let events = sessions.events();
        assert!(
            matches!(
                events.as_slice(),
                [
                    LogEvent::User(_),
                    LogEvent::LlmStream(o),
                    LogEvent::SystemReminder(t),
                    LogEvent::TurnEnd(TurnEndStatus::Cancelled),
                ] if o.text == "在做 A" && t == TURN_STOPPED_REMINDER
            ),
            "{events:?}"
        );
    }

    /// 撤回了还没产出的一轮（Esc 取消把消息退回输入框）：那一轮已经不在记录里，
    /// 结束只推给界面，不落一条没有对应轮次的 TurnEnd。
    #[tokio::test]
    async fn end_turn_after_rewind_is_announced_but_not_recorded() {
        let root = Context::new();
        let seen = Arc::new(Mutex::new(Vec::<TurnEndStatus>::new()));
        let _sub = {
            let seen = seen.clone();
            root.on(SESSION_PAGE_EVENT, move |e: &PageLogEvent| {
                if let LogEvent::TurnEnd(status) = &*e.event {
                    seen.lock().unwrap().push(status.clone());
                }
            })
            .unwrap()
        };
        let sessions = Sessions::tab(root.isolate("sessions"), 1);
        sessions.append(LogEvent::User("oops".into()));
        assert!(sessions.rewind_inflight_user().is_some());
        sessions.end_turn(TurnEndStatus::Cancelled);

        assert!(sessions.events().is_empty(), "{:?}", sessions.events());
        assert_eq!(*seen.lock().unwrap(), [TurnEndStatus::Cancelled]);
    }

    /// 回归：流式中途的用量更新以前发一条**空的** `LlmStream`，按页投影的网关
    /// 把它当成新一步开始、清空已推送的文本基准，于是完整回复被整段重推一遍
    /// （GUI 里回复出现两次）。现在发当前这条流的原样副本。一轮结束另发
    /// `session/turn-end`，带页身份。
    #[tokio::test]
    async fn usage_update_keeps_stream_text_and_turn_end_names_the_page() {
        use dock_base::stream_acc::StreamDelta;
        let root = Context::new();
        let streams = Arc::new(Mutex::new(Vec::<String>::new()));
        let ends = Arc::new(Mutex::new(Vec::<(String, TurnEndStatus)>::new()));
        let _a = {
            let streams = streams.clone();
            root.on(SESSION_PAGE_EVENT, move |e: &PageLogEvent| {
                if let LogEvent::LlmStream(out) = &*e.event {
                    streams.lock().unwrap().push(out.text.clone());
                }
            })
            .unwrap()
        };
        let _b = {
            let ends = ends.clone();
            root.on(SESSION_TURN_END, move |e: &PageTurnEnd| {
                ends.lock()
                    .unwrap()
                    .push((e.page.to_string(), e.status.clone()));
            })
            .unwrap()
        };
        let page = root.isolate("sessions");
        let sessions = Sessions::tab(page, 3);
        sessions.begin_llm();
        sessions.apply_llm_delta(&StreamDelta::Text("你好".into()));
        sessions.apply_llm_delta(&StreamDelta::Usage {
            tokens: Default::default(),
            official: false,
            model: String::new(),
            cost_usd_ticks: None,
        });
        sessions.end_turn(TurnEndStatus::Completed);

        assert_eq!(
            *streams.lock().unwrap(),
            ["", "你好", "你好"],
            "开头那条空的是 begin_llm（新一步），用量更新不能再发空文本"
        );
        assert_eq!(
            *ends.lock().unwrap(),
            [("main#3".to_string(), TurnEndStatus::Completed)]
        );
    }

    #[test]
    fn seed_preset_if_unset_only_fills_none() {
        let sessions = Sessions::new(Context::new());
        assert!(sessions.preset_id().is_none());
        sessions.seed_preset_if_unset("code");
        assert_eq!(sessions.preset_id().as_deref(), Some("code"));
        sessions.seed_preset_if_unset("warden");
        assert_eq!(
            sessions.preset_id().as_deref(),
            Some("code"),
            "must not overwrite an existing stamp"
        );
        sessions.set_preset_id(Some("warden".into()));
        assert_eq!(sessions.preset_id().as_deref(), Some("warden"));
    }

    /// 换回旧会话时上一个会话的锚点必须作废，否则刚恢复的小会话一开口就按
    /// 上一个会话的占用被判超阈值、立刻被自动压缩。
    #[tokio::test]
    async fn restore_drops_the_previous_sessions_context_anchor() {
        let sessions = Sessions::new(Context::new());
        sessions.append(LogEvent::User("small".into()));
        let small = sessions.archive_current().unwrap();
        sessions.clear();
        sessions.append(LogEvent::User("big".into()));
        sessions.begin_llm();
        sessions.apply_llm_delta(&dock_base::stream_acc::StreamDelta::Usage {
            tokens: CallUsage {
                prompt_tokens: 900_000,
                completion_tokens: 1,
                ..CallUsage::default()
            },
            official: true,
            model: "m".into(),
            cost_usd_ticks: None,
        });
        sessions.finish_llm(&dock_base::types::LlmOutput::default());
        assert_eq!(sessions.context_anchor().map(|a| a.tokens), Some(900_001));
        assert!(sessions.restore(&small.id));
        assert_eq!(sessions.context_anchor(), None);
    }

    #[tokio::test]
    async fn restore_copies_preset_id_but_absent_keeps_seed() {
        let sessions = Sessions::new(Context::new());
        sessions.set_preset_id(Some("warden".into()));
        sessions.append(LogEvent::User("with preset".into()));
        let with = sessions.archive_current().unwrap();
        assert_eq!(with.preset_id.as_deref(), Some("warden"));

        sessions.clear();
        sessions.set_preset_id(None);
        sessions.append(LogEvent::User("old style".into()));
        // Simulate pre-field archive: clear stamp before snapshotting.
        sessions.set_preset_id(None);
        let mut old = sessions.archive_current().unwrap();
        old.preset_id = None;
        // Replace archived entry with field-absent copy.
        {
            let mut archive = sessions.archive.lock().unwrap();
            if let Some(slot) = archive.iter_mut().find(|s| s.id == old.id) {
                *slot = old.clone();
            }
        }
        assert!(sessions.archived_preset_id(&old.id).is_none());

        sessions.seed_preset_if_unset("code");
        assert!(sessions.restore(&old.id));
        assert_eq!(
            sessions.preset_id().as_deref(),
            Some("code"),
            "absent meta must leave the seed alone"
        );
        assert!(sessions.archived_preset_id(&with.id).as_deref() == Some("warden"));
        assert!(sessions.restore(&with.id));
        assert_eq!(sessions.preset_id().as_deref(), Some("warden"));
    }
}
