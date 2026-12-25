use std::fmt;

/// Fills a cancelled assistant `tool_calls` row so the next sample is a valid
/// OpenAI conversation. Providers 400 with "tool call result does not follow
/// tool call" if a user message follows unmatched `tool_calls`.
pub const INTERRUPTED_TOOL_RESULT: &str = "已中断。";

/// 用户停止这一轮时还在跑的那次调用的结果：以 [`INTERRUPTED_TOOL_RESULT`] 开头
/// （客户端、旧会话都按这个前缀认「被中断」），写明跑了多久、可能已经部分执行，
/// 带上中止前已经产出的输出。
pub fn interrupted_tool_result(elapsed: std::time::Duration, partial: &str) -> String {
    let head = format!(
        "{INTERRUPTED_TOOL_RESULT}用户停止了这一轮，这次调用运行 {:.1}s 后被中止，可能已经部分执行。",
        elapsed.as_secs_f64()
    );
    let partial = partial.trim();
    if partial.is_empty() || partial == "(no output)" {
        head
    } else {
        format!("{head}\n中止前已产出的输出：\n{partial}")
    }
}

/// 用户在权限门拒绝一次工具调用时，这次调用的结果（`is_error`）。客户端据此把它
/// 和普通失败分开（网关报 `denied`）。
pub const PERMISSION_DENIED_TOOL_RESULT: &str = "权限被拒绝";

/// 无人值守的一轮（定时任务）里，权限请求等了 `waited` 没人点：按拒绝这一次处理。
/// 以 [`PERMISSION_DENIED_TOOL_RESULT`] 开头（客户端照样认成「被拒绝」），告诉模型
/// 用户不在，别干等、别反复重试同一个操作。
pub fn approval_timed_out_tool_result(waited: std::time::Duration) -> String {
    let minutes = waited.as_secs().div_ceil(60).max(1);
    format!(
        "{PERMISSION_DENIED_TOOL_RESULT}：没人批准——这是无人值守的一轮（定时任务），等了 {minutes} 分钟没人点，\
         这次没有执行。能换个不需要批准的办法就继续；做不了就在最后的回复里写明卡在哪一步、需要用户做什么。"
    )
}

/// 插话（steer）落进日志时，紧挨在那条 `User` 之前的提示：这条用户消息是在一轮
/// 进行中送达的，不是新的一轮。模型据此先回应、再接着做没做完的事；网关据此把
/// 那条用户消息标成 `steered`。逐字比较，别改成带变量的文本。
pub const STEER_REMINDER: &str = "<system-reminder>\n用户在你工作期间发来了下面这条消息（插话，不是新的一轮）。先回应它；它没有改变的部分，继续完成此前未完成的工作。\n</system-reminder>";

/// 用户停止了一轮、而这一轮已经有模型输出或工具结果时，记在它末尾的提示：上面的
/// 回复可能不完整、被中止的调用可能已经部分执行。不然模型只看到一段断在半截的
/// 话，下一条消息来了会以为那一轮正常收尾了。
pub const TURN_STOPPED_REMINDER: &str = "<system-reminder>\n用户有意停止了上一轮。上一轮的回复可能不完整；被中止的工具调用（结果以「已中断。」开头）可能已经部分执行，不要假设它们做完了。按用户接下来的消息行动。\n</system-reminder>";

/// 侧边聊天（只读旁问页）写进主线的笔记最多多少个字符（按 `char` 数）。
pub const SIDE_NOTE_MAX_CHARS: usize = 2000;

/// 侧边聊天写进主线的笔记落成一条 [`LogEvent::SystemReminder`]，正文以它开头、
/// 以 [`SIDE_NOTE_TAIL`] 结尾。网关 / TUI 据此认出笔记（逐字比较，别改成带变量的
/// 文本）；中间就是笔记原文。
pub const SIDE_NOTE_HEAD: &str = "<system-reminder>\n用户从侧边聊天带回了下面这段笔记：是用户在一段只读旁问里得出、确认过的结论，供你参考。它本身不是新的任务，也不要求你回复。\n<side-note>\n";
pub const SIDE_NOTE_TAIL: &str = "\n</side-note>\n</system-reminder>";

/// 笔记原文里会提前闭合外层标签的两个结束标签，和落盘时换成的样子。
const SIDE_NOTE_CLOSERS: [(&str, &str); 2] = [
    ("</side-note>", "<\\/side-note>"),
    ("</system-reminder>", "<\\/system-reminder>"),
];

/// 把笔记包成写进主线的那条提醒（见 [`SIDE_NOTE_HEAD`]）。笔记来自读过仓库文件的
/// 旁问页，原文里的 `</side-note>` / `</system-reminder>` 先转义，免得提前闭合标签。
pub fn side_note_reminder(note: &str) -> String {
    let mut body = note.trim().to_string();
    for (tag, escaped) in SIDE_NOTE_CLOSERS {
        body = body.replace(tag, escaped);
    }
    format!("{SIDE_NOTE_HEAD}{body}{SIDE_NOTE_TAIL}")
}

/// [`side_note_reminder`] 的反向：这条提醒是侧边聊天笔记就取出原文（转义还原）。
pub fn side_note_text(reminder: &str) -> Option<std::borrow::Cow<'_, str>> {
    let body = reminder
        .strip_prefix(SIDE_NOTE_HEAD)?
        .strip_suffix(SIDE_NOTE_TAIL)?;
    if !SIDE_NOTE_CLOSERS.iter().any(|(_, e)| body.contains(e)) {
        return Some(std::borrow::Cow::Borrowed(body));
    }
    let mut out = body.to_string();
    for (tag, escaped) in SIDE_NOTE_CLOSERS {
        out = out.replace(escaped, tag);
    }
    Some(std::borrow::Cow::Owned(out))
}

/// Visible compact marker. The pager keeps older bubbles; this assistant
/// line is appended so the user sees that a compact ran. The model history
/// carries the same bubble plus a hidden continuation summary.
pub const COMPACT_NOTICE: &str = "已压缩上下文。";

/// 自动压缩失败时循环追加的那条说明的开头（后面接原因）。和 [`COMPACT_NOTICE`]
/// 一样不是模型说的话：网关不把它当助手消息，失败由压缩进展推送说。
pub const AUTO_COMPACT_FAILED_PREFIX: &str = "自动压缩失败：";

/// Root session identity. The subagent coordinator binds its spawns to this
/// value, so a Stop or session switch can cancel exactly this session's
/// children.
pub const ROOT_IDENTITY: &str = "main";

/// 分页会话身份前缀：`main#2`、`main#3`……第一页就是 [`ROOT_IDENTITY`]。
pub const TAB_IDENTITY_PREFIX: &str = "main#";

/// 用户面的会话（根会话或任一分页）。子代理是 `child-…`，不算。
///
/// 三处 `is_main_session()` 与系统提示的目录开关都问这个：分页是**并列的主线**，
/// 不是子代理，判错会让第 2 页拿不到工具目录、也收不到主线才有的提醒。
///
/// 住在 `types` 而不是 `session`：`LogEvent` 一族要判身份，而 `types` 是整棵树的
/// 叶子；反过来依赖 `session` 会让基础层整个拆不出去（唯一的那条反向边）。
pub fn is_main_identity(identity: &str) -> bool {
    identity == ROOT_IDENTITY || identity.starts_with(TAB_IDENTITY_PREFIX)
}

/// Durable session log events. Grok persists conversation items; DSH persists
/// a typed event log. This is the thin shared shape.

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct UserImage {
    pub mime: String,
    pub data: std::sync::Arc<[u8]>,
    pub width: u32,
    pub height: u32,
    /// 内容的 sha256（十六进制）。有它就不用每次重算摘要 —— 投影、取图、
    /// 落盘都靠它定位同一张图。`None` = 还没算（落盘 / 投影时现算）。
    pub digest: Option<String>,
}

/// 一条用户消息：正文 + 随这条消息带上来的图。
///
/// 图的像素跟着消息走（`UserImage::data` 是 `Arc`，和采样用的那份共享同一块字节）。
/// 落盘时像素不进 JSONL，只写内容寻址的引用（见 `session/persist`），读回来再填上，
/// 这样历史会话照样能看到用户发的图。
#[derive(Clone, Debug, Eq, PartialEq, Default)]
pub struct UserMessage {
    pub text: String,
    pub images: Vec<UserImage>,
}

impl UserMessage {
    pub fn new(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            images: Vec::new(),
        }
    }

    /// 正文（`Deref` 到 `str` 的等价写法）。
    pub fn as_str(&self) -> &str {
        &self.text
    }
}

impl From<String> for UserMessage {
    fn from(text: String) -> Self {
        Self::new(text)
    }
}

impl From<&str> for UserMessage {
    fn from(text: &str) -> Self {
        Self::new(text)
    }
}

/// 正文当字符串用（`msg == "喂"`、`msg.trim()`）。
impl std::ops::Deref for UserMessage {
    type Target = str;

    fn deref(&self) -> &str {
        &self.text
    }
}

impl PartialEq<str> for UserMessage {
    fn eq(&self, other: &str) -> bool {
        self.text == other
    }
}

impl PartialEq<&str> for UserMessage {
    fn eq(&self, other: &&str) -> bool {
        self.text == *other
    }
}

impl PartialEq<UserMessage> for str {
    fn eq(&self, other: &UserMessage) -> bool {
        self == other.text
    }
}

impl PartialEq<UserMessage> for &str {
    fn eq(&self, other: &UserMessage) -> bool {
        *self == other.text
    }
}

impl fmt::Display for UserMessage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.text)
    }
}

/// [`LogEvent::Notice`] 的类别。落盘用 kebab-case 字符串，认不得的旧值读成
/// [`Self::Other`]（丢一个配色，不丢一整条会话）。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum NoticeKind {
    /// workflow 的某个子代理给父级发了消息（`send_message`）。
    WorkflowReport,
    /// 一次 workflow run 收尾。
    WorkflowDone,
    /// 智能授权替用户做了决定（见 [`approval_notice`]）：不是卡片，挂在那次工具调用上。
    Approval,
    /// 同组的两个子代理之间直接发了一条话（见 [`agent_message_notice`]）：记在父会话里给人看。
    AgentMessage,
    Other,
}

impl NoticeKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::WorkflowReport => "workflow-report",
            Self::WorkflowDone => "workflow-done",
            Self::Approval => "approval",
            Self::AgentMessage => "agent-message",
            Self::Other => "other",
        }
    }

    pub fn from_str_lenient(raw: &str) -> Self {
        match raw {
            "workflow-report" => Self::WorkflowReport,
            "workflow-done" => Self::WorkflowDone,
            "approval" => Self::Approval,
            "agent-message" => Self::AgentMessage,
            _ => Self::Other,
        }
    }
}

/// 谁替用户做的这次权限决定。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ApprovalBy {
    /// 智能授权的判断模型看过、放行了。
    Judge,
    /// 无人值守的一轮里等审批超时，按拒绝处理。
    Timeout,
}

impl ApprovalBy {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Judge => "judge",
            Self::Timeout => "timeout",
        }
    }

    fn parse(raw: &str) -> Option<Self> {
        match raw {
            "judge" => Some(Self::Judge),
            "timeout" => Some(Self::Timeout),
            _ => None,
        }
    }
}

/// 一次工具调用上挂的授权说明。
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ApprovalNote {
    pub call_id: String,
    pub by: ApprovalBy,
    /// 给人看的一句话（「在项目里跑测试」「等了 15 分钟没人批准」）。
    pub reason: String,
}

/// 智能授权替用户做了决定时记的一条通知：只给人看（不进模型上下文），落盘跟着会话走，
/// 界面把它挂到 `call_id` 那次工具调用的卡片上。`title` 是理由，`body` 是
/// `<call_id>\n<by>`。
pub fn approval_notice(call_id: &str, by: ApprovalBy, reason: &str) -> LogEvent {
    LogEvent::Notice {
        kind: NoticeKind::Approval,
        title: reason.trim().to_string(),
        body: format!("{call_id}\n{}", by.as_str()),
    }
}

/// 子代理 `from` 直接发给兄弟 `to` 的一条话，记进父会话：只给人看（不进模型上下文），
/// 落盘跟着父会话走，界面画成一条「from → @to」的消息。`body` 是 `<from>\n<to>\n<正文>`。
pub fn agent_message_notice(from: &str, to: &str, text: &str) -> LogEvent {
    LogEvent::Notice {
        kind: NoticeKind::AgentMessage,
        title: format!("{from} → {to}"),
        body: format!("{from}\n{to}\n{text}"),
    }
}

/// [`agent_message_notice`] 拆回来的样子。
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AgentMessageNote {
    pub from: String,
    pub to: String,
    pub text: String,
}

/// [`agent_message_notice`] 的反面：认得出就拆回来。
pub fn agent_message_note(event: &LogEvent) -> Option<AgentMessageNote> {
    let LogEvent::Notice {
        kind: NoticeKind::AgentMessage,
        body,
        ..
    } = event
    else {
        return None;
    };
    let mut parts = body.splitn(3, '\n');
    let from = parts.next()?.to_string();
    let to = parts.next()?.to_string();
    let text = parts.next().unwrap_or_default().to_string();
    Some(AgentMessageNote { from, to, text })
}

/// [`approval_notice`] 的反面：认得出就拆回来。
pub fn approval_note(event: &LogEvent) -> Option<ApprovalNote> {
    let LogEvent::Notice {
        kind: NoticeKind::Approval,
        title,
        body,
    } = event
    else {
        return None;
    };
    let (call_id, by) = body.split_once('\n')?;
    Some(ApprovalNote {
        call_id: call_id.to_string(),
        by: ApprovalBy::parse(by)?,
        reason: title.clone(),
    })
}

#[cfg(test)]
mod side_note_tests {
    use super::*;

    /// 授权说明原样拆得回来；别的通知不算。
    #[test]
    fn an_approval_notice_round_trips() {
        let event = approval_notice("call-1", ApprovalBy::Judge, " 在项目里跑测试 ");
        assert_eq!(
            approval_note(&event),
            Some(ApprovalNote {
                call_id: "call-1".into(),
                by: ApprovalBy::Judge,
                reason: "在项目里跑测试".into(),
            })
        );
        let other = LogEvent::Notice {
            kind: NoticeKind::WorkflowDone,
            title: "x".into(),
            body: "call-1\njudge".into(),
        };
        assert_eq!(approval_note(&other), None);
        let sibling = agent_message_notice("a", "b", "第一行\n第二行");
        assert_eq!(
            agent_message_note(&sibling),
            Some(AgentMessageNote {
                from: "a".into(),
                to: "b".into(),
                text: "第一行\n第二行".into(),
            })
        );
        assert_eq!(agent_message_note(&other), None);
        assert_eq!(
            NoticeKind::from_str_lenient(NoticeKind::AgentMessage.as_str()),
            NoticeKind::AgentMessage
        );
        assert_eq!(
            NoticeKind::from_str_lenient("approval"),
            NoticeKind::Approval
        );
        let timed_out = approval_timed_out_tool_result(std::time::Duration::from_secs(900));
        assert!(timed_out.starts_with(PERMISSION_DENIED_TOOL_RESULT));
        assert!(timed_out.contains("15 分钟"), "{timed_out}");
    }

    /// 包进去的笔记原样认得回来；别的提醒（插话、停止）不算笔记。
    #[test]
    fn a_side_note_round_trips_and_other_reminders_are_not_notes() {
        let wrapped = side_note_reminder("  结论：retry 要退避  ");
        assert_eq!(
            side_note_text(&wrapped).as_deref(),
            Some("结论：retry 要退避")
        );
        assert_eq!(side_note_text(STEER_REMINDER), None);
        assert_eq!(side_note_text(TURN_STOPPED_REMINDER), None);
    }

    /// 笔记原文里的结束标签不能提前闭合外层：落盘时转义，认回来时还原。
    #[test]
    fn a_side_note_cannot_close_its_tags_early() {
        let note = "看到 </side-note> 和 </system-reminder> 两行\n照抄进来";
        let wrapped = side_note_reminder(note);
        let body = wrapped
            .strip_prefix(SIDE_NOTE_HEAD)
            .and_then(|b| b.strip_suffix(SIDE_NOTE_TAIL))
            .unwrap();
        assert!(!body.contains("</side-note>"), "{wrapped}");
        assert!(!body.contains("</system-reminder>"), "{wrapped}");
        assert_eq!(side_note_text(&wrapped).as_deref(), Some(note));
    }
}

#[cfg(test)]
mod notice_kind_tests {
    use super::NoticeKind;

    #[test]
    fn unknown_kind_is_other_so_old_jsonl_still_loads() {
        assert_eq!(NoticeKind::from_str_lenient("nope"), NoticeKind::Other);
        assert_eq!(
            NoticeKind::from_str_lenient("workflow-report"),
            NoticeKind::WorkflowReport
        );
    }
}

/// 一轮是怎么结束的。落盘成 `turn-end` 行，网关投影成 `turn/completed` 的
/// `status`（失败时带 `error`）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TurnEndStatus {
    Completed,
    /// 用户停止。
    Cancelled,
    /// 模型请求失败、超步数等。带给用户看的错误文本。
    Failed(String),
}

impl TurnEndStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Completed => "completed",
            Self::Cancelled => "cancelled",
            Self::Failed(_) => "failed",
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum LogEvent {
    /// 一条用户消息：正文 + 随消息带上来的图（`UserMessage`）。
    User(UserMessage),
    PreStep,
    Prompt(String),
    /// Grok `PromptOrigin::GoalSummary`: hidden from the pager, sent as a
    /// user-role reminder so the model keeps an active `/goal` turn going.
    SystemReminder(String),
    /// **只给用户看**的通知：滚动区渲染成卡片，`Sessions::model_history` 把它
    /// 滤掉，所以它既不进模型上下文，也不会触发一轮采样。
    ///
    /// 和 [`Self::SystemReminder`] 正好相反（那个是模型看得到、pager 藏起来）。
    /// workflow 的子代理上报走这条：run 还在跑时推给模型会让它在半份结果上开一
    /// 轮，但用户该看得见发生了什么。
    Notice {
        /// 通知类别，渲染器据此选卡片配色。
        kind: NoticeKind,
        /// 卡片头那一行。
        title: String,
        /// 卡片体，默认折叠。
        body: String,
    },
    LlmStream(LlmOutput),
    ToolExecute {
        id: String,
        name: String,
        arguments: String,
        content: String,
        /// In-memory only for the live turn / HTTP builders. Persist stores
        /// filesystem path refs, never raw bytes in JSONL.
        images: Vec<UserImage>,
        /// 见 [`ToolResult::is_error`]。
        is_error: bool,
    },
    /// 一轮结束（完成、停止、出错都记）。和 [`Self::Notice`] 一样只给用户看，
    /// 不进模型上下文。只有会落盘的页会写；更早的会话没有这一行。
    TurnEnd(TurnEndStatus),
}

impl LogEvent {
    pub fn kind(&self) -> &'static str {
        match self {
            Self::User(_) => "user",
            Self::PreStep => "pre-step",
            Self::Prompt(_) => "prompt",
            Self::SystemReminder(_) => "system-reminder",
            Self::LlmStream(_) => "llm/stream",
            Self::Notice { .. } => "notice",
            Self::ToolExecute { .. } => "tools/execute",
            Self::TurnEnd(_) => "turn-end",
        }
    }
}

impl fmt::Display for LogEvent {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::User(text) => write!(f, "user: {text}"),
            Self::PreStep => write!(f, "pre-step"),
            Self::Prompt(text) => write!(f, "prompt: {text}"),
            Self::SystemReminder(text) => write!(f, "reminder: {text}"),
            Self::LlmStream(out) => write!(f, "llm: {}", out.summary()),
            Self::Notice { kind, title, .. } => write!(f, "notice[{}]: {title}", kind.as_str()),
            Self::ToolExecute { name, content, .. } => write!(f, "tool {name}: {content}"),
            Self::TurnEnd(TurnEndStatus::Failed(error)) => write!(f, "turn-end: failed: {error}"),
            Self::TurnEnd(status) => write!(f, "turn-end: {}", status.as_str()),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum TurnOutcome {
    Text(String),
}

impl fmt::Display for TurnOutcome {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Text(text) => write!(f, "{text}"),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    pub arguments: String,
}

/// `tools/pre-execute` payload. Runs **before** the plan gate, the permission
/// gate and the tool body — the seam for rewriting, redirecting or denying a
/// call while its arguments are still on the table.
///
/// Split of labour with `tools/execute`: that one is post-hoc and carries a
/// [`ToolResult`], so it can only touch what already happened. This one carries
/// the arguments, so it can change what happens.
///
/// **Synchronous.** `Context::waterfall` takes sync handlers, so a listener here
/// cannot await — no asking the user, no network. Rewriting, routing and
/// denying are all pure decisions, which is the whole intended surface; a
/// custom permission prompt still belongs behind `acp::needs_permission` +
/// `Permissions::request`, which the registry awaits after this waterfall.
///
/// Redirects are re-gated: the registry reads the **post-waterfall** name for
/// the plan and permission checks, so rewriting `bash` into `read_file` really
/// does drop the permission prompt instead of having already paid for it.
/// A redirect cannot escape the preset allowlist: the registry checks it twice,
/// once on the inbound name and again on the post-waterfall one, so a read-only
/// preset stays read-only no matter what a handler rewrites the call into.
///
/// **No order slots.** The kernel's `EventOptions` carries `prepend` / `global`
/// / `once` and no ordering key. The `ORDER_STEP_START_*` slots work because
/// reminders *accumulate* and get sorted at the end; a rewrite mutates in place,
/// so there is nothing to sort. With the house idiom (take `args.next()`, then
/// mutate what it returned) edits land innermost-first — reverse mount order.
/// The case where order would actually be dangerous — one handler allowing what
/// another denied — is closed by making [`PreExecute::deny`] monotonic instead.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PreExecute {
    /// Tool name as the model called it. Rewrites do not change this — read
    /// [`PreExecute::name`] for what will actually run.
    pub called: String,
    /// `Sessions::identity()` of the turn making the call — see
    /// [`TurnEnd::identity`] for why identity rides the payload.
    pub identity: String,
    name: String,
    arguments: String,
    denied: Option<String>,
    asked: Option<String>,
    broken: Option<String>,
}

impl PreExecute {
    pub fn new(
        name: impl Into<String>,
        arguments: impl Into<String>,
        identity: impl Into<String>,
    ) -> Self {
        let name = name.into();
        Self {
            called: name.clone(),
            identity: identity.into(),
            name,
            arguments: arguments.into(),
            denied: None,
            asked: None,
            broken: None,
        }
    }

    /// What will run after this waterfall settles.
    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn arguments(&self) -> &str {
        &self.arguments
    }

    /// True once some handler redirected the call to a different tool.
    pub fn redirected(&self) -> bool {
        self.name != self.called
    }

    /// Redirect to another tool. A denied call is left alone — the first denial
    /// stands, so a later handler cannot quietly turn a refusal into a call.
    pub fn rewrite(&mut self, name: impl Into<String>, arguments: impl Into<String>) {
        if self.denied.is_some() {
            return;
        }
        self.name = name.into();
        self.arguments = arguments.into();
    }

    /// Replace the arguments, same tool.
    pub fn rewrite_args(&mut self, arguments: impl Into<String>) {
        if self.denied.is_some() {
            return;
        }
        self.arguments = arguments.into();
    }

    /// Refuse the call. `reason` becomes the model-facing `ToolResult` body.
    ///
    /// Monotonic, like DSH's tool guards: the first denial wins and later
    /// handlers cannot lift it. Otherwise mount order would decide whether a
    /// policy holds.
    pub fn deny(&mut self, reason: impl Into<String>) {
        if self.denied.is_none() {
            self.denied = Some(reason.into());
        }
    }

    /// The refusal reason, if any handler denied the call.
    pub fn denial(&self) -> Option<&str> {
        self.denied.as_deref()
    }

    /// Require the user's explicit go-ahead before this call runs — even under
    /// auto-approve and "always allow". `reason` is shown in the prompt.
    ///
    /// Same monotonic rule as [`Self::deny`]: the first reason stands, and a
    /// denial (from any handler, before or after) wins over an ask.
    pub fn ask(&mut self, reason: impl Into<String>) {
        if self.asked.is_none() {
            self.asked = Some(reason.into());
        }
    }

    /// A guard crashed and could not say whether this call is fine. Not the same as
    /// "no opinion": the registry asks the user when the call would need
    /// permission, and lets read-only calls through. First reason stands.
    pub fn guard_broke(&mut self, reason: impl Into<String>) {
        if self.broken.is_none() {
            self.broken = Some(reason.into());
        }
    }

    /// Why no guard verdict is available, unless some handler denied the call.
    pub fn broken_guard(&self) -> Option<&str> {
        if self.denied.is_some() {
            return None;
        }
        self.broken.as_deref()
    }

    /// Why a handler wants the user asked, unless the call is denied outright.
    pub fn ask_reason(&self) -> Option<&str> {
        if self.denied.is_some() {
            return None;
        }
        self.asked.as_deref()
    }

    /// True for the user-facing session (root or any tab). Subagents are `child-*`.
    pub fn is_main_session(&self) -> bool {
        is_main_identity(&self.identity)
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Default)]
pub struct ToolResult {
    pub call_id: String,
    pub name: String,
    pub content: String,
    /// Multimodal pixels for the next sample (screenshots / MCP images /
    /// `read_file` on PNG). Empty for text-only tools. Not serialized as
    /// base64 into the session transcript — see `session_persist` path refs.
    pub images: Vec<UserImage>,
    /// 这次调用没做成（工具报错、被拒、被拦、命令非零退出、被中断）。随结果落盘，
    /// 客户端直接读它，不再各自按输出猜。工具不表态时由注册表按
    /// [`tool_output_looks_failed`] 补一次。
    pub is_error: bool,
}

/// 工具没显式表态时的**唯一**兜底规则：Dock 自己产出的失败格式——`Error` /
/// `error` 开头、job 非零退出的首行 `exit …`、以 [`INTERRUPTED_TOOL_RESULT`] 开头的中断结果。
/// 读旧会话（落盘时还没有 `is_error`）也用它，新旧表现一致。
pub fn tool_output_looks_failed(content: &str) -> bool {
    let t = content.trim_start();
    t.starts_with("Error")
        || t.starts_with("error")
        || t.starts_with("exit ")
        || t.starts_with(INTERRUPTED_TOOL_RESULT)
}

/// Anthropic Messages 可回放的 thinking / redacted_thinking 块。
///
/// 与 [`LlmOutput::reasoning_items`]（Responses 原件）分开存：两条 wire 各用各的，
/// 互不串台。`signature` 缺或空时**整块不回放**——只发 thinking 正文会被上游
/// 400（Invalid signature），中转常再剥 thinking 重试。
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ThinkingBlock {
    Thinking {
        thinking: String,
        /// 加密签名；回放时必须与收到时逐字节一致。
        signature: String,
    },
    RedactedThinking {
        data: String,
    },
}

impl ThinkingBlock {
    /// 有有效 signature 的 thinking，或任意 redacted 块，才值得回放。
    pub fn is_replayable(&self) -> bool {
        match self {
            Self::Thinking { signature, .. } => !signature.is_empty(),
            Self::RedactedThinking { data } => !data.is_empty(),
        }
    }
}

/// 兼容中转把 signature 包进 `reasoning` / `reasoning_content` 的标签。
const SIGNATURE_OPEN: &str = "<signature>";
const SIGNATURE_CLOSE: &str = "</signature>";

/// 从推理文本里拆出 `<signature>…</signature>`：返回（可读正文, 最后一个签名）。
/// 多个标签时正文全部剥掉；签名取最后一个非空的（中转通常只塞一个）。
///
/// 也处理流式跨 chunk 常见的残片：开标签已在上一片被消费，本片只剩
/// `AQEA…</signature>摘要`——仍然抽出签名、只留摘要。纯密文（无摘要）不进正文。
pub fn split_reasoning_signature(text: &str) -> (String, Option<String>) {
    let mut display = String::with_capacity(text.len());
    let mut signature = None::<String>;
    let mut rest = text;
    while let Some(start) = rest.find(SIGNATURE_OPEN) {
        display.push_str(&rest[..start]);
        let after_open = &rest[start + SIGNATURE_OPEN.len()..];
        match after_open.find(SIGNATURE_CLOSE) {
            Some(end) => {
                let sig = after_open[..end].trim();
                if !sig.is_empty() {
                    signature = Some(sig.to_string());
                }
                rest = &after_open[end + SIGNATURE_CLOSE.len()..];
            }
            None => {
                // 未闭合标签：从开标签起整段丢掉，避免把密文画到思维卡片上。
                rest = "";
                break;
            }
        }
    }
    // 残片：没有开标签、却有闭标签（上一 chunk 吃掉了 `<signature>`）。
    // `AQEA…</signature>\n摘要` → 签名=AQEA…，正文=摘要。
    if let Some(end) = rest.find(SIGNATURE_CLOSE) {
        let sig = rest[..end].trim();
        if !sig.is_empty() {
            signature = Some(sig.to_string());
        }
        rest = &rest[end + SIGNATURE_CLOSE.len()..];
    }
    display.push_str(rest);

    // 整段都是密文、没有任何标签时：当签名留下，正文清空（不把 AQEA… 画上卡片）。
    let trimmed = display.trim();
    if signature.is_none() && looks_like_encrypted_signature(trimmed) {
        signature = Some(trimmed.to_string());
        display.clear();
    }

    (display, signature)
}

/// Anthropic / 兼容中转的加密 thinking signature：常见以 `AQEA` 起头的 base64url。
fn looks_like_encrypted_signature(text: &str) -> bool {
    if text.len() < 16 {
        return false;
    }
    if text.chars().any(|c| c.is_whitespace()) {
        return false;
    }
    if text.starts_with("AQEA") {
        return true;
    }
    // 长串且几乎全是 base64url 字符 → 当密文，不进思维卡片。
    text.len() >= 32
        && text
            .bytes()
            .all(|b| matches!(b, b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'+' | b'/' | b'-' | b'_' | b'='))
}

/// 思维卡片 / 流式展示用：剥掉 signature 标签与 `[REDACTED]` 占位。
pub fn visible_reasoning_text(text: &str) -> String {
    let (display, _) = split_reasoning_signature(text);
    let trimmed = display.trim();
    if trimmed.is_empty() || trimmed == "[REDACTED]" {
        String::new()
    } else {
        display
    }
}

/// 把兼容层塞进 reasoning 文本的 `<signature>` 拆成独立 [`ThinkingBlock`]。
/// 返回（可读正文, 可回放块）。没有签名时块列表为空——缺签名不造 thinking 块。
pub fn reasoning_with_thinking_blocks(text: &str) -> (String, Vec<ThinkingBlock>) {
    let (display, signature) = split_reasoning_signature(text);
    let blocks = match signature {
        Some(signature) if !signature.is_empty() => vec![ThinkingBlock::Thinking {
            thinking: display.clone(),
            signature,
        }],
        _ => Vec::new(),
    };
    (display, blocks)
}

/// chat/completions 回放用：有带签名的 thinking 块时，把 signature 重新包回
/// `reasoning_content`（sub2api 等兼容层认这个形状）；否则原样回传 `reasoning`。
pub fn chat_reasoning_wire(out: &LlmOutput) -> Option<String> {
    let mut parts = Vec::new();
    for block in &out.thinking_blocks {
        match block {
            ThinkingBlock::Thinking {
                thinking,
                signature,
            } if !signature.is_empty() => {
                parts.push(format!(
                    "{thinking}{SIGNATURE_OPEN}{signature}{SIGNATURE_CLOSE}"
                ));
            }
            ThinkingBlock::Thinking { thinking, .. } if !thinking.is_empty() => {
                parts.push(thinking.clone());
            }
            ThinkingBlock::RedactedThinking { .. } | ThinkingBlock::Thinking { .. } => {}
        }
    }
    if !parts.is_empty() {
        return Some(parts.join(""));
    }
    (!out.reasoning.is_empty()).then(|| out.reasoning.clone())
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct LlmOutput {
    pub text: String,
    pub reasoning: String,
    /// Elapsed thinking time in ms, set when the stream finishes.
    pub reasoning_ms: Option<u64>,
    pub tool_calls: Vec<ToolCall>,
    /// Responses API 的原始 `reasoning` item（含 id / summary / content），按模型
    /// 输出顺序保存。[`Self::reasoning`] 是给人看的拍平文本，回放给模型要用这里
    /// 的原件（Grok `ConversationItem::Reasoning` 同款：推理项是顶层兄弟节点，
    /// 不折进 assistant，这样 input 能复现模型当时的顺序）。其它两条 wire 不用。
    pub reasoning_items: Vec<serde_json::Value>,
    /// Anthropic Messages 的 thinking / redacted_thinking 原件（含 signature）。
    /// [`Self::reasoning`] 只给人看；回放给 Messages（及把 signature 塞进
    /// `reasoning_content` 的兼容 chat/completions）用这里。Responses 路径忽略。
    pub thinking_blocks: Vec<ThinkingBlock>,
    /// 本轮采样的失败详情（传输错误 / HTTP 状态码 + `request-id`），或者 agent
    /// 循环自己停下这一轮的说明——那时 [`Self::stopped_by_loop`] 为真。所以「有
    /// `error`」只说明这一轮失败了，**不等于请求失败**；给人看的标题要看
    /// `stopped_by_loop`。
    ///
    /// **刻意不放进 [`Self::text`]**：`text` 会被三条 wire builder 当成助手消息
    /// 回放给模型，于是「llm request failed: …」会变成模型自己说过的一句话，
    /// 下一轮还要为它付 token。三条 builder 都以 `text` 非空或有 tool_call 为
    /// 门槛，所以错误只写这里就天然不进模型历史，同时仍留在会话事件里供 TUI
    /// 渲染与 `/resume` 回放。
    pub error: Option<String>,
    /// `true` = [`Self::error`] 不是请求失败，是 agent 循环自己停下这一轮的说明
    /// （连续只给推理、原样重复同一个工具调用）。只管怎么给人看（TUI 的标题是
    /// 「已停下」而不是「请求失败」）；记失败、不回放给模型都和请求失败一样。
    pub stopped_by_loop: bool,
    /// 网关层对本次失败的跨厂商中立分类（限流 / 配额 / 溢出 / 载荷过大 / 超时…）。
    /// 运行时给 `dock-llm` 重试器与 `dock-spine` 的 `agent/request-error` 恢复链用，
    /// 不落盘进会话 jsonl。
    pub failure_kind: Option<crate::llm_error::LlmFailureKind>,
}

impl LlmOutput {
    pub fn summary(&self) -> String {
        if self.tool_calls.is_empty() {
            return self.text.clone();
        }
        self.tool_calls
            .iter()
            .map(|c| format!("{}({})", c.name, c.arguments))
            .collect::<Vec<_>>()
            .join("; ")
    }

    /// 思维卡片展示用正文：优先 `thinking_blocks[].thinking`（落盘已拆好的摘要），
    /// 否则再对 `reasoning` 跑 [`visible_reasoning_text`]（兼容旧会话里
    /// `AQEA…</signature>\n摘要` 这种缺开标签的残片）。
    pub fn display_reasoning(&self) -> String {
        let from_blocks: String = self
            .thinking_blocks
            .iter()
            .filter_map(|b| match b {
                ThinkingBlock::Thinking { thinking, .. } if !thinking.trim().is_empty() => {
                    Some(thinking.as_str())
                }
                _ => None,
            })
            .collect::<Vec<_>>()
            .join(
                "
",
            );
        if !from_blocks.trim().is_empty() {
            return from_blocks;
        }
        visible_reasoning_text(&self.reasoning)
    }
}

/// Advertised to the sampler. Parameters are a JSON Schema object as text.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ToolSpec {
    pub name: String,
    pub description: String,
    pub parameters_json: String,
}

#[derive(Clone, Debug)]
pub struct PromptRequest {
    pub system: String,
    pub history: Vec<LogEvent>,
    pub tools: Vec<ToolSpec>,
}

/// 用户用斜杠命令直接跑的工具调用，id 以它开头。它不是模型调的：会话里照样是一张工具卡，
/// 发给模型的历史里改写成一条说明（`Sessions::model_history`）。
pub const COMMAND_CALL_PREFIX: &str = "command-";

/// `agent/pre-step` payload. Runs once per user prompt, before the first
/// sample. Handlers veto with [`PreStep::deny`]; the loop appends the reason
/// on the session that is actually starting, not the one the plugin registered on.
///
/// A subagent or tab turn fires this waterfall too. Handlers that consume
/// one-shot state or touch the user's own session must check [`PreStep::identity`]
/// first, or they will do it to the parent.
#[derive(Clone, Debug)]
pub struct PreStep {
    pub user: String,
    pub enter: bool,
    /// `Sessions::identity()` of the turn starting — see [`TurnEnd::identity`]
    /// for why it rides the payload.
    pub identity: String,
    /// 这句话是一条直接跑工具的命令（`/code-review …`）：这一轮只跑这一次调用，不采样。
    /// 由认得这条命令的监听器填，先填的算；拒了这一轮（[`Self::deny`]）就不跑。
    pub command: Option<ToolCall>,
    /// First refusal. The loop writes it; handlers must not append it themselves.
    denial: Option<String>,
}

impl PreStep {
    pub fn new(user: impl Into<String>, enter: bool, identity: impl Into<String>) -> Self {
        Self {
            user: user.into(),
            enter,
            identity: identity.into(),
            command: None,
            denial: None,
        }
    }

    /// Refuse the turn. The first reason wins; a later handler cannot clear it.
    pub fn deny(&mut self, reason: impl Into<String>) {
        self.enter = false;
        if self.denial.is_some() {
            return;
        }
        let reason = reason.into();
        let reason = reason.trim();
        if !reason.is_empty() {
            self.denial = Some(reason.to_string());
        }
    }

    /// The reason from the first [`Self::deny`], if any.
    pub fn denial(&self) -> Option<&str> {
        self.denial.as_deref()
    }

    /// True for the user-facing session (root or any tab). Subagent turns are `child-*`.
    pub fn is_main_session(&self) -> bool {
        is_main_identity(&self.identity)
    }
}

/// `agent/request-error` waterfall 的恢复动作。第一个非 `Unhandled` 决策生效。
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub enum RecoveryAction {
    #[default]
    Unhandled,
    /// 直接重新发起这一步采样（通常用于外部插件已经修正了请求上下文/凭证）。
    Retry,
    /// 先由 `"compact"` 服务执行上下文溢出压缩，压缩成功后重新采样。
    CompactAndRetry,
    /// 剥离请求中的历史/工具图片后重新采样（应对 413 / 图片拒收）。
    StripImagesAndRetry,
    /// 切换到备用模型 id 重新采样（应对熔断 / 配额耗尽 / 上游持续过载）。
    SwitchModelAndRetry(String),
}

/// `agent/request-error` waterfall 的载荷：某一步采样失败且尚未输出正文时触发，
/// 让 Cordis 插件决定是否执行异步自愈（自动压缩、剥图、切换备用模型等）并重试。
#[derive(Clone, Debug)]
pub struct RequestError {
    pub identity: String,
    pub kind: crate::llm_error::LlmFailureKind,
    pub error: String,
    /// 这一步实际请求的模型（切过备用模型之后是备用的那个）。
    pub model: String,
    /// 这一页本来的模型（没切备用之前）：备用名单按它的 `fallback_models` 依次往下走。
    /// 空串 = 和 `model` 一样。
    pub primary_model: String,
    /// 这次失败的请求用的订阅账号 `(provider, 账号 id)`；不走订阅通道是 `None`。
    /// 轮换时冷却的是它——此刻的活动账号可能已经被别的页换过了。
    pub account: Option<(String, String)>,
    pub has_images: bool,
    pub recovery_attempt: u32,
    pub tried_models: Vec<String>,
    pub action: RecoveryAction,
}

impl RequestError {
    pub fn new(
        identity: impl Into<String>,
        kind: crate::llm_error::LlmFailureKind,
        error: impl Into<String>,
        model: impl Into<String>,
        has_images: bool,
        recovery_attempt: u32,
        tried_models: Vec<String>,
    ) -> Self {
        Self {
            identity: identity.into(),
            kind,
            error: error.into(),
            model: model.into(),
            primary_model: String::new(),
            account: None,
            has_images,
            recovery_attempt,
            tried_models,
            action: RecoveryAction::Unhandled,
        }
    }

    /// 这一页本来的模型（见 [`Self::primary_model`]）。
    pub fn with_primary_model(mut self, model: impl Into<String>) -> Self {
        self.primary_model = model.into();
        self
    }

    /// 失败的请求用的订阅账号（见 [`Self::account`]）。
    pub fn with_account(mut self, account: Option<(String, String)>) -> Self {
        self.account = account;
        self
    }

    pub fn is_handled(&self) -> bool {
        self.action != RecoveryAction::Unhandled
    }

    pub fn retry(&mut self) {
        if !self.is_handled() {
            self.action = RecoveryAction::Retry;
        }
    }

    pub fn compact_and_retry(&mut self) {
        if !self.is_handled() {
            self.action = RecoveryAction::CompactAndRetry;
        }
    }

    pub fn strip_images_and_retry(&mut self) {
        if !self.is_handled() {
            self.action = RecoveryAction::StripImagesAndRetry;
        }
    }

    pub fn switch_model(&mut self, model: impl Into<String>) {
        if !self.is_handled() {
            self.action = RecoveryAction::SwitchModelAndRetry(model.into());
        }
    }
}

/// Order slots on the `agent/step-start` waterfall. Reminders are appended in
/// slot order, so two handlers injecting on the same step land in a fixed
/// sequence instead of one decided by plugin mount order.
/// 工作区规约（`AGENTS.md`）。排在所有提醒最前：它是这一步的**规则**，其余提醒
/// 都是在这些规则之下的具体催办。
pub const ORDER_STEP_START_INSTRUCTIONS: i32 = 5;
/// 跨会话长期记忆（`MEMORY.md` 索引）。排在工程规约之后、待办之前。
pub const ORDER_STEP_START_MEMORY: i32 = 7;
/// 用户在文件面板里直接改了文件（GUI）：排在待办之前，先知道文件变了再催办。
pub const ORDER_STEP_START_USER_EDITS: i32 = 8;
/// MCP App 界面交来的最新状态（`ui/update-model-context`）：同属「外面变了」，排在用户
/// 改文件之后、待办之前。
pub const ORDER_STEP_START_MCP_APPS: i32 = 9;
pub const ORDER_STEP_START_TODO: i32 = 10;
/// 技能目录（`<system-reminder>`，主会话 / `listings: true` 的子代理才有）。
pub const ORDER_STEP_START_SKILLS: i32 = 11;
/// 工作流目录。排在技能之后。
pub const ORDER_STEP_START_WORKFLOWS: i32 = 12;
/// 子代理名册。`task` 这一页叫得动时才发。
pub const ORDER_STEP_START_ROSTER: i32 = 13;
/// 目标模式的定期自查（每用掉一批请求提醒模型对照完成标准收尾）。
pub const ORDER_STEP_START_GOAL: i32 = 20;
/// Disk / dynamic Cordis plugins (`host.on("agent/step-start", ...)`). Behind
/// the built-ins: a script may add to the turn's discipline, not outrank it.
pub const ORDER_STEP_START_DYNAMIC: i32 = 50;

/// 上下文条目放在哪（docs/HARNESS-POLICY.md 第 3 节）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ContextPlace {
    /// 整场对话的背景（规约、记忆、目录、名册）。会话还没向模型发过任何请求时，
    /// 循环把它放在第一条用户消息**之前**：每个新会话的请求在用户消息之前逐字节
    /// 相同，上游前缀缓存能跨会话命中。已经发过之后和 [`Self::Tail`] 一样追加到
    /// 尾部——那时再往前插会改写已经发出去的前缀。
    Preamble,
    /// 对这一步的催办，追加在历史尾部。
    Tail,
}

/// 一条上下文条目什么时候真的进历史。判据都对照**模型看得到的历史**里这一项最近
/// 的一份副本（认副本靠 [`ContextItem::markers`]），所以会话开始、中途变了、压缩
/// 吃掉副本、`/resume` 回放旧版都由同一条规则覆盖。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refresh {
    /// 每次都注（催办）。
    Every,
    /// 和最近一份副本不同才注；没有副本也注（规约、记忆、目录、名册）。
    Changed,
    /// 有过副本、且最近一份和这次不同才注（撤回说明：从没发过目录就不必撤回）。
    Replace,
    /// 整段会话日志里出现过一次就不再注，压缩后也不补（一次性的背景说明）。
    Once,
}

/// `agent/step-start` 上的一条注入：带 id，放哪、要不要注由循环按 [`Refresh`]
/// 统一判断（docs/HARNESS-POLICY.md 第 3 节）。内置和插件用的是同一种条目。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ContextItem {
    /// 稳定名（`"memory"`、`"todo.watch"`、`"plugin:guard"`）。同 id 可以有多条。
    pub id: String,
    pub place: ContextPlace,
    /// 同一位置内的先后；同 order 按放进来的先后。
    pub order: i32,
    /// 原样进模型历史（自带 `<system-reminder>` 包裹）。
    pub body: String,
    pub refresh: Refresh,
    /// 认历史里哪几条是这一项的副本：文本以其中之一开头。空 = [`default_marker`]。
    /// 一项有两种形态（目录 / 撤回说明）时两个都列上，最近的那条才算数。
    pub markers: Vec<String>,
}

impl ContextItem {
    /// 每次都注的一条（[`Refresh::Every`]）。
    pub fn new(
        id: impl Into<String>,
        place: ContextPlace,
        order: i32,
        body: impl Into<String>,
    ) -> Self {
        Self {
            id: id.into(),
            place,
            order,
            body: body.into(),
            refresh: Refresh::Every,
            markers: Vec::new(),
        }
    }

    pub fn tail(id: impl Into<String>, order: i32, body: impl Into<String>) -> Self {
        Self::new(id, ContextPlace::Tail, order, body)
    }

    pub fn preamble(id: impl Into<String>, order: i32, body: impl Into<String>) -> Self {
        Self::new(id, ContextPlace::Preamble, order, body)
    }

    pub fn refresh(mut self, refresh: Refresh) -> Self {
        self.refresh = refresh;
        self
    }

    pub fn marker(mut self, marker: impl Into<String>) -> Self {
        self.markers.push(marker.into());
        self
    }

    /// 认副本用的开头：显式给的，没给就按正文推（[`default_marker`]）。
    pub fn effective_markers(&self) -> Vec<String> {
        if self.markers.is_empty() {
            vec![default_marker(&self.body)]
        } else {
            self.markers.clone()
        }
    }

    /// `text` 是不是这一项的一份副本。
    pub fn is_copy(&self, text: &str) -> bool {
        self.effective_markers()
            .iter()
            .any(|m| !m.is_empty() && text.starts_with(m.as_str()))
    }
}

/// 压掉条目 / 段 / 续跑票用的 id 写法：全名，或 `前缀*`（与预设常驻工具名单同一写法）。
pub fn id_matches(pattern: &str, id: &str) -> bool {
    match pattern.strip_suffix('*') {
        Some(prefix) => id.starts_with(prefix),
        None => pattern == id,
    }
}

/// 没给标记时认副本用的开头：正文头一行；正文以 `<system-reminder>` 那一行开头时
/// 取头两行（只取第一行的话，所有提醒都长一个样）。所以正文的标题行要稳定。
pub fn default_marker(body: &str) -> String {
    let mut lines = body.split_inclusive('\n');
    let first = lines.next().unwrap_or_default();
    if first.trim_end() == "<system-reminder>" {
        let second = lines.next().unwrap_or_default();
        format!("{first}{}", second.trim_end_matches('\n'))
    } else {
        first.trim_end_matches('\n').to_string()
    }
}

/// `agent/step-start` payload. Runs before every sampling step, including the
/// first one of the turn and the ones after an `agent/turn-end` continuation.
/// Handlers call [`StepStart::put`] to queue a [`ContextItem`] ahead of the
/// sample.
///
/// This is the "every step" grain. `agent/pre-step` fires once per user prompt
/// and `agent/turn-end` once per ending — neither can watch a turn as it runs.
///
/// Handlers **return items only**: the loop resolves them against the history
/// ([`Refresh`]) and owns the append, so a reminder can never land between a
/// `tool_calls` row and its `ToolExecute` rows.
#[derive(Clone, Debug, Default)]
pub struct StepStart {
    /// Sampling steps already taken in this turn — 0 on the first step, and it
    /// keeps counting across turn-end continuations. A handler with per-turn
    /// state rearms on 0; the loop holds no state on anyone's behalf.
    pub step: usize,
    /// `Sessions::identity()` of the running turn — see [`TurnEnd::identity`]
    /// for why it rides the payload.
    pub identity: String,
    items: Vec<ContextItem>,
    suppressed: Vec<String>,
}

impl StepStart {
    pub fn new(step: usize, identity: impl Into<String>) -> Self {
        Self {
            step,
            identity: identity.into(),
            items: Vec::new(),
            suppressed: Vec::new(),
        }
    }

    /// 排一条条目。注不注、放哪由循环解析（[`Refresh`]、[`ContextPlace`]）。
    pub fn put(&mut self, item: ContextItem) {
        self.items.push(item);
    }

    /// 压掉这一步里 id 对得上的条目（全名或 `前缀*`，[`id_matches`]）——不论谁排的、
    /// 排在压之前还是之后：在 [`Self::into_items`] 里统一做，和插件挂载先后无关。
    pub fn suppress(&mut self, pattern: impl Into<String>) {
        self.suppressed.push(pattern.into());
    }

    /// 这一步排进来的条目，按放进来的先后（还没解析、还没压）。
    pub fn items(&self) -> &[ContextItem] {
        &self.items
    }

    /// 这一步要压的 id 写法。
    pub fn suppressed(&self) -> &[String] {
        &self.suppressed
    }

    /// 压过之后的条目，按放进来的先后（还没对照历史）。
    pub fn into_items(self) -> Vec<ContextItem> {
        let suppressed = self.suppressed;
        self.items
            .into_iter()
            .filter(|i| !suppressed.iter().any(|p| id_matches(p, &i.id)))
            .collect()
    }

    /// 压过之后全部条目的正文，按槽位排（同槽前导在前、再按先后），**不对照历史**——
    /// 只用来看「这一步各插件想注什么」。真正进历史的是循环解析之后的那些。
    pub fn into_reminders(self) -> Vec<String> {
        let (mut all, tail): (Vec<_>, Vec<_>) = self
            .into_items()
            .into_iter()
            .partition(|i| i.place == ContextPlace::Preamble);
        all.extend(tail);
        all.sort_by_key(|i| i.order);
        all.into_iter().map(|i| i.body).collect()
    }

    /// True for the user-facing session (root or any tab). Subagent turns are `child-*`.
    pub fn is_main_session(&self) -> bool {
        is_main_identity(&self.identity)
    }
}

/// `agent/step-end` 上这一步交出了什么（docs/HARNESS-POLICY.md P4）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StepKind {
    /// 发了工具调用，结果都已经落进历史。
    Tools,
    /// 只有推理，没有正文也没有工具调用。
    Empty,
}

/// 连续相同的工具步属于哪一档（检测在循环里，阈值在策略里）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RepeatClass {
    /// 全是原样重复几乎不会有进展的工具（读同一个文件、写同一份清单）。
    Tight,
    Normal,
    /// 只有一颗 `bash true` 的空转。
    Noop,
}

impl RepeatClass {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Tight => "tight",
            Self::Normal => "normal",
            Self::Noop => "noop",
        }
    }
}

/// 内置循环守卫（`loop-guard`）的槽位；脚本默认 50。
pub const ORDER_STEP_END_GUARD: i32 = 10;
pub const ORDER_STEP_END_DYNAMIC: i32 = 50;

#[derive(Clone, Debug)]
struct StopVote {
    id: String,
    order: i32,
    reason: String,
}

/// `agent/step-end` payload：一步收尾之后（工具结果都落完，或一次空采样之后）、下一次
/// 采样之前。载荷是循环数出来的**事实**（这一步交出了什么、连着几次空采样、连着几步
/// 一模一样）；要提醒什么、到几次停下是**策略**，由 handler 排条目、投停下票
/// （docs/HARNESS-POLICY.md P4）。内置策略是 `loop-guard` 的 `loop.empty` /
/// `loop.stationary`，插件按 id 压掉它们换自己的。
///
/// 循环自己留一道压不掉的兜底上限：策略全被压掉也不会无限空转。
#[derive(Clone, Debug)]
pub struct StepEnd {
    /// 这一步是这一轮的第几次采样（从 0 数，同 [`StepStart::step`]）。
    pub step: usize,
    pub identity: String,
    pub kind: StepKind,
    /// 这一步调了哪些工具（按模型给的顺序）。空采样时为空。
    pub tools: Vec<String>,
    /// 连着几次空采样（这一步算在内）。工具步为 0。
    pub empty_streak: u32,
    /// 和前面连着几步一模一样（这一步算在内；参数键序、同一步里调用的先后不算变化）。
    /// 空采样时为 0。
    pub repeat_run: u32,
    /// 这串重复报的工具名（这一步里字典序最小的那颗）。
    pub repeat_tool: String,
    pub repeat_class: RepeatClass,
    items: Vec<ContextItem>,
    stops: Vec<StopVote>,
    suppressed: Vec<String>,
}

impl StepEnd {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        step: usize,
        identity: impl Into<String>,
        kind: StepKind,
        tools: Vec<String>,
        empty_streak: u32,
        repeat_run: u32,
        repeat_tool: impl Into<String>,
        repeat_class: RepeatClass,
    ) -> Self {
        Self {
            step,
            identity: identity.into(),
            kind,
            tools,
            empty_streak,
            repeat_run,
            repeat_tool: repeat_tool.into(),
            repeat_class,
            items: Vec::new(),
            stops: Vec::new(),
            suppressed: Vec::new(),
        }
    }

    /// 排一条下一次采样前要落的条目（同 [`StepStart::put`]，循环按 [`Refresh`] 解析）。
    pub fn put(&mut self, item: ContextItem) {
        self.items.push(item);
    }

    /// 投一张「停下这一轮」的票。`reason` 是给用户看的说明（记成这一轮的失败原因，
    /// 不进模型历史）。没被压掉的票里 order 最小的说了算。
    pub fn stop(&mut self, id: impl Into<String>, order: i32, reason: impl Into<String>) {
        self.stops.push(StopVote {
            id: id.into(),
            order,
            reason: reason.into(),
        });
    }

    /// 压掉 id 对得上的条目和停下票（全名或 `前缀*`）。
    pub fn suppress(&mut self, pattern: impl Into<String>) {
        self.suppressed.push(pattern.into());
    }

    fn is_suppressed(&self, id: &str) -> bool {
        self.suppressed.iter().any(|p| id_matches(p, id))
    }

    /// 赢的停下票：`(id, reason)`。`None` = 接着跑。
    pub fn decision(&self) -> Option<(&str, &str)> {
        self.stops
            .iter()
            .filter(|s| !self.is_suppressed(&s.id))
            .min_by_key(|s| s.order)
            .map(|s| (s.id.as_str(), s.reason.as_str()))
    }

    /// 压过之后的条目（还没对照历史）。
    pub fn items(&self) -> Vec<ContextItem> {
        self.items
            .iter()
            .filter(|i| !self.is_suppressed(&i.id))
            .cloned()
            .collect()
    }

    pub fn is_main_session(&self) -> bool {
        is_main_identity(&self.identity)
    }
}

/// Order slots on the `agent/turn-end` waterfall. Among votes of the same
/// kind the smaller order wins, so the outcome does not depend on plugin mount
/// order (same reason [`crate::PromptAssembly`] uses slots).
///
/// The kind comes first: any keep-working vote ([`TurnEnd::keep_working`],
/// e.g. the goal or a script) beats any bookkeeping vote
/// ([`TurnEnd::bookkeep_with`], the todo list), whatever their slots —
/// bookkeeping ends the turn and must not swallow a legitimate "not done yet".
/// So `ORDER_TURN_END_TODO` only orders todo against other bookkeeping votes.
pub const ORDER_TURN_END_TODO: i32 = 10;
pub const ORDER_TURN_END_GOAL: i32 = 20;
/// Disk / dynamic Cordis plugins — see [`ORDER_STEP_START_DYNAMIC`].
pub const ORDER_TURN_END_DYNAMIC: i32 = 50;

/// `agent/turn-end` payload. Runs once per turn-ending decision: the model
/// stopped emitting tool calls (or the step budget ran out) and the loop is
/// about to hand control back. Handlers call [`TurnEnd::keep_working`] to say
/// "not yet".
///
/// Handlers **return text only** — the loop owns the `SystemReminder` append,
/// so a reminder can never land between a `tool_calls` row and its
/// `ToolExecute` rows, and "voted but forgot to append" cannot happen.
#[derive(Clone, Debug, Default)]
pub struct TurnEnd {
    /// The model's closing text.
    pub text: String,
    /// How many times this turn has already been continued. Handlers use it to
    /// self-limit; the loop's own cap is a backstop, not a budget to lean on.
    pub rounds: usize,
    /// Always true now: the model answered with non-empty text and no tool
    /// calls. The loop has no step budget any more (it used to call
    /// `agent/turn-end` with `false` when 256 steps ran out), and it never runs
    /// `agent/turn-end` on a failed request, on a sample that carried nothing
    /// but reasoning, or after it stopped a turn that kept repeating the same
    /// tool call. Kept so existing plugins that read it still compile.
    pub ended_with_text: bool,
    /// The user already queued the next message. Handlers **must** respect
    /// this: when the user is steering, do not grab the wheel.
    pub queued_followups: bool,
    /// `Sessions::identity()` of the turn being ended. A waterfall handler only
    /// ever sees the context it registered on (`EventArgs` carries no execution
    /// ctx), and `"sessions"` is isolated per subagent while most services are
    /// not — so a handler that must not act on a child's turn reads this
    /// instead of looking up `"sessions"` itself.
    pub identity: String,
    continuations: Vec<Continuation>,
    suppressed: Vec<String>,
}

/// One handler's vote, plus the bookkeeping it wants to run only if that vote
/// is the one the loop acts on.
#[derive(Clone)]
struct Continuation {
    /// 票的 id（`"todo.bookkeeping"`、`"goal.continue"`、`"plugin:<id>"`），
    /// [`TurnEnd::suppress`] 按它压。
    id: String,
    order: i32,
    reminder: String,
    on_win: Option<std::sync::Arc<dyn Fn() + Send + Sync>>,
    /// `Some` = a bookkeeping vote ([`TurnEnd::bookkeep_with`]): one more step
    /// that may only call these tools, then the turn ends.
    only_tools: Option<Vec<String>>,
}

/// What the loop does with the winning `agent/turn-end` vote.
///
/// Not `Clone`: it may carry the bookkeeping winner's pending charge, and a
/// copy must not be able to spend that quota a second time.
pub struct TurnEndRound {
    /// `<system-reminder>` body the loop appends before the extra step.
    pub reminder: String,
    /// `None` = keep working: the loop runs normal steps again.
    /// `Some(tools)` = bookkeeping: exactly one more sample, offered **only**
    /// these tools; whatever comes back, the turn then ends.
    pub only_tools: Option<Vec<String>>,
    /// A bookkeeping winner's `on_win`, not run yet: the loop may still find
    /// it cannot take the step (tool missing, Stop, compact threshold). See
    /// [`TurnEndRound::charge`].
    charge: Option<std::sync::Arc<dyn Fn() + Send + Sync>>,
}

impl TurnEndRound {
    /// A round without a pending charge (tests, hand-built rounds).
    pub fn new(reminder: impl Into<String>, only_tools: Option<Vec<String>>) -> Self {
        Self {
            reminder: reminder.into(),
            only_tools,
            charge: None,
        }
    }

    /// Run the bookkeeping winner's `on_win`. The loop calls this only once it
    /// is sure the bookkeeping step will actually run; a skipped step charges
    /// nothing, so the handler's quota and "already bookkept" state stay as
    /// they were. Runs at most once. Keep-working winners were charged in
    /// [`TurnEnd::settle_round`] already, so this is a no-op for them.
    pub fn charge(&mut self) {
        if let Some(on_win) = self.charge.take() {
            on_win();
        }
    }
}

impl fmt::Debug for TurnEndRound {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TurnEndRound")
            .field("reminder", &self.reminder)
            .field("only_tools", &self.only_tools)
            .field("charge_pending", &self.charge.is_some())
            .finish()
    }
}

/// Compares what the loop will do; a pending charge is not part of it.
impl PartialEq for TurnEndRound {
    fn eq(&self, other: &Self) -> bool {
        self.reminder == other.reminder && self.only_tools == other.only_tools
    }
}

impl Eq for TurnEndRound {}

impl fmt::Debug for Continuation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Continuation")
            .field("id", &self.id)
            .field("order", &self.order)
            .field("reminder", &self.reminder)
            .field("on_win", &self.on_win.is_some())
            .field("only_tools", &self.only_tools)
            .finish()
    }
}

impl TurnEnd {
    pub fn new(
        text: impl Into<String>,
        rounds: usize,
        ended_with_text: bool,
        queued_followups: bool,
        identity: impl Into<String>,
    ) -> Self {
        Self {
            text: text.into(),
            rounds,
            ended_with_text,
            queued_followups,
            identity: identity.into(),
            continuations: Vec::new(),
            suppressed: Vec::new(),
        }
    }

    /// 压掉 id 对得上的票（全名或 `前缀*`，[`id_matches`]），不论投在压之前还是
    /// 之后：选赢家时统一跳过。
    pub fn suppress(&mut self, pattern: impl Into<String>) {
        self.suppressed.push(pattern.into());
    }

    /// Vote for another round. `reminder` is the `<system-reminder>` body the
    /// loop appends if this vote wins.
    pub fn keep_working(&mut self, id: impl Into<String>, order: i32, reminder: impl Into<String>) {
        self.continuations.push(Continuation {
            id: id.into(),
            order,
            reminder: reminder.into(),
            on_win: None,
            only_tools: None,
        });
    }

    /// Vote, and run `on_win` only if this vote is the one the loop acts on.
    ///
    /// A handler cannot tell whether it won: handlers registered outside it
    /// vote after it returns, and the winner is picked once the whole chain is
    /// back. So anything that must be charged per *actual* continuation — a
    /// self-limiting quota, a counter the user sees — belongs here rather than
    /// next to the `keep_working` call, where it would be spent on rounds this
    /// handler never got.
    pub fn keep_working_with(
        &mut self,
        id: impl Into<String>,
        order: i32,
        reminder: impl Into<String>,
        on_win: impl Fn() + Send + Sync + 'static,
    ) {
        self.continuations.push(Continuation {
            id: id.into(),
            order,
            reminder: reminder.into(),
            on_win: Some(std::sync::Arc::new(on_win)),
            only_tools: None,
        });
    }

    /// Ask for one **bookkeeping** step instead of another round of work: the
    /// loop appends `reminder`, samples once with only `only_tools` offered to
    /// the model, runs those calls, and then ends the turn whatever came back.
    ///
    /// A bookkeeping vote never preempts a keep-working vote: ending the turn
    /// after bookkeeping would silently drop someone else's legitimate "not
    /// done yet" (an active goal, a plugin). Among bookkeeping votes the
    /// smallest order wins as usual. `on_win` runs only if this vote wins
    /// **and** the loop then actually takes the step: [`TurnEnd::settle_round`]
    /// hands it over as [`TurnEndRound::charge`], which the loop calls once it
    /// knows the step is not skipped (tool missing, Stop, compact threshold).
    pub fn bookkeep_with(
        &mut self,
        id: impl Into<String>,
        order: i32,
        reminder: impl Into<String>,
        only_tools: &[&str],
        on_win: impl Fn() + Send + Sync + 'static,
    ) {
        self.continuations.push(Continuation {
            id: id.into(),
            order,
            reminder: reminder.into(),
            on_win: Some(std::sync::Arc::new(on_win)),
            only_tools: Some(only_tools.iter().map(|t| t.to_string()).collect()),
        });
    }

    /// The winning **keep-working** reminder, or `None` when the turn may end —
    /// including when the winner is a bookkeeping vote (that one ends the
    /// turn after a restricted step; read it with [`TurnEnd::decision_tools`]
    /// / [`TurnEnd::settle_round`]). Read-only.
    pub fn decision(&self) -> Option<&str> {
        self.winner()
            .filter(|c| c.only_tools.is_none())
            .map(|c| c.reminder.as_str())
    }

    /// The winning vote's tool restriction: `Some` when the winner is a
    /// bookkeeping vote ([`TurnEnd::bookkeep_with`]).
    pub fn decision_tools(&self) -> Option<&[String]> {
        self.winner().and_then(|c| c.only_tools.as_deref())
    }

    /// [`TurnEnd::decision`], plus the winner's `on_win`. Keep-working winners
    /// only: a bookkeeping winner gives `None` and is not charged — a caller
    /// that only knows "reminder, keep going" would otherwise continue with
    /// every tool, which is exactly what bookkeeping exists to prevent.
    #[deprecated(
        note = "use `settle_round()`: it says whether the winner is a bookkeeping step (`only_tools`)"
    )]
    pub fn settle(self) -> Option<String> {
        let round = self.settle_round()?;
        round.only_tools.is_none().then_some(round.reminder)
    }

    /// The winner and its kind: keep working, or one restricted bookkeeping
    /// step. Consuming on purpose: `on_win` is a side effect, so "settled
    /// twice, charged twice" cannot be written. A keep-working winner is
    /// charged here; a bookkeeping winner's charge is handed to the caller
    /// ([`TurnEndRound::charge`]) because the step may still be skipped.
    pub fn settle_round(self) -> Option<TurnEndRound> {
        let win = self.winner()?;
        let charge = match (&win.only_tools, &win.on_win) {
            (None, Some(on_win)) => {
                on_win();
                None
            }
            (Some(_), on_win) => on_win.clone(),
            (None, None) => None,
        };
        Some(TurnEndRound {
            reminder: win.reminder.clone(),
            only_tools: win.only_tools.clone(),
            charge,
        })
    }

    /// Keep-working votes beat bookkeeping votes; within a kind the smallest
    /// order wins, ties go to whoever voted first. 被压掉的票不参选。
    fn winner(&self) -> Option<&Continuation> {
        self.continuations
            .iter()
            .filter(|c| !self.suppressed.iter().any(|p| id_matches(p, &c.id)))
            .min_by_key(|c| (c.only_tools.is_some(), c.order))
    }

    /// True for the user-facing session (root or any tab). Subagent turns are `child-*`.
    pub fn is_main_session(&self) -> bool {
        is_main_identity(&self.identity)
    }
}

#[cfg(test)]
mod step_start_tests {
    use super::*;

    /// 不对照历史的全量视图按槽位排，一条都不丢。
    #[test]
    fn into_reminders_sorts_by_slot_and_drops_nothing() {
        let mut step = StepStart::new(0, "main");
        step.put(ContextItem::tail("todo", ORDER_STEP_START_TODO, "todo"));
        step.put(ContextItem::preamble(
            "memory",
            ORDER_STEP_START_MEMORY,
            "memory",
        ));
        step.put(ContextItem::preamble(
            "rules",
            ORDER_STEP_START_INSTRUCTIONS,
            "rules",
        ));
        assert_eq!(step.into_reminders(), ["rules", "memory", "todo"]);
    }

    /// 没给标记就认正文的标题行；`<system-reminder>` 那一行不算标题。
    #[test]
    fn default_marker_is_the_heading_line() {
        assert_eq!(
            default_marker("<system-reminder>\n# 长期记忆\n\n正文\n</system-reminder>"),
            "<system-reminder>\n# 长期记忆"
        );
        assert_eq!(default_marker("plain line\nmore"), "plain line");
        assert_eq!(default_marker("single"), "single");
        let item = ContextItem::tail("x", 1, "<system-reminder>\n# 标题\n正文");
        assert!(item.is_copy("<system-reminder>\n# 标题\n旧正文"));
        assert!(!item.is_copy("<system-reminder>\n# 别的\n正文"));
    }

    /// 压是最后统一做的：压在排之前也算；`前缀*` 一次压一组。
    #[test]
    fn suppress_drops_matching_items_whenever_it_was_asked() {
        let mut step = StepStart::new(0, "main");
        step.suppress("todo.*");
        step.put(ContextItem::tail("todo.watch", 10, "watch"));
        step.put(ContextItem::tail("todo.carried", 10, "carried"));
        step.put(ContextItem::preamble("memory", 7, "memory"));
        step.suppress("memory");
        step.put(ContextItem::tail("goal.checkin", 20, "goal"));
        assert_eq!(step.into_reminders(), ["goal"]);
        assert!(id_matches("plugin:*", "plugin:guard"));
        assert!(!id_matches("plugin:guard", "plugin:guard2"));
    }

    /// 显式标记可以有几个（目录 / 撤回说明），任一开头都算副本。
    #[test]
    fn explicit_markers_replace_the_default() {
        let item = ContextItem::preamble("skills.listing", 11, "<system-reminder>\n可用技能…")
            .marker("<system-reminder>\n可用技能")
            .marker("<system-reminder>\n技能目录不再适用");
        assert!(item.is_copy("<system-reminder>\n技能目录不再适用：…"));
        assert!(!item.is_copy("<system-reminder>\n可用工作流"));
    }
}

#[cfg(test)]
mod turn_end_tests {
    use super::*;

    /// 压掉的票不参选：不论投在压之前还是之后，下一张票接着赢。
    #[test]
    fn a_suppressed_vote_never_wins() {
        let mut end = TurnEnd::new("ok", 0, true, false, "main");
        end.suppress("goal.*");
        end.keep_working("goal.continue", ORDER_TURN_END_GOAL, "继续目标");
        end.bookkeep_with(
            "todo.bookkeeping",
            ORDER_TURN_END_TODO,
            "记账",
            &["todo_write"],
            || {},
        );
        assert_eq!(end.decision(), None);
        assert_eq!(end.decision_tools(), Some(&["todo_write".to_string()][..]));
        end.suppress("todo.bookkeeping");
        assert!(end.settle_round().is_none());
    }

    #[test]
    fn a_keep_working_vote_beats_a_lower_slot_bookkeeping_vote() {
        let mut end = TurnEnd::new("ok", 0, true, false, "main");
        end.bookkeep_with(
            "todo.bookkeeping",
            ORDER_TURN_END_TODO,
            "记账",
            &["todo_write"],
            || {},
        );
        end.keep_working("goal.continue", ORDER_TURN_END_GOAL, "继续目标");
        assert_eq!(end.decision(), Some("继续目标"));
        assert_eq!(end.decision_tools(), None);
        assert_eq!(
            end.settle_round(),
            Some(TurnEndRound::new("继续目标", None))
        );
    }

    #[test]
    fn a_lone_bookkeeping_vote_carries_its_tool_list() {
        let charged = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let mut end = TurnEnd::new("ok", 0, true, false, "main");
        let c = charged.clone();
        end.bookkeep_with(
            "todo.bookkeeping",
            ORDER_TURN_END_TODO,
            "记账",
            &["todo_write"],
            move || {
                c.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            },
        );
        assert_eq!(end.decision_tools(), Some(&["todo_write".to_string()][..]));
        assert_eq!(end.decision(), None, "bookkeeping is not keep-working");
        let mut round = end.settle_round().unwrap();
        assert_eq!(
            round,
            TurnEndRound::new("记账", Some(vec!["todo_write".into()]))
        );
        assert_eq!(
            charged.load(std::sync::atomic::Ordering::SeqCst),
            0,
            "not charged until the loop knows the step runs"
        );
        round.charge();
        round.charge();
        assert_eq!(charged.load(std::sync::atomic::Ordering::SeqCst), 1);
    }

    #[test]
    fn a_keep_working_winner_is_charged_on_settle() {
        let charged = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let mut end = TurnEnd::new("ok", 0, true, false, "main");
        let c = charged.clone();
        end.keep_working_with("goal.continue", ORDER_TURN_END_GOAL, "继续", move || {
            c.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        });
        let mut round = end.settle_round().unwrap();
        assert_eq!(charged.load(std::sync::atomic::Ordering::SeqCst), 1);
        round.charge();
        assert_eq!(charged.load(std::sync::atomic::Ordering::SeqCst), 1);
    }

    #[test]
    #[allow(deprecated)]
    fn the_old_settle_does_not_turn_bookkeeping_into_keep_working() {
        let charged = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let mut end = TurnEnd::new("ok", 0, true, false, "main");
        let c = charged.clone();
        end.bookkeep_with(
            "todo.bookkeeping",
            ORDER_TURN_END_TODO,
            "记账",
            &["todo_write"],
            move || {
                c.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            },
        );
        assert_eq!(end.settle(), None);
        assert_eq!(charged.load(std::sync::atomic::Ordering::SeqCst), 0);
    }
}

#[cfg(test)]
mod thinking_signature_tests {
    use super::*;

    #[test]
    fn split_reasoning_signature_strips_tags() {
        let (vis, sig) = split_reasoning_signature("plan <signature>abc123</signature> more");
        assert_eq!(vis, "plan  more");
        assert_eq!(sig.as_deref(), Some("abc123"));
    }

    #[test]
    fn visible_reasoning_hides_redacted_and_empty() {
        assert!(visible_reasoning_text("[REDACTED]").is_empty());
        assert!(visible_reasoning_text("  <signature>x</signature>  ").is_empty());
        assert_eq!(visible_reasoning_text("hello"), "hello");
    }

    /// 截图泄露形态：开标签已在上流被吃掉，卡片正文以 `AQEA…</signature>` 开头。
    #[test]
    fn orphan_close_tag_keeps_only_summary() {
        let raw = "AQEAxY98byFUH9pW8-HCEzli3wAAAAAa3tDxKPiNBnLBNry-_0wFAUfhbZ8akGc_JDMPVT78QAPrltzmOdjrXDkEdQgh5GrtXfMTI1Ub-f8tjh9j19Ixgumhhy-RGzb7x8-GNlii_jxbue8sLVH_7cyo0QJo-</signature>\n用户问有哪些未提交的改动。运行 git status / git diff --stat。";
        let (vis, sig) = split_reasoning_signature(raw);
        assert!(
            vis.contains("用户问有哪些未提交的改动"),
            "summary must remain: {vis:?}"
        );
        assert!(
            !vis.contains("AQEA"),
            "ciphertext must not stay in display: {vis:?}"
        );
        assert!(!vis.contains("signature"), "{vis:?}");
        assert!(sig.as_deref().unwrap_or("").starts_with("AQEA"), "{sig:?}");
        assert_eq!(visible_reasoning_text(raw).trim(), vis.trim());
    }

    #[test]
    fn complete_signature_block_before_summary() {
        let raw = "<signature>AQEA2beLGUvG15nxB7aU1yzeSAAAAAD_8I2L0_eT47qUHUfgrdh75HVzX6Plt1zzvm-p8t0w55muUPAs4o_03bOuwP_gkvkxlWbV9fzekYsaGtwWTMhex73N13a2Ju5Ft8hnxSz9Yo0EFWTFBQh07hqdSJ-lsn5kleBp3CZwGyCqci5tQ8WkEMAdrfgH41ds6ugH1KgOCcWWGCbwVZ8RD2YpHSU-</signature>\n输出是空的？git status --porcelain 无输出说明没有未提交改动。";
        assert_eq!(
            visible_reasoning_text(raw).trim(),
            "输出是空的？git status --porcelain 无输出说明没有未提交改动。"
        );
        let (_, sig) = split_reasoning_signature(raw);
        assert!(sig.as_deref().unwrap_or("").starts_with("AQEA"), "{sig:?}");
    }

    #[test]
    fn bare_signature_blob_hides_ciphertext() {
        let raw = "AQEAxY98byFUH9pW8-HCEzli3wAAAAAa3tDxKPiNBnLBNry-_0wFAUfhbZ8akGc_JDMPVT78QAPrltzmOdjrXDkEdQgh5GrtXfMTI1Ub-f8tjh9j19Ixgumhhy-RGzb7x8-GNlii_jxbue8sLVH_7cyo0QJo-";
        assert!(
            visible_reasoning_text(raw).is_empty(),
            "bare ciphertext must not paint"
        );
        let (vis, sig) = split_reasoning_signature(raw);
        assert!(vis.is_empty(), "{vis:?}");
        assert_eq!(sig.as_deref(), Some(raw));
    }

    #[test]
    fn display_reasoning_prefers_thinking_blocks_over_leaky_reasoning() {
        let out = LlmOutput {
            reasoning:
                "AQEAxY98byFUH9pW8-HCEzli3wAAAAAa3tDx-</signature>\n\n用户问有哪些未提交的改动。"
                    .into(),
            thinking_blocks: vec![ThinkingBlock::Thinking {
                thinking: "用户问有哪些未提交的改动。".into(),
                signature: "AQEAxY98byFUH9pW8-HCEzli3wAAAAAa3tDx-".into(),
            }],
            ..LlmOutput::default()
        };
        assert_eq!(out.display_reasoning(), "用户问有哪些未提交的改动。");
        assert!(!out.display_reasoning().contains("AQEA"));
        assert!(!out.display_reasoning().contains("signature"));
    }

    #[test]
    fn display_reasoning_falls_back_to_stripping_leaky_reasoning() {
        let out = LlmOutput {
            reasoning: "AQEAxY98byFUH9pW8-HCEzli3wAAAAAa3tDx-</signature>\n\n确认一下是不是仓库、分支状态。".into(),
            ..LlmOutput::default()
        };
        assert_eq!(
            out.display_reasoning().trim(),
            "确认一下是不是仓库、分支状态。"
        );
    }

    #[test]
    fn thinking_block_needs_signature_to_replay() {
        assert!(!ThinkingBlock::Thinking {
            thinking: "x".into(),
            signature: String::new(),
        }
        .is_replayable());
        assert!(ThinkingBlock::Thinking {
            thinking: "x".into(),
            signature: "sig".into(),
        }
        .is_replayable());
        assert!(ThinkingBlock::RedactedThinking {
            data: "blob".into(),
        }
        .is_replayable());
    }
}
