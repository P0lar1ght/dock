//! Number projected notifications for history/subscribe. Does not change spine events.

use std::collections::HashSet;
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};
use tokio::sync::broadcast;

use dock_spine::{
    agent_message_note, approval_note, side_note_text, Ask, CompactProgress, CompactStatus,
    ElicitPrompt, LogEvent, NoticeKind, PageToolInput, PageToolOutput, PermissionOptionKind,
    PermissionPrompt, Sessions, TurnEndStatus, UserImage, AUTO_COMPACT_FAILED_PREFIX,
    COMPACT_NOTICE, INTERRUPTED_TOOL_RESULT, PERMISSION_DENIED_TOOL_RESULT, ROOT_IDENTITY,
    STEER_REMINDER,
};

use crate::protocol::LIVE_THREAD_ID;

const BROADCAST_CAP: usize = 256;

#[derive(Clone, Debug)]
pub struct ProjectedEvent {
    pub seq: u64,
    pub method: String,
    /// 发出它的页（`main` / `main#N`）。订阅按页匹配，见 `ws.rs`。
    pub page: String,
    /// 推送时这一页在协议里的 `threadId`（第 1 页 `live`，其它页是会话 id）。
    pub thread_id: String,
    pub turn_id: String,
    pub timestamp: String,
    pub payload: Value,
}

impl ProjectedEvent {
    pub fn as_notification(&self) -> Value {
        self.as_notification_as(&self.thread_id)
    }

    /// 以订阅方用的 `threadId` 推送：第 1 页既可以按 `live` 也可以按会话 id 订。
    pub fn as_notification_as(&self, thread_id: &str) -> Value {
        let mut params = flatten_payload(&self.payload);
        params.insert("seq".into(), json!(self.seq));
        params.insert("transcriptSeq".into(), json!(self.seq));
        params.insert("threadId".into(), json!(thread_id));
        params.insert("turnId".into(), json!(self.turn_id));
        params.insert("timestamp".into(), json!(self.timestamp));
        json!({
            "method": self.method,
            "params": params
        })
    }

    pub fn as_history_item(&self) -> Value {
        self.as_history_item_as(&self.thread_id)
    }

    pub fn as_history_item_as(&self, thread_id: &str) -> Value {
        let mut payload = flatten_payload(&self.payload);
        payload.insert("threadId".into(), json!(thread_id));
        payload.insert("turnId".into(), json!(self.turn_id));
        json!({
            "timestamp": self.timestamp,
            "threadId": thread_id,
            "turnId": self.turn_id,
            "seq": self.seq,
            "method": self.method,
            "payload": payload
        })
    }
}

/// 流式增量：一个 token 一条，长会话里开着的页能攒上几十万条。
const STREAM_DELTAS: [&str; 2] = ["item/message_delta", "item/reasoning_delta"];

/// 整份历史交给客户端时（`thread/history` / `subagent/history`），把同一轮里连着的流式
/// 增量并起来：连着的 N 条（N ≥ 3）留两条——前 N-1 条并成一条（正文接起来，时间用第一条的、
/// `seq` 用第 N-1 条的），最后一条原样。
///
/// - 客户端按 `seq` 去重：并起来那条的 `seq` 盖住它带的全部正文，拉历史期间攒下的推送
///   照样按 `seq` 接得上，不重复也不漏。
/// - 起止时间都在（第一条的时间是开始、最后一条是结束），按事件时间算用时的界面照算。
/// - 只在给整份历史时并：内存里的投影原样留着，之后的推送照常一条条来。
pub fn compact_stream_deltas(events: Vec<ProjectedEvent>) -> Vec<ProjectedEvent> {
    let mut out = Vec::with_capacity(events.len());
    let mut run: Vec<ProjectedEvent> = Vec::new();
    for event in events {
        let joins = run.first().is_some_and(|head| {
            head.method == event.method && head.turn_id == event.turn_id && head.page == event.page
        });
        if !joins {
            flush_stream_run(&mut run, &mut out);
        }
        if STREAM_DELTAS.contains(&event.method.as_str()) {
            run.push(event);
        } else {
            out.push(event);
        }
    }
    flush_stream_run(&mut run, &mut out);
    out
}

fn flush_stream_run(run: &mut Vec<ProjectedEvent>, out: &mut Vec<ProjectedEvent>) {
    if run.len() < 3 {
        out.append(run);
        return;
    }
    let last = run.pop().expect("至少三条");
    let seq = run.last().map_or(0, |e| e.seq);
    let mut text = String::new();
    for e in run.iter() {
        if let Some(delta) = e.payload.get("delta").and_then(Value::as_str) {
            text.push_str(delta);
        }
    }
    let mut head = run.drain(..).next().expect("至少两条");
    head.seq = seq;
    if let Some(obj) = head.payload.as_object_mut() {
        obj.insert("delta".into(), Value::String(text));
    }
    out.push(head);
    out.push(last);
}

fn flatten_payload(payload: &Value) -> serde_json::Map<String, Value> {
    match payload {
        Value::Object(map) => map.clone(),
        other => {
            let mut m = serde_json::Map::new();
            m.insert("value".into(), other.clone());
            m
        }
    }
}

#[derive(Default)]
struct Projector {
    seq: u64,
    turn_n: u64,
    turn_id: String,
    /// 每条用户消息开的那一轮的 `turnId`，下标就是它在会话日志里是第几条用户消息。
    /// `turnId` 不能直接换算：空闲时手动压缩也会开一轮（[`Transcript::ensure_turn`]）。
    user_turns: Vec<String>,
    last_text: String,
    /// 同 `last_text`，给 `item/reasoning_delta`（模型的思考过程）用。
    last_reasoning: String,
    seen_tools: HashSet<String>,
    pending_tools: HashSet<String>,
    turn_open: bool,
    /// 刚见过插话提示（[`STEER_REMINDER`]）：下一条 `User` 是插话。
    steer_note: bool,
    /// 这一轮最后一次采样的 `LlmOutput::error`。只给没有 `turn-end` 行的旧会话
    /// 回放用（[`Transcript::close_legacy_turn`]）；新记录里 Dock 已经把它算进
    /// `TurnEnd` 的状态了。
    sample_error: Option<String>,
    /// 上一条投过的系统提示：前缀字节稳定，没变就不重复投（省历史体积）。
    last_prompt: Option<String>,
    perm_id: Option<String>,
    ask_id: Option<String>,
    elicit_id: Option<String>,
    /// 已经报过 requested 的队首序号（`front_seq`）。同一条还挂着时再来事件不重报。
    perm_seq: Option<u64>,
    ask_seq: Option<u64>,
    elicit_seq: Option<u64>,
    /// 正在收的这条事件是 [`Sessions::insert_preamble`] 插到首条用户消息之前的
    /// （实时：[`dock_spine::PageLogEvent::preamble`]；回放：按它在日志里的位置）。
    preamble: bool,
}

/// 一页的投影。各页的 `Transcript` 共用网关的一条 broadcast，事件上带着页身份。
pub struct Transcript {
    events: Vec<ProjectedEvent>,
    projector: Projector,
    tx: broadcast::Sender<ProjectedEvent>,
    page: String,
    thread_id: String,
    /// 回放时给事件打的落盘时间（毫秒）；`None` 用当前时间。
    clock: Option<u128>,
    /// 子代理的投影（[`Self::for_child`]）：它的 agent id。事件照样编号、记进自己的
    /// 历史，但推送时包成父线程上的一条 `subagent/event`。
    agent: Option<String>,
}

impl Transcript {
    /// 第 1 页、自带一条 broadcast（单测用）。
    pub fn new() -> Self {
        let (tx, _) = broadcast::channel(BROADCAST_CAP);
        Self::for_page(ROOT_IDENTITY, LIVE_THREAD_ID, tx)
    }

    pub fn for_page(
        page: impl Into<String>,
        thread_id: impl Into<String>,
        tx: broadcast::Sender<ProjectedEvent>,
    ) -> Self {
        Self {
            events: Vec::new(),
            projector: Projector::default(),
            tx,
            page: page.into(),
            thread_id: thread_id.into(),
            clock: None,
            agent: None,
        }
    }

    /// 子代理 `agent_id` 的投影。`page` / `thread_id` 是启动它的那一页：推送走那一页的
    /// 订阅，载荷是 `{ agentId, event }`，`event` 和 `subagent/history` 的条目同形。
    pub fn for_child(
        page: impl Into<String>,
        thread_id: impl Into<String>,
        agent_id: impl Into<String>,
        tx: broadcast::Sender<ProjectedEvent>,
    ) -> Self {
        let mut t = Self::for_page(page, thread_id, tx);
        t.agent = Some(agent_id.into());
        t
    }

    /// 网关共用的那条 broadcast 的容量。
    pub fn channel() -> broadcast::Sender<ProjectedEvent> {
        broadcast::channel(BROADCAST_CAP).0
    }

    /// 这一页换了会话（`thread/start` 等）之后，之后推的事件用新 id。
    pub fn set_thread_id(&mut self, thread_id: impl Into<String>) {
        self.thread_id = thread_id.into();
    }

    /// 这份投影推到哪一页（`main` / `main#N`）。
    pub fn page(&self) -> &str {
        &self.page
    }

    /// `turn_id` 那一轮是第几条用户消息（从 0 数）；不是用户消息开的轮回 `None`。
    pub fn user_ordinal(&self, turn_id: &str) -> Option<usize> {
        self.projector.user_turns.iter().position(|t| t == turn_id)
    }

    /// 第 `ordinal` 条用户消息开的那一轮的 `turnId`（[`Self::user_ordinal`] 反过来）。
    pub fn turn_id_at(&self, ordinal: usize) -> Option<String> {
        self.projector.user_turns.get(ordinal).cloned()
    }

    pub fn latest_seq(&self) -> u64 {
        self.projector.seq
    }

    /// 接下来第 `ahead + 1` 个开出来的轮次的 id（投影按轮次数：`t1`、`t2`…）。
    /// `turn/start` 等在提交**之前**取，回给客户端的 `turnId` 才和投影对得上。
    pub fn next_turn_id(&self, ahead: u64) -> String {
        format!("t{}", self.projector.turn_n + 1 + ahead)
    }

    pub fn history_since(&self, since_seq: u64) -> Vec<ProjectedEvent> {
        self.events
            .iter()
            .filter(|e| e.seq > since_seq)
            .cloned()
            .collect()
    }

    pub fn reset_from_sessions(&mut self, sessions: &Sessions) {
        self.replay(&sessions.events(), &sessions.times());
    }

    /// 从落盘事件重建投影：重开会话（`reset_from_sessions`）和看关着的会话
    /// （`thread/history`）走同一条路。时间戳用落盘时间；每轮按落盘的
    /// [`LogEvent::TurnEnd`] 收尾。更早的会话没有这一行，就在下一条用户消息前、
    /// 以及末尾按它最后一条事件的时间补一个（[`Self::close_legacy_turn`]）——重建
    /// 只发生在页空闲时（`thread/start` / restore 之后、关着的会话）。
    pub fn replay(&mut self, events: &[LogEvent], times: &[SystemTime]) {
        self.events.clear();
        self.projector = Projector::default();
        let ms = |i: usize| times.get(i).map(|t| unix_ms(*t));
        // `insert_preamble` 只在还没有任何模型输出时往首条用户消息前插（还没有用户
        // 消息时追加在尾部，也排在将来那条之前）：日志里排在首条 `User` 之前（没有
        // `User` 就是全部）、且前面没有 `LlmStream` 的注入块就是它放的。
        let first_user = events.iter().position(|e| matches!(e, LogEvent::User(_)));
        let mut sent = false;
        for (i, event) in events.iter().enumerate() {
            // 插话不是新的一轮开头：前一轮由它自己收（带 `steered`），和实时一致。
            let steered = i > 0
                && matches!(&events[i - 1], LogEvent::SystemReminder(t) if t == STEER_REMINDER);
            if matches!(event, LogEvent::User(_)) && i > 0 && !steered {
                self.clock = ms(i - 1);
                self.close_legacy_turn();
            }
            self.clock = ms(i);
            sent |= matches!(event, LogEvent::LlmStream(_));
            let preamble = !sent
                && first_user.is_none_or(|u| i < u)
                && matches!(event, LogEvent::SystemReminder(_));
            self.ingest_page_event(event.clone(), preamble);
        }
        self.clock = events.len().checked_sub(1).and_then(ms);
        self.close_legacy_turn();
        self.clock = None;
    }

    #[cfg(test)]
    pub fn ingest_log(&mut self, event: LogEvent) {
        self.ingest_log_with(event);
    }

    /// 收一条带位置的会话事件（[`dock_spine::PageLogEvent`]）：`preamble` 为真表示
    /// 它在日志里排在首条用户消息之前，投成 `placement: "preamble"`。
    pub fn ingest_page_event(&mut self, event: LogEvent, preamble: bool) {
        self.projector.preamble = preamble;
        self.ingest_log_with(event);
        self.projector.preamble = false;
    }

    /// 收一条事件。用户消息带的图直接从事件里取（[`LogEvent::User`] 自带像素），
    /// 实时推送和回放走同一条路。
    pub fn ingest_log_with(&mut self, event: LogEvent) {
        match event {
            LogEvent::User(msg) => {
                let text = msg.text.clone();
                let user_attachments = user_attachment_values(&msg.images);
                // 插话在一轮进行中送达：投影上仍从它开新的一轮（气泡排在它之前的
                // 工作后面），前一段以 `steered` 收尾，客户端别把它当成真的结束。
                let steered = std::mem::take(&mut self.projector.steer_note);
                if steered && self.projector.turn_open {
                    self.projector.turn_open = false;
                    self.push(
                        "turn/completed",
                        json!({ "status": "completed", "steered": true }),
                    );
                } else {
                    self.complete_turn_if_open();
                }
                self.projector.turn_n += 1;
                self.projector.turn_id = format!("t{}", self.projector.turn_n);
                self.projector.last_text.clear();
                self.projector.last_reasoning.clear();
                self.projector.sample_error = None;
                self.projector.seen_tools.clear();
                self.projector.pending_tools.clear();
                self.projector.turn_open = true;
                let turn_id = self.projector.turn_id.clone();
                self.projector.user_turns.push(turn_id.clone());
                self.push("turn/started", json!({ "status": "running" }));
                let mut payload = json!({ "content": text, "turnId": turn_id });
                if steered {
                    payload["steered"] = Value::Bool(true);
                }
                if !user_attachments.is_empty() {
                    payload["attachments"] = Value::Array(user_attachments.to_vec());
                }
                self.push("item/user_message", payload);
            }
            // 压缩完成那条通知不是助手说的话：投影成一个压缩标记。空闲时手动
            // `/compact` 没有一轮包着它，就开一轮、马上收掉，不留一轮挂着「运行中」。
            LogEvent::LlmStream(out) if is_compact_notice(&out) => {
                let opened = !self.projector.turn_open;
                if opened {
                    self.ensure_turn();
                }
                self.projector.last_text.clear();
                self.projector.last_reasoning.clear();
                let item_id = format!("compaction-{}", self.projector.seq + 1);
                self.push(
                    "item/compaction",
                    json!({ "itemId": item_id, "status": "completed" }),
                );
                if opened {
                    self.complete_turn_if_open();
                }
            }
            // 自动压缩失败的说明同理不是助手说的：失败由 `context/compacted` 推，
            // 客户端画失败卡，这里不再重复一条消息。
            LogEvent::LlmStream(out) if is_auto_compact_failure(&out) => {
                self.projector.last_text.clear();
                self.projector.last_reasoning.clear();
            }
            LogEvent::LlmStream(out) => {
                if !self.projector.turn_open {
                    self.ensure_turn();
                }
                // 思考先于正文：一次采样里模型先想再答，推送顺序跟着走。
                // 优先 thinking_blocks 摘要，并对旧会话缺开标签的 reasoning 残片再剥一次。
                let reasoning = out.display_reasoning();
                if let Some(delta) = stream_text_delta(&self.projector.last_reasoning, &reasoning) {
                    self.push("item/reasoning_delta", json!({ "delta": delta }));
                }
                self.projector.last_reasoning = reasoning;
                if let Some(delta) = stream_text_delta(&self.projector.last_text, &out.text) {
                    self.push("item/message_delta", json!({ "delta": delta }));
                }
                self.projector.last_text.clone_from(&out.text);
                self.projector.sample_error.clone_from(&out.error);
                for call in &out.tool_calls {
                    if self.projector.seen_tools.insert(call.id.clone()) {
                        self.projector.pending_tools.insert(call.id.clone());
                        let arguments: Value =
                            serde_json::from_str(&call.arguments).unwrap_or(json!({}));
                        self.push(
                            "item/tool_started",
                            json!({
                                "toolCallId": call.id,
                                "itemId": call.id,
                                "toolName": call.name,
                                "title": call.name,
                                "arguments": arguments
                            }),
                        );
                    }
                }
                // 不在这里结束一轮：流式每一段都是「有文本、没工具」，以前每段都发一
                // 对 turn/completed + turn/started。一轮结束只看 `session/turn-end`
                // （[`Transcript::turn_ended`]）。
            }
            LogEvent::ToolExecute {
                id,
                name,
                arguments,
                content,
                images,
                is_error,
            } => {
                if !self.projector.turn_open {
                    self.ensure_turn();
                }
                if self.projector.seen_tools.insert(id.clone()) {
                    let args: Value = serde_json::from_str(&arguments).unwrap_or(json!({}));
                    self.push(
                        "item/tool_started",
                        json!({
                            "toolCallId": id,
                            "itemId": id,
                            "toolName": name,
                            "title": name,
                            "arguments": args
                        }),
                    );
                }
                self.projector.pending_tools.remove(&id);
                // 照 Dock 落下的标记报，不按输出猜。停止时补的中断结果算 cancelled，
                // 权限门拒绝的算 denied。
                let status = if !is_error {
                    "completed"
                } else if content.trim_start().starts_with(INTERRUPTED_TOOL_RESULT) {
                    "cancelled"
                } else if content
                    .trim_start()
                    .starts_with(PERMISSION_DENIED_TOOL_RESULT)
                {
                    "denied"
                } else {
                    "failed"
                };
                self.push(
                    "item/tool_completed",
                    json!({
                        "toolCallId": id,
                        "itemId": id,
                        "toolName": name,
                        "title": name,
                        "output": content,
                        "status": status,
                        // 工具结果里的图（截图之类）：只给元数据，像素走 `item/image` 按需取。
                        "attachments": tool_attachment_values(&images)
                    }),
                );
            }
            LogEvent::TurnEnd(status) => self.turn_ended(&status),
            // 子代理在跑时，父级发来的话在下一步开头以 system-reminder 进它的会话
            // （`Agent <parent> sent a message:`）。主会话的 reminder 不投影；子代理的
            // 这一种是对话的一部分，投成一条来自父级的消息。
            LogEvent::SystemReminder(text) if text == STEER_REMINDER => {
                self.projector.steer_note = true;
            }
            // 侧边聊天写进来的笔记：投成一张笔记卡，挂在当前（或刚结束的）那一轮上——
            // 闲着时写进来的不另开一轮，客户端不会把它当成一轮新的完成。一轮都还没有
            // 时开一轮马上收掉（同压缩标记）。
            LogEvent::SystemReminder(text) if side_note_text(&text).is_some() => {
                let note = side_note_text(&text).unwrap_or_default().to_string();
                let opened = self.projector.turn_n == 0;
                if opened {
                    self.ensure_turn();
                }
                let item_id = format!("side-note-{}", self.projector.seq + 1);
                self.push("item/side_note", json!({ "itemId": item_id, "text": note }));
                if opened {
                    self.complete_turn_if_open();
                }
            }
            LogEvent::SystemReminder(text) if self.agent.is_some() => {
                for message in parent_messages(&text) {
                    if !self.projector.turn_open {
                        self.ensure_turn();
                    }
                    self.projector.last_text.clear();
                    self.projector.last_reasoning.clear();
                    self.push(
                        "item/user_message",
                        json!({ "content": message, "origin": "parent" }),
                    );
                }
            }
            // 主会话的信箱：子代理发来的话（`send_message`）和它跑完一轮的通知。那是
            // 子代理和主代理之间的对话，投成 `item/agent_message`，客户端画成一条
            // 「@主代理 …」的消息；一条 reminder 里不是这两种的，交给下面的注入块。
            LogEvent::SystemReminder(text)
                if self.agent.is_none() && !agent_notices(&text).is_empty() =>
            {
                for notice in agent_notices(&text) {
                    if !self.projector.turn_open {
                        self.ensure_turn();
                    }
                    self.projector.last_text.clear();
                    self.projector.last_reasoning.clear();
                    let item_id = format!("agent-message-{}", self.projector.seq + 1);
                    let mut payload = json!({
                        "itemId": item_id,
                        "from": notice.from,
                        "kind": notice.kind,
                        "text": notice.text,
                    });
                    if notice.kind == "turn_end" {
                        payload["interrupted"] = json!(notice.interrupted);
                        if let Some(ms) = notice.duration_ms {
                            payload["durationMs"] = json!(ms);
                        }
                    }
                    self.push("item/agent_message", payload);
                }
            }
            // 系统提示（每轮 assemble 一次）：不是对话，但「这一轮模型到底被喂了什么」
            // 要看得见它。前缀字节稳定，内容没变就不重复投（历史里不必每轮存一份）。
            // 只投主会话：子代理的注入块在上面那支里不投，系统提示也不投，两边对称
            // （也免得每轮把最长 20000 字经 `subagent/event` 推给父级的客户端）。
            LogEvent::Prompt(text) if self.agent.is_none() => {
                if self.projector.last_prompt.as_deref() != Some(text.as_str()) {
                    self.projector.last_prompt = Some(text.clone());
                    let (body, truncated) = clip_context(&text, MAX_CONTEXT_CHARS);
                    self.push(
                        "item/system_prompt",
                        json!({
                            "text": body,
                            "truncated": truncated,
                            "chars": text.chars().count(),
                            // 和左侧上下文面板同一口径，按原文全文估（不按截断后的正文）。
                            "tokens": dock_spine::estimate_text_tokens(&text),
                        }),
                    );
                }
            }
            // harness 注入块（规约副本、长期记忆索引、todo / 计划模式提醒…）：模型看得到、
            // 界面藏起来（`LogEvent::SystemReminder` 的定位，见 `dock-base::types`）。
            // 这里给它一条只读的旁路，让想核对「模型被喂了什么」的客户端能看；它仍然不是
            // 聊天消息，客户端按自己的看法渲染。子代理给父级的话不是注入（见
            // [`is_agent_message`]），照旧不投影。
            //
            // `placement`：`preamble` = 插在首条用户消息之前（规约、记忆、目录、名册），
            // 模型先看到它再看到用户的话；`tail` = 追加在尾部。回放时首条用户消息还没
            // 开轮，前导块记在它即将开的那一轮上，和实时一致。
            LogEvent::SystemReminder(text) if !is_agent_message(&text) => {
                let preamble = self.projector.preamble;
                let (body, truncated) = clip_context(&text, MAX_CONTEXT_CHARS);
                let payload = json!({
                    "text": body,
                    "truncated": truncated,
                    "chars": text.chars().count(),
                    "tokens": dock_spine::estimate_text_tokens(&text),
                    "placement": if preamble { "preamble" } else { "tail" },
                });
                if preamble && !self.projector.turn_open {
                    let upcoming = format!("t{}", self.projector.turn_n + 1);
                    let current = std::mem::replace(&mut self.projector.turn_id, upcoming);
                    self.push("item/system_reminder", payload);
                    self.projector.turn_id = current;
                } else {
                    self.push("item/system_reminder", payload);
                }
            }
            // 智能授权替用户做的决定（判断模型放行、无人值守时等审批超时）：挂到那次
            // 工具调用上，客户端画成工具卡上的一行，不是一条消息。
            event @ LogEvent::Notice {
                kind: NoticeKind::Approval,
                ..
            } => {
                if let Some(note) = approval_note(&event) {
                    self.push(
                        "item/tool_approval",
                        json!({
                            "toolCallId": note.call_id,
                            "itemId": note.call_id,
                            "by": note.by.as_str(),
                            "reason": note.reason,
                        }),
                    );
                }
            }
            // 同组两个子代理之间直接发的一条（记在父会话里）：投成带 `to` 的
            // `item/agent_message`。主会话的模型看不到它，所以不为它开一轮：主会话闲着时
            // 挂在最近那一轮上，客户端按到达顺序排在那一轮的回复后面。
            event @ LogEvent::Notice {
                kind: NoticeKind::AgentMessage,
                ..
            } if self.agent.is_none() => {
                if let Some(note) = agent_message_note(&event) {
                    let item_id = format!("agent-message-{}", self.projector.seq + 1);
                    self.push(
                        "item/agent_message",
                        json!({
                            "itemId": item_id,
                            "from": note.from,
                            "to": note.to,
                            "kind": "message",
                            "text": note.text,
                        }),
                    );
                }
            }
            // 别的 Notice 只给 TUI 用户看，不进 dock.1 投影，也不该变成一条聊天消息。
            LogEvent::PreStep
            | LogEvent::Prompt(_)
            | LogEvent::SystemReminder(_)
            | LogEvent::Notice { .. } => {}
        }
    }

    pub fn permission_requested(&mut self, prompt: &PermissionPrompt) {
        if !self.projector.turn_open {
            self.ensure_turn();
        }
        let id = format!("perm-{}", self.projector.seq + 1);
        self.projector.perm_id = Some(id.clone());
        self.push(
            "permission/requested",
            json!({
                "requestId": id,
                "toolName": prompt.tool,
                "title": prompt.tool,
                "summary": prompt.summary,
                "reason": prompt.summary,
                // 子代理发的请求带它的 agent id（客户端标「来自子代理」）；主会话发的是 null。
                "agentId": prompt.agent_id
            }),
        );
    }

    pub fn permission_resolved(&mut self, kind: PermissionOptionKind) {
        let Some(id) = self.projector.perm_id.take() else {
            return;
        };
        let decision = if kind.is_allow() { "approve" } else { "deny" };
        self.push(
            "permission/resolved",
            json!({
                "requestId": id,
                "decision": decision,
                "always": matches!(kind, PermissionOptionKind::AllowAlways | PermissionOptionKind::RejectAlways)
            }),
        );
    }

    pub fn interaction_requested(&mut self, ask: &Ask) {
        let Some(front) = ask.front() else {
            return;
        };
        if !self.projector.turn_open {
            self.ensure_turn();
        }
        let id = format!("ask-{}", self.projector.seq + 1);
        self.projector.ask_id = Some(id.clone());
        let questions: Vec<Value> = front
            .questions
            .iter()
            .enumerate()
            .map(|(i, q)| {
                let options: Vec<Value> = q
                    .options
                    .iter()
                    .map(|o| {
                        json!({
                            "label": o.label,
                            "description": if o.description.is_empty() { o.label.as_str() } else { o.description.as_str() },
                            "recommended": false
                        })
                    })
                    .collect();
                json!({
                    "id": q.id.clone().unwrap_or_else(|| format!("question_{}", i + 1)),
                    "header": q.question.chars().take(80).collect::<String>(),
                    "question": q.question,
                    "options": options,
                    "multiSelect": q.multi_select.unwrap_or(false)
                })
            })
            .collect();
        let mut payload = json!({
            "interactionId": id,
            "kind": "user_input",
            "questions": questions
        });
        // 浏览器接手（`handoff_to_user`）：客户端据此打开这个会话的浏览器面板。`kind`
        // 不变——嵌入 SDK 只渲染 user_input，换了它就看不到这道题。
        if front
            .questions
            .iter()
            .any(|q| q.id.as_deref() == Some(dock_spine::HANDOFF_QUESTION_ID))
        {
            payload["browserHandoff"] = json!(true);
        }
        self.push("interaction/requested", payload);
    }

    pub fn interaction_resolved(&mut self) {
        let Some(id) = self.projector.ask_id.take() else {
            return;
        };
        self.push(
            "interaction/resolved",
            json!({ "interactionId": id, "ok": true }),
        );
    }

    pub fn elicit_requested(&mut self, prompt: &ElicitPrompt) {
        if !self.projector.turn_open {
            self.ensure_turn();
        }
        let id = format!("elicit-{}", self.projector.seq + 1);
        self.projector.elicit_id = Some(id.clone());
        self.push(
            "elicit/requested",
            json!({
                "elicitId": id,
                "server": prompt.server,
                "message": prompt.message,
                "heading": prompt.heading,
                // URL 模式：完整地址 + 域名 + 可疑警告（规范要求客户端展示目标域名）。
                "url": prompt.url,
                "urlDomain": prompt.url_domain,
                "urlWarning": prompt.url_warning
            }),
        );
    }

    pub fn elicit_resolved(&mut self) {
        let Some(id) = self.projector.elicit_id.take() else {
            return;
        };
        self.push("elicit/resolved", json!({ "elicitId": id, "ok": true }));
    }

    /// 按权限队列对账：队首换了才报 `permission/requested`（先把被换下的那条报
    /// resolved），队空了报 resolved。队列事件的载荷是 `()`，别的页排队、同一条
    /// 还挂着都会再来一次事件——没有序号就会重复报。
    pub fn sync_permission(
        &mut self,
        front: Option<(u64, PermissionPrompt)>,
        last: Option<PermissionOptionKind>,
    ) {
        let seq = front.as_ref().map(|(s, _)| *s);
        if seq == self.projector.perm_seq {
            return;
        }
        self.permission_resolved(last.unwrap_or(PermissionOptionKind::RejectOnce));
        self.projector.perm_seq = seq;
        if let Some((_, prompt)) = front {
            self.permission_requested(&prompt);
        }
    }

    /// 同 [`Self::sync_permission`]，提问队列。翻题、作答也会发事件，序号不变就不重报。
    pub fn sync_interaction(&mut self, seq: Option<u64>, ask: &Ask) {
        if seq == self.projector.ask_seq {
            return;
        }
        self.interaction_resolved();
        self.projector.ask_seq = seq;
        if seq.is_some() {
            self.interaction_requested(ask);
        }
    }

    /// 同 [`Self::sync_permission`]，MCP elicitation（按页取队首）。
    pub fn sync_elicit(&mut self, front: Option<(u64, ElicitPrompt)>) {
        let seq = front.as_ref().map(|(s, _)| *s);
        if seq == self.projector.elicit_seq {
            return;
        }
        self.elicit_resolved();
        self.projector.elicit_seq = seq;
        if let Some((_, prompt)) = front {
            self.elicit_requested(&prompt);
        }
    }

    /// 压缩进展（`context/compacted`）。只推不记：不占序号（`seq` 为 0），
    /// 不进 `thread/history`，中途接入的客户端从 `thread/environment/get` 的
    /// `context.lastCompaction` 拿当前状态。
    pub fn compaction(&mut self, progress: &CompactProgress) {
        let mut payload = compaction_value(progress);
        if let Some(obj) = payload.as_object_mut() {
            obj.insert("threadId".into(), json!(self.thread_id));
            obj.insert("turnId".into(), json!(self.projector.turn_id));
        }
        let _ = self.tx.send(ProjectedEvent {
            seq: 0,
            method: "context/compacted".into(),
            page: self.page.clone(),
            thread_id: self.thread_id.clone(),
            turn_id: self.projector.turn_id.clone(),
            timestamp: iso_now(),
            payload,
        });
    }

    /// 采样重试 / 自愈恢复状态（`turn/status`）。只推不记（`seq` 为 0），不进 `thread/history`。
    pub fn retry_status(&mut self, status: Option<&str>) {
        let _ = self.tx.send(ProjectedEvent {
            seq: 0,
            method: "turn/status".into(),
            page: self.page.clone(),
            thread_id: self.thread_id.clone(),
            turn_id: self.projector.turn_id.clone(),
            timestamp: iso_now(),
            payload: json!({
                "threadId": self.thread_id,
                "turnId": self.projector.turn_id,
                "status": status,
            }),
        });
    }

    /// 模型还在写某次工具调用的参数：又流进来一段（`item/tool_input_delta`）。
    ///
    /// 和压缩进展一样只推不记：`seq` 为 0，不进 `thread/history`。随后的
    /// `item/tool_started`（同一个 `toolCallId`）才算数——`llm/stream` 可能改写调用、
    /// 采样也可能中途失败，推过的调用不一定会开始。已经开始的调用不再推。
    pub fn tool_input(&mut self, input: &PageToolInput) {
        if self.projector.seen_tools.contains(&input.call_id) {
            return;
        }
        let _ = self.tx.send(ProjectedEvent {
            seq: 0,
            method: "item/tool_input_delta".into(),
            page: self.page.clone(),
            thread_id: self.thread_id.clone(),
            turn_id: self.projector.turn_id.clone(),
            timestamp: iso_now(),
            payload: json!({
                "threadId": self.thread_id,
                "turnId": self.projector.turn_id,
                "toolCallId": input.call_id,
                "itemId": input.call_id,
                "toolName": input.name,
                "chunk": input.chunk,
                "delta": input.delta,
            }),
        });
    }

    /// 前台命令跑着时又产出了一段输出（`item/tool_output_delta`）。和参数片段一样只推不记：
    /// 随后的 `item/tool_completed` 才是结果。没开始的、不认识的调用不推。
    pub fn tool_output(&mut self, output: &PageToolOutput) {
        if !self.projector.seen_tools.contains(&output.call_id) {
            return;
        }
        let _ = self.tx.send(ProjectedEvent {
            seq: 0,
            method: "item/tool_output_delta".into(),
            page: self.page.clone(),
            thread_id: self.thread_id.clone(),
            turn_id: self.projector.turn_id.clone(),
            timestamp: iso_now(),
            payload: json!({
                "threadId": self.thread_id,
                "turnId": self.projector.turn_id,
                "toolCallId": output.call_id,
                "itemId": output.call_id,
                "toolName": output.name,
                "chunk": output.chunk,
                "delta": output.delta,
                "skipped": output.skipped,
            }),
        });
    }

    /// 一个子代理出现了或状态变了（`subagent/updated`，载荷 `{ agent }`）。和压缩
    /// 进展一样只推不记：中途接入的客户端用 `subagent/list` 拿当前状态。
    pub fn subagent_updated(&mut self, agent: Value) {
        let _ = self.tx.send(ProjectedEvent {
            seq: 0,
            method: "subagent/updated".into(),
            page: self.page.clone(),
            thread_id: self.thread_id.clone(),
            turn_id: self.projector.turn_id.clone(),
            timestamp: iso_now(),
            payload: json!({
                "agent": agent,
                "threadId": self.thread_id,
                "turnId": self.projector.turn_id,
            }),
        });
    }

    /// 一条工作流 run 出现了或变了（`workflow/updated`，载荷 `{ run }`）。只推不记。
    pub fn workflow_updated(&mut self, run: Value) {
        let _ = self.tx.send(ProjectedEvent {
            seq: 0,
            method: "workflow/updated".into(),
            page: self.page.clone(),
            thread_id: self.thread_id.clone(),
            turn_id: self.projector.turn_id.clone(),
            timestamp: iso_now(),
            payload: json!({
                "run": run,
                "threadId": self.thread_id,
                "turnId": self.projector.turn_id,
            }),
        });
    }

    /// 一条后台任务起了、转入后台了或者结束了（`job/updated`，载荷 `{ job }`）。只推不记。
    pub fn job_updated(&mut self, job: Value) {
        let _ = self.tx.send(ProjectedEvent {
            seq: 0,
            method: "job/updated".into(),
            page: self.page.clone(),
            thread_id: self.thread_id.clone(),
            turn_id: self.projector.turn_id.clone(),
            timestamp: iso_now(),
            payload: json!({
                "job": job,
                "threadId": self.thread_id,
                "turnId": self.projector.turn_id,
            }),
        });
    }

    /// 一轮的插件卡片变了（`turn/cards/updated`，载荷 `{ turnId, cards }`）。只推不记。
    pub fn turn_cards_updated(&mut self, turn_id: &str, cards: Vec<Value>) {
        let _ = self.tx.send(ProjectedEvent {
            seq: 0,
            method: "turn/cards/updated".into(),
            page: self.page.clone(),
            thread_id: self.thread_id.clone(),
            turn_id: turn_id.to_string(),
            timestamp: iso_now(),
            payload: json!({
                "cards": cards,
                "threadId": self.thread_id,
                "turnId": turn_id,
            }),
        });
    }

    /// 一轮的文件改动变了（`turn/changes/updated`，载荷 `{ turnId, changes }`）。只推不记。
    pub fn turn_changes_updated(&mut self, turn_id: &str, changes: Value) {
        let _ = self.tx.send(ProjectedEvent {
            seq: 0,
            method: "turn/changes/updated".into(),
            page: self.page.clone(),
            thread_id: self.thread_id.clone(),
            turn_id: turn_id.to_string(),
            timestamp: iso_now(),
            payload: json!({
                "changes": changes,
                "threadId": self.thread_id,
                "turnId": turn_id,
            }),
        });
    }

    /// 子代理停下（空闲或结束）：收掉它开着的一轮。子代理的会话不记 `TurnEnd`。
    pub fn close_child_turn(&mut self, status: &TurnEndStatus) {
        self.turn_ended(status);
    }

    fn ensure_turn(&mut self) {
        if self.projector.turn_open {
            return;
        }
        self.projector.turn_n += 1;
        self.projector.turn_id = format!("t{}", self.projector.turn_n);
        self.projector.turn_open = true;
        self.push("turn/started", json!({ "status": "running" }));
    }

    /// 一轮结束（[`LogEvent::TurnEnd`]，实时和回放同一条路）。`status` 是
    /// completed / cancelled / failed，照 Dock 记的报；失败带 `error`，否则客户端
    /// 只见一轮空结束。
    pub fn turn_ended(&mut self, status: &TurnEndStatus) {
        self.projector.sample_error = None;
        if !self.projector.turn_open {
            return;
        }
        self.projector.turn_open = false;
        let payload = match status {
            TurnEndStatus::Completed => json!({ "status": "completed" }),
            TurnEndStatus::Cancelled => json!({ "status": "cancelled" }),
            TurnEndStatus::Failed(error) => json!({ "status": "failed", "error": error }),
        };
        self.push("turn/completed", payload);
    }

    /// 旧会话没有 `turn-end` 行：按当时的规则补一个——最后一次采样带错误算失败，
    /// 否则算完成（停止在旧记录里看不出来）。这一轮已经收尾时什么都不做。
    fn close_legacy_turn(&mut self) {
        let status = match self.projector.sample_error.clone() {
            Some(error) => TurnEndStatus::Failed(error),
            None => TurnEndStatus::Completed,
        };
        self.turn_ended(&status);
    }

    fn complete_turn_if_open(&mut self) {
        if !self.projector.turn_open {
            return;
        }
        self.projector.turn_open = false;
        self.push("turn/completed", json!({ "status": "completed" }));
    }

    fn push(&mut self, method: &str, mut payload: Value) {
        self.projector.seq += 1;
        let seq = self.projector.seq;
        let turn_id = self.projector.turn_id.clone();
        if let Some(obj) = payload.as_object_mut() {
            obj.entry("turnId")
                .or_insert_with(|| Value::String(turn_id.clone()));
            obj.entry("threadId")
                .or_insert_with(|| Value::String(self.thread_id.clone()));
        }
        let event = ProjectedEvent {
            seq,
            method: method.into(),
            page: self.page.clone(),
            thread_id: self.thread_id.clone(),
            turn_id,
            timestamp: self.clock.map_or_else(iso_now, |ms| ms.to_string()),
            payload,
        };
        self.events.push(event.clone());
        if let Some(agent) = &self.agent {
            let wrapped = ProjectedEvent {
                seq: 0,
                method: "subagent/event".into(),
                page: event.page.clone(),
                thread_id: event.thread_id.clone(),
                turn_id: event.turn_id.clone(),
                timestamp: event.timestamp.clone(),
                payload: json!({ "agentId": agent, "event": event.as_history_item() }),
            };
            let _ = self.tx.send(wrapped);
            return;
        }
        let _ = self.tx.send(event);
    }
}

/// 父级经 `send_message` 发给在跑子代理的话（`format::wrap_reminder` 包的
/// `Agent <parent> sent a message:\n<正文>`）。一条 reminder 里可能有好几段。
fn parent_messages(text: &str) -> Vec<String> {
    const OPEN: &str = "<system-reminder>";
    const CLOSE: &str = "</system-reminder>";
    let bodies: Vec<&str> = if text.contains(OPEN) {
        text.split(OPEN)
            .skip(1)
            .map(|seg| seg.split(CLOSE).next().unwrap_or_default())
            .collect()
    } else {
        vec![text]
    };
    bodies
        .into_iter()
        .filter_map(|body| {
            let (header, message) = body.trim().split_once('\n')?;
            let message = message.trim();
            (header.starts_with("Agent ")
                && header.ends_with(" sent a message:")
                && !message.is_empty())
            .then(|| message.to_string())
        })
        .collect()
}

impl Default for Transcript {
    fn default() -> Self {
        Self::new()
    }
}

fn is_auto_compact_failure(out: &dock_spine::LlmOutput) -> bool {
    out.text.starts_with(AUTO_COMPACT_FAILED_PREFIX)
        && out.tool_calls.is_empty()
        && out.reasoning.is_empty()
}

fn is_compact_notice(out: &dock_spine::LlmOutput) -> bool {
    out.text == COMPACT_NOTICE && out.tool_calls.is_empty() && out.reasoning.is_empty()
}

/// 一次压缩的进展，`context/compacted` 推送与 `context.lastCompaction` 共用。
pub(crate) fn compaction_value(p: &CompactProgress) -> Value {
    let mut v = json!({
        "status": p.status.as_str(),
        "trigger": p.trigger.as_str(),
        "phase": p.phase.as_str(),
        "attempt": p.attempt,
        "maxAttempts": p.max_attempts,
        "outputTokens": p.output_tokens,
        "beforeTokens": p.before_tokens,
        "elapsedMs": p.elapsed().as_millis() as u64,
    });
    if let Some(reason) = &p.retry_reason {
        v["retryReason"] = json!(reason);
    }
    if let Some(after) = p.after_tokens {
        v["afterTokens"] = json!(after);
    }
    if let CompactStatus::Failed(error) = &p.status {
        v["error"] = json!(error);
    }
    v
}

/// 主会话信箱里子代理那一头的一条：回报（`Agent <id> sent a message:`）或回合结束
/// （`Background subagent "<id>" (…) finished its turn / was interrupted …`）。
/// 格式见 `dock-spine` 的 `format::format_parent_notice`。
#[derive(Debug, PartialEq)]
struct AgentNotice {
    from: String,
    /// `message` | `turn_end`。
    kind: &'static str,
    /// 回报正文；回合结束时是它这一轮的正文（已经回报过的那轮没有，空串）。
    text: String,
    interrupted: bool,
    duration_ms: Option<u64>,
}

/// 一条 reminder 里子代理发给主代理的那几段。不是这两种的段落不算。
fn agent_notices(text: &str) -> Vec<AgentNotice> {
    reminder_bodies(text)
        .into_iter()
        .filter_map(|body| {
            let body = body.trim();
            let (header, rest) = body.split_once('\n').unwrap_or((body, ""));
            if let Some(from) = header
                .strip_prefix("Agent ")
                .and_then(|h| h.strip_suffix(" sent a message:"))
            {
                return Some(AgentNotice {
                    from: from.to_string(),
                    kind: "message",
                    text: rest.trim().to_string(),
                    interrupted: false,
                    duration_ms: None,
                });
            }
            let tail = header.strip_prefix("Background subagent \"")?;
            let (from, status) = tail.split_once('"')?;
            let interrupted = if status.ends_with(" was interrupted and is idle.") {
                true
            } else if status.ends_with(" finished its turn and is idle.") {
                false
            } else {
                return None;
            };
            let duration_ms = rest
                .lines()
                .find_map(|l| l.strip_prefix("Duration: "))
                .and_then(|d| d.trim().strip_suffix('s'))
                .and_then(|d| d.parse::<f64>().ok())
                .map(|secs| (secs * 1000.0).round() as u64);
            let output = rest.split_once("\n\n").map(|(_, o)| o.trim()).unwrap_or("");
            Some(AgentNotice {
                from: from.to_string(),
                kind: "turn_end",
                text: output.to_string(),
                interrupted,
                duration_ms,
            })
        })
        .collect()
}

/// `<system-reminder>…</system-reminder>` 里的各段；没包的就是整段。
fn reminder_bodies(text: &str) -> Vec<&str> {
    const OPEN: &str = "<system-reminder>";
    const CLOSE: &str = "</system-reminder>";
    if text.contains(OPEN) {
        text.split(OPEN)
            .skip(1)
            .map(|seg| seg.split(CLOSE).next().unwrap_or_default())
            .collect()
    } else {
        vec![text]
    }
}

/// 子代理给父级的话（`Agent <id> sent a message:`，见 `dock-spine` 的
/// `format::wrap_reminder`）：那是对话，不是 harness 注入 —— 不投成注入块。主会话里
/// 它投成 `item/agent_message`（见上面 [`agent_notices`]）。
fn is_agent_message(text: &str) -> bool {
    let body = text
        .split_once("<system-reminder>")
        .and_then(|(_, rest)| rest.split_once("</system-reminder>"))
        .map(|(body, _)| body.trim())
        .unwrap_or_else(|| text.trim());
    body.starts_with("Agent ") && body.contains(" sent a message:")
}

/// 投给客户端的上下文正文上限（字符）：再长也没必要全给 —— 客户端只是核对一眼。
const MAX_CONTEXT_CHARS: usize = 20_000;

/// 截到上限（按字符边界切）。返回（正文，是否截断）。
fn clip_context(text: &str, max: usize) -> (String, bool) {
    if text.chars().count() <= max {
        return (text.to_string(), false);
    }
    let cut = text
        .char_indices()
        .nth(max)
        .map(|(i, _)| i)
        .unwrap_or(text.len());
    (text[..cut].to_string(), true)
}

fn unix_ms(t: SystemTime) -> u128 {
    t.duration_since(UNIX_EPOCH).unwrap_or_default().as_millis()
}

fn iso_now() -> String {
    let ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    format!("{ms}")
}

/// 用户消息里的图：形状同 [`tool_attachment_values`]，另带 `digest`（内容的 sha256
/// 十六进制）—— 客户端没有本地预览时（刷新、重开、换机器）按它取像素。
pub(crate) fn user_attachment_values(images: &[UserImage]) -> Vec<Value> {
    images
        .iter()
        .enumerate()
        // 关着的会话里图是懒加载的引用（没读像素）：大小按 blob 文件算；blob 没了就不列。
        .filter_map(|(index, img)| Some((index, img, dock_spine::user_image_len(img)?)))
        .map(|(index, img, byte_length)| {
            json!({
                "type": "image",
                "index": index,
                "digest": img
                    .digest
                    .clone()
                    .unwrap_or_else(|| dock_spine::digest_of(&img.data)),
                "mimeType": img.mime,
                "width": img.width,
                "height": img.height,
                "byteLength": byte_length
            })
        })
        .collect()
}

/// 工具结果里的图：同 [`attachment_values`] 的形状，另带 `index`（在这次工具结果里的
/// 位置，`item/image` 用它取像素；过滤掉的图不占号，所以不能按数组下标算）。
pub(crate) fn tool_attachment_values(images: &[UserImage]) -> Vec<Value> {
    images
        .iter()
        .enumerate()
        .filter(|(_, img)| !img.data.is_empty())
        .map(|(index, img)| {
            json!({
                "type": "image",
                "index": index,
                "mimeType": img.mime,
                "width": img.width,
                "height": img.height,
                "byteLength": img.data.len()
            })
        })
        .collect()
}

/// Incremental assistant text for `item/message_delta`.
///
/// Spine re-emits the full accumulated `LlmOutput.text` on every token. A new
/// sample (empty `begin_llm`, or a rewritten buffer) is **not** a byte prefix of
/// the previous string — slicing at `previous.len()` panics inside a multibyte
/// char such as `）`.
fn stream_text_delta(previous: &str, current: &str) -> Option<String> {
    if current == previous {
        return None;
    }
    if let Some(delta) = current.strip_prefix(previous) {
        return if delta.is_empty() {
            None
        } else {
            Some(delta.to_string())
        };
    }
    if current.is_empty() {
        None
    } else {
        Some(current.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dock_spine::LlmOutput;

    fn deltas(t: &Transcript) -> Vec<String> {
        t.history_since(0)
            .into_iter()
            .filter(|e| e.method == "item/message_delta")
            .map(|e| {
                e.payload
                    .get("delta")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string()
            })
            .collect()
    }

    fn methods(t: &Transcript) -> Vec<String> {
        t.history_since(0).into_iter().map(|e| e.method).collect()
    }

    /// `turn/start` / `turn/enqueue` 回的 `turnId` 靠它：提交前取，`ahead` 是要等的轮数
    /// （在跑的那一轮之后还排着几条）。取出来的要和那条消息真跑起来时投影的轮次一致。
    #[test]
    fn next_turn_id_matches_the_turn_the_message_runs_as() {
        let user_turn = |t: &Transcript| {
            t.history_since(0)
                .into_iter()
                .rev()
                .find(|e| e.method == "item/user_message")
                .and_then(|e| e.payload.get("turnId").cloned())
                .and_then(|v| v.as_str().map(str::to_string))
                .unwrap()
        };
        let mut t = Transcript::new();
        let first = t.next_turn_id(0);
        t.ingest_log(LogEvent::User("first".into()));
        assert_eq!(user_turn(&t), first);

        // 第一轮还在跑：排第一条的等它跑完，排第二条的再等一轮。
        let second = t.next_turn_id(0);
        let third = t.next_turn_id(1);
        t.turn_ended(&TurnEndStatus::Completed);
        t.ingest_log(LogEvent::User("second".into()));
        assert_eq!(user_turn(&t), second);
        t.turn_ended(&TurnEndStatus::Completed);
        t.ingest_log(LogEvent::User("third".into()));
        assert_eq!(user_turn(&t), third);
        assert_eq!([first, second, third], ["t1", "t2", "t3"]);
    }

    /// harness 的系统提示与注入块：不是对话，但要有旁路让客户端核对「模型被喂了什么」。
    /// 已经有自己投影的（插话提示、侧边笔记）不重复投；系统提示前缀字节稳定，
    /// 内容没变就不重复投。
    #[test]
    fn system_prompt_and_reminder_are_projected_as_context_items() {
        let mut t = Transcript::new();
        t.ingest_log(LogEvent::User("干活".into()));
        t.ingest_log(LogEvent::Prompt("you are dock".into()));
        t.ingest_log(LogEvent::SystemReminder(
            "<system-reminder>规约</system-reminder>".into(),
        ));
        let seen = methods(&t);
        assert!(seen.contains(&"item/system_prompt".to_string()), "{seen:?}");
        assert!(
            seen.contains(&"item/system_reminder".to_string()),
            "{seen:?}"
        );
        // 载荷：正文、原长度、挂在当前这一轮上。
        let history = t.history_since(0);
        let turn_id = history
            .iter()
            .find(|e| e.method == "item/user_message")
            .map(|e| e.turn_id.clone())
            .expect("有用户消息");
        assert!(!turn_id.is_empty());
        let sp = history
            .iter()
            .find(|e| e.method == "item/system_prompt")
            .unwrap();
        assert_eq!(sp.payload["text"], "you are dock");
        assert_eq!(sp.payload["chars"], 12);
        assert_eq!(sp.payload["tokens"], 3);
        assert_eq!(
            sp.payload["tokens"],
            dock_spine::estimate_text_tokens("you are dock")
        );
        assert!(
            sp.payload.get("placement").is_none(),
            "系统提示不带 placement"
        );
        assert_eq!(sp.payload["truncated"], false);
        assert_eq!(sp.turn_id, turn_id);
        let sr = history
            .iter()
            .find(|e| e.method == "item/system_reminder")
            .unwrap();
        assert_eq!(
            sr.payload["text"],
            "<system-reminder>规约</system-reminder>"
        );
        assert_eq!(sr.payload["chars"], 37);
        // 35 个 ASCII → 9，加 2 个汉字 → 11。
        assert_eq!(sr.payload["tokens"], 11);
        assert_eq!(
            sr.payload["tokens"],
            dock_spine::estimate_text_tokens("<system-reminder>规约</system-reminder>")
        );
        assert_eq!(sr.payload["placement"], "tail");
        assert_eq!(sr.payload["truncated"], false);
        assert_eq!(sr.turn_id, turn_id);

        // 同样的系统提示再来一次：不重复投。
        t.ingest_log(LogEvent::Prompt("you are dock".into()));
        let seen = methods(&t);
        assert_eq!(
            seen.iter().filter(|m| *m == "item/system_prompt").count(),
            1,
            "{seen:?}"
        );
        // 变了才投。
        t.ingest_log(LogEvent::Prompt("you are dock, with skills".into()));
        assert_eq!(
            methods(&t)
                .iter()
                .filter(|m| *m == "item/system_prompt")
                .count(),
            2,
            "{:?}",
            methods(&t)
        );

        // 插话提示有自己的投影（`steered`），不重复投成注入块。
        let mut t = Transcript::new();
        t.ingest_log(LogEvent::SystemReminder(STEER_REMINDER.into()));
        assert!(
            !methods(&t).contains(&"item/system_reminder".to_string()),
            "{:?}",
            methods(&t)
        );
    }

    /// 注入块各自的 (正文, placement, 轮次, chars, tokens)。
    fn reminders(t: &Transcript) -> Vec<(String, String, String, u64, u64)> {
        t.history_since(0)
            .into_iter()
            .filter(|e| e.method == "item/system_reminder")
            .map(|e| {
                (
                    e.payload["text"].as_str().unwrap().to_string(),
                    e.payload["placement"].as_str().unwrap().to_string(),
                    e.turn_id.clone(),
                    e.payload["chars"].as_u64().unwrap(),
                    e.payload["tokens"].as_u64().unwrap(),
                )
            })
            .collect()
    }

    /// 回放：`insert_preamble` 插在首条用户消息之前的块标 preamble，记在它即将开的
    /// 那一轮上；追加在后面的（MCP 名单、发过请求之后的）标 tail。
    #[test]
    fn replay_marks_preamble_reminders_before_the_first_user_message() {
        let mut t = Transcript::new();
        let events = vec![
            LogEvent::SystemReminder("rules".into()),
            LogEvent::SystemReminder("记忆".into()),
            LogEvent::User("hi".into()),
            LogEvent::SystemReminder("mcp list".into()),
            LogEvent::Prompt("you are dock".into()),
            LogEvent::LlmStream(LlmOutput {
                text: "ok".into(),
                ..LlmOutput::default()
            }),
            LogEvent::TurnEnd(TurnEndStatus::Completed),
            LogEvent::User("again".into()),
            LogEvent::SystemReminder("rules v2".into()),
        ];
        t.replay(&events, &[]);
        let s = |x: &str| x.to_string();
        assert_eq!(
            reminders(&t),
            [
                (s("rules"), s("preamble"), s("t1"), 5, 2),
                (s("记忆"), s("preamble"), s("t1"), 2, 2),
                (s("mcp list"), s("tail"), s("t1"), 8, 2),
                (s("rules v2"), s("tail"), s("t2"), 8, 2),
            ]
        );
        // 前导块排在 t1 开轮之前（日志顺序），但带的是 t1。
        let order: Vec<String> = t
            .history_since(0)
            .into_iter()
            .take(4)
            .map(|e| format!("{}@{}", e.method, e.turn_id))
            .collect();
        assert_eq!(
            order,
            [
                "item/system_reminder@t1",
                "item/system_reminder@t1",
                "turn/started@t1",
                "item/user_message@t1",
            ]
        );
    }

    /// 实时：到达顺序是「你」在前，位置靠 `PageLogEvent::preamble` 带过来。
    #[test]
    fn live_page_events_carry_the_preamble_placement() {
        let mut t = Transcript::new();
        t.ingest_page_event(LogEvent::User("hi".into()), false);
        t.ingest_page_event(LogEvent::SystemReminder("rules".into()), true);
        t.ingest_page_event(LogEvent::SystemReminder("记忆".into()), true);
        t.ingest_page_event(LogEvent::SystemReminder("mcp list".into()), false);
        let s = |x: &str| x.to_string();
        assert_eq!(
            reminders(&t),
            [
                (s("rules"), s("preamble"), s("t1"), 5, 2),
                (s("记忆"), s("preamble"), s("t1"), 2, 2),
                (s("mcp list"), s("tail"), s("t1"), 8, 2),
            ]
        );
        // 标记只管那一条：之后走老入口的仍是 tail。
        t.ingest_log(LogEvent::SystemReminder("todo".into()));
        assert_eq!(reminders(&t)[3].1, "tail");
    }

    /// 还没有用户消息时到的前导块：实时（`Sessions` 真发出的 `session/page-event`）
    /// 和回放（同一份日志重建）给出同样的 placement 与轮次——都是 preamble，记在
    /// 即将开的那一轮上，刷新前后不变。
    #[tokio::test]
    async fn a_preamble_before_any_user_message_projects_the_same_live_and_replayed() {
        let root = cordis::Context::new();
        let live = std::sync::Arc::new(std::sync::Mutex::new(Transcript::new()));
        let _sub = {
            let live = live.clone();
            root.on(
                dock_spine::SESSION_PAGE_EVENT,
                move |e: &dock_spine::PageLogEvent| {
                    live.lock()
                        .unwrap()
                        .ingest_page_event((*e.event).clone(), e.preamble);
                },
            )
            .unwrap()
        };
        let sessions = Sessions::new(root.clone());
        sessions.insert_preamble(LogEvent::SystemReminder("boot".into()));
        sessions.append(LogEvent::User("hi".into()));
        sessions.insert_preamble(LogEvent::SystemReminder("rules".into()));
        sessions.append(LogEvent::SystemReminder("mcp list".into()));
        sessions.append(LogEvent::LlmStream(LlmOutput {
            text: "ok".into(),
            ..LlmOutput::default()
        }));
        sessions.insert_preamble(LogEvent::SystemReminder("rules v2".into()));

        let mut replayed = Transcript::new();
        replayed.replay(&sessions.events(), &[]);
        let live = reminders(&live.lock().unwrap());
        let s = |x: &str| x.to_string();
        let expected = [
            (s("boot"), s("preamble"), s("t1"), 4, 1),
            (s("rules"), s("preamble"), s("t1"), 5, 2),
            (s("mcp list"), s("tail"), s("t1"), 8, 2),
            (s("rules v2"), s("tail"), s("t1"), 8, 2),
        ];
        assert_eq!(live, expected);
        // 回放按日志顺序：rules 被插到 hi 前面，排在 boot 之后。
        assert_eq!(reminders(&replayed), expected);
    }

    /// 中英混排：「Hello 世界, dock!」13 个 ASCII → 4，加 2 个汉字 → 6。
    #[test]
    fn reminder_tokens_use_the_shared_estimator_on_mixed_text() {
        let mut t = Transcript::new();
        t.ingest_log(LogEvent::User("hi".into()));
        t.ingest_log(LogEvent::SystemReminder("Hello 世界, dock!".into()));
        let r = &reminders(&t)[0];
        assert_eq!((r.3, r.4), (15, 6));
        assert_eq!(r.4, dock_spine::estimate_text_tokens("Hello 世界, dock!"));
    }

    /// 上下文正文太长时截断，但标出原长度：客户端知道「还有更多」。
    #[test]
    fn long_context_is_clipped_and_marked() {
        let mut t = Transcript::new();
        let long = "规".repeat(MAX_CONTEXT_CHARS + 100);
        t.ingest_log(LogEvent::SystemReminder(long.clone()));
        let event = t
            .history_since(0)
            .into_iter()
            .find(|e| e.method == "item/system_reminder")
            .expect("投出了注入块");
        assert_eq!(event.payload["truncated"], Value::Bool(true));
        assert_eq!(event.payload["chars"], Value::from(long.chars().count()));
        // token 按原文全文估，不按截断后的正文。
        assert_eq!(
            event.payload["tokens"],
            Value::from(dock_spine::estimate_text_tokens(&long))
        );
        assert_eq!(
            event.payload["tokens"],
            Value::from((MAX_CONTEXT_CHARS + 100) as u64)
        );
        assert_eq!(
            event.payload["text"].as_str().unwrap().chars().count(),
            MAX_CONTEXT_CHARS
        );
    }

    /// 插话：投影上从它开新的一轮，前一段以 `steered` 收尾（客户端别当成真的
    /// 结束），用户消息带 `steered`。实时和回放（重开会话、关着的会话）一致。
    #[test]
    fn a_steered_user_message_is_flagged_live_and_on_replay() {
        let events = vec![
            LogEvent::User("先做 A".into()),
            LogEvent::LlmStream(LlmOutput {
                text: "在做 A".into(),
                ..Default::default()
            }),
            LogEvent::SystemReminder(STEER_REMINDER.into()),
            LogEvent::User("改做 B".into()),
            LogEvent::LlmStream(LlmOutput {
                text: "好，改做 B".into(),
                ..Default::default()
            }),
            LogEvent::TurnEnd(TurnEndStatus::Completed),
        ];
        let summary = |t: &Transcript| -> Vec<(String, Value)> {
            t.history_since(0)
                .into_iter()
                .filter(|e| e.method == "turn/completed" || e.method == "item/user_message")
                .map(|e| {
                    let flag = e.payload.get("steered").cloned().unwrap_or(Value::Null);
                    (e.method, flag)
                })
                .collect()
        };
        let want = vec![
            ("item/user_message".to_string(), Value::Null),
            ("turn/completed".to_string(), Value::Bool(true)),
            ("item/user_message".to_string(), Value::Bool(true)),
            ("turn/completed".to_string(), Value::Null),
        ];

        let mut live = Transcript::new();
        for event in &events {
            match event {
                LogEvent::TurnEnd(status) => live.turn_ended(status),
                other => live.ingest_log(other.clone()),
            }
        }
        assert_eq!(summary(&live), want, "实时：{:?}", methods(&live));

        let times: Vec<_> = (0..events.len() as u64)
            .map(|i| UNIX_EPOCH + std::time::Duration::from_secs(100 + i))
            .collect();
        let mut replayed = Transcript::new();
        replayed.replay(&events, &times);
        assert_eq!(summary(&replayed), want, "回放：{:?}", methods(&replayed));
    }

    /// 侧边聊天写进来的笔记：投成 `item/side_note`，挂在那一轮（闲着写进来的挂在
    /// 刚结束的那一轮上，不另开一轮）；别的 system-reminder 照旧不投。实时和回放一致。
    #[test]
    fn a_side_note_is_projected_on_its_turn_live_and_on_replay() {
        let events = vec![
            LogEvent::User("先做 A".into()),
            LogEvent::LlmStream(LlmOutput {
                text: "做完了".into(),
                ..Default::default()
            }),
            LogEvent::TurnEnd(TurnEndStatus::Completed),
            LogEvent::SystemReminder(dock_spine::side_note_reminder("retry 要退避")),
            LogEvent::SystemReminder("<system-reminder>todo</system-reminder>".into()),
        ];
        let summary = |t: &Transcript| -> Vec<(String, String, Value)> {
            t.history_since(0)
                .into_iter()
                .map(|e| {
                    (
                        e.method,
                        e.turn_id,
                        e.payload.get("text").cloned().unwrap_or(Value::Null),
                    )
                })
                .filter(|(m, ..)| m.starts_with("turn/") || m == "item/side_note")
                .collect()
        };
        let want = vec![
            ("turn/started".to_string(), "t1".to_string(), Value::Null),
            ("turn/completed".to_string(), "t1".to_string(), Value::Null),
            (
                "item/side_note".to_string(),
                "t1".to_string(),
                Value::String("retry 要退避".into()),
            ),
        ];

        let mut live = Transcript::new();
        for event in &events {
            match event {
                LogEvent::TurnEnd(status) => live.turn_ended(status),
                other => live.ingest_log(other.clone()),
            }
        }
        assert_eq!(summary(&live), want, "实时：{:?}", methods(&live));

        let times: Vec<_> = (0..events.len() as u64)
            .map(|i| UNIX_EPOCH + std::time::Duration::from_secs(100 + i))
            .collect();
        let mut replayed = Transcript::new();
        replayed.replay(&events, &times);
        assert_eq!(summary(&replayed), want, "回放：{:?}", methods(&replayed));
    }

    /// 还没有任何一轮时写进来的笔记：开一轮马上收掉，不留一轮挂着「运行中」。
    #[test]
    fn a_side_note_before_any_turn_opens_and_closes_one() {
        let mut t = Transcript::new();
        t.ingest_log(LogEvent::SystemReminder(dock_spine::side_note_reminder(
            "结论",
        )));
        assert_eq!(
            methods(&t),
            ["turn/started", "item/side_note", "turn/completed"]
        );
    }

    /// 子代理发的权限请求带它的 agent id，主会话发的是 null（客户端据此标「来自子代理」）。
    #[test]
    fn permission_requests_carry_the_requesting_subagent() {
        let mut t = Transcript::new();
        t.sync_permission(
            Some((
                1,
                PermissionPrompt {
                    agent_id: Some("kid-1".into()),
                    ..prompt("echo hi")
                },
            )),
            None,
        );
        t.sync_permission(
            Some((2, prompt("ls"))),
            Some(PermissionOptionKind::AllowOnce),
        );
        let asked: Vec<_> = t
            .history_since(0)
            .into_iter()
            .filter(|e| e.method == "permission/requested")
            .map(|e| e.payload["agentId"].clone())
            .collect();
        assert_eq!(asked, [json!("kid-1"), Value::Null]);
    }

    /// 子代理在跑时父级发来的话以 system-reminder 进它的会话：子代理的投影把它报成
    /// 一条 `origin: parent` 的消息；主会话的 reminder 照旧不投影。推送包成
    /// `subagent/event`，不占父线程的历史。
    #[test]
    fn child_projects_parent_messages_and_wraps_its_pushes() {
        let (tx, mut rx) = broadcast::channel(16);
        let mut child = Transcript::for_child("main", "live", "kid-1", tx);
        child.ingest_log(LogEvent::User("[explore] 看一眼\n\nhi".into()));
        child.ingest_log(LogEvent::SystemReminder(
            "<system-reminder>\nAgent main sent a message:\n也看看 gateway\n</system-reminder>"
                .into(),
        ));
        child.ingest_log(LogEvent::SystemReminder(
            "<system-reminder>\n别的提醒\n</system-reminder>".into(),
        ));
        let users: Vec<_> = child
            .history_since(0)
            .into_iter()
            .filter(|e| e.method == "item/user_message")
            .collect();
        assert_eq!(users.len(), 2);
        assert_eq!(users[1].payload["content"], "也看看 gateway");
        assert_eq!(users[1].payload["origin"], "parent");
        let pushed = rx.try_recv().unwrap();
        assert_eq!(pushed.method, "subagent/event");
        assert_eq!(pushed.seq, 0);
        assert_eq!(pushed.payload["agentId"], "kid-1");
        assert_eq!(pushed.payload["event"]["method"], "turn/started");

        // 主会话里子代理发来的话不是注入块，投成 `item/agent_message`（见下一条用例）。
        let mut main = Transcript::new();
        main.ingest_log(LogEvent::User("hi".into()));
        main.ingest_log(LogEvent::SystemReminder(
            "<system-reminder>\nAgent kid sent a message:\nx\n</system-reminder>".into(),
        ));
        assert_eq!(
            methods(&main),
            ["turn/started", "item/user_message", "item/agent_message"]
        );
    }

    /// 主会话信箱里子代理的回报与回合结束通知投成 `item/agent_message`：回报带正文，
    /// 回合结束带它这一轮的正文、是否被打断、用时。别的注入块照旧是 `item/system_reminder`。
    /// 闲着时信箱续跑的那一轮由这条消息开轮。
    #[test]
    fn main_projects_agent_messages_from_its_mailbox() {
        let mut main = Transcript::new();
        main.ingest_log(LogEvent::SystemReminder(
            "<system-reminder>\nAgent kid-1 sent a message:\n仓库只有 README\n\n- 第二行\n</system-reminder>"
                .into(),
        ));
        main.ingest_log(LogEvent::SystemReminder(
            "<system-reminder>\nBackground subagent \"kid-2\" (explore: \"看目录\") finished its turn and is idle.\n\
             Duration: 12.3s\n\
             Follow up with send_message (agent_id=\"kid-2\"); it starts the next turn immediately. \
             Use list_agents if you lost the id.\n\n找到 3 个文件\n</system-reminder>"
                .into(),
        ));
        main.ingest_log(LogEvent::SystemReminder(
            "<system-reminder>\nBackground subagent \"kid-1\" (explore: \"x\") was interrupted and is idle.\n\
             Duration: 0.0s\nFollow up with send_message (agent_id=\"kid-1\"); …\n</system-reminder>"
                .into(),
        ));
        main.ingest_log(LogEvent::SystemReminder(
            "<system-reminder>\n后台任务 job-1 结束了\n</system-reminder>".into(),
        ));
        let events = main.history_since(0);
        let seen: Vec<_> = events.iter().map(|e| e.method.as_str()).collect();
        assert_eq!(
            seen,
            [
                "turn/started",
                "item/agent_message",
                "item/agent_message",
                "item/agent_message",
                "item/system_reminder"
            ]
        );
        let msg = &events[1].payload;
        assert_eq!(msg["from"], "kid-1");
        assert_eq!(msg["kind"], "message");
        assert_eq!(msg["text"], "仓库只有 README\n\n- 第二行");
        let done = &events[2].payload;
        assert_eq!(done["from"], "kid-2");
        assert_eq!(done["kind"], "turn_end");
        assert_eq!(done["text"], "找到 3 个文件");
        assert_eq!(done["interrupted"], false);
        assert_eq!(done["durationMs"], 12300);
        let cut = &events[3].payload;
        assert_eq!(cut["interrupted"], true);
        assert_eq!(cut["text"], "");
        assert_ne!(msg["itemId"], done["itemId"]);
    }

    /// 子代理会话不投系统提示（和它不投注入块对称）。
    #[test]
    fn child_does_not_project_system_prompt() {
        let (tx, _rx) = broadcast::channel(16);
        let mut child = Transcript::for_child("main", "live", "kid-1", tx);
        child.ingest_log(LogEvent::User("[explore] 看一眼\n\nhi".into()));
        child.ingest_log(LogEvent::Prompt("you are a subagent".into()));
        child.ingest_log(LogEvent::SystemReminder(
            "<system-reminder>\n别的提醒\n</system-reminder>".into(),
        ));
        let seen = methods(&child);
        assert!(
            !seen.contains(&"item/system_prompt".to_string()),
            "{seen:?}"
        );
        assert!(
            !seen.contains(&"item/system_reminder".to_string()),
            "{seen:?}"
        );
    }

    fn prompt(summary: &str) -> PermissionPrompt {
        PermissionPrompt {
            tool: "bash".into(),
            summary: summary.into(),
            agent_id: None,
        }
    }

    /// 回归：权限事件载荷是 `()`，别的页排队、同一条还挂着都会再来事件。按队首
    /// 序号对账：同一条不重报；换了一条先报旧的 resolved 再报新的 requested；
    /// 队空了报 resolved。以前第二条排队的请求会让第一条永远等不到 resolved。
    #[test]
    fn permission_sync_reports_each_request_once() {
        let mut t = Transcript::new();
        t.sync_permission(Some((1, prompt("ls"))), None);
        t.sync_permission(Some((1, prompt("ls"))), None);
        assert_eq!(
            methods(&t)
                .iter()
                .filter(|m| m.starts_with("permission/"))
                .count(),
            1,
            "同一条请求只报一次：{:?}",
            methods(&t)
        );

        t.sync_permission(
            Some((2, prompt("rm"))),
            Some(PermissionOptionKind::AllowOnce),
        );
        t.sync_permission(None, Some(PermissionOptionKind::RejectOnce));
        let perms: Vec<String> = methods(&t)
            .into_iter()
            .filter(|m| m.starts_with("permission/"))
            .collect();
        assert_eq!(
            perms,
            [
                "permission/requested",
                "permission/resolved",
                "permission/requested",
                "permission/resolved"
            ]
        );
    }

    /// 回归：翻题、作答也会发 `ask/pending`；以前每翻一次就重报一次
    /// `interaction/requested`（每次一个新 id）。
    #[tokio::test]
    async fn interaction_sync_ignores_navigation() {
        let ask = std::sync::Arc::new(Ask::new(cordis::Context::new()));
        let question = |text: &str| dock_spine::Question {
            question: text.into(),
            options: vec![dock_spine::QuestionOption {
                label: "好".into(),
                description: String::new(),
                preview: None,
                id: None,
            }],
            multi_select: None,
            id: None,
        };
        let waiting = ask.clone();
        let asked =
            tokio::spawn(
                async move { waiting.ask(vec![question("一？"), question("二？")]).await },
            );
        while ask.front_seq().is_none() {
            tokio::task::yield_now().await;
        }

        let mut t = Transcript::new();
        t.sync_interaction(ask.front_seq(), &ask);
        ask.answer_current(vec!["好".into()], None);
        ask.navigate(1);
        t.sync_interaction(ask.front_seq(), &ask);
        t.sync_interaction(ask.front_seq(), &ask);
        assert_eq!(methods(&t), ["turn/started", "interaction/requested"]);

        ask.cancel();
        t.sync_interaction(ask.front_seq(), &ask);
        assert_eq!(methods(&t).last().unwrap(), "interaction/resolved");
        asked.await.unwrap();
    }

    /// 多选题要把 `multiSelect` 带出去，客户端才知道能选几个；没写的算单选。
    #[tokio::test]
    async fn interaction_requested_carries_multi_select() {
        let ask = std::sync::Arc::new(Ask::new(cordis::Context::new()));
        let question = |text: &str, multi: Option<bool>| dock_spine::Question {
            question: text.into(),
            options: vec![dock_spine::QuestionOption {
                label: "好".into(),
                description: String::new(),
                preview: None,
                id: None,
            }],
            multi_select: multi,
            id: None,
        };
        let waiting = ask.clone();
        let asked = tokio::spawn(async move {
            waiting
                .ask(vec![question("多？", Some(true)), question("单？", None)])
                .await
        });
        while ask.front_seq().is_none() {
            tokio::task::yield_now().await;
        }
        let mut t = Transcript::new();
        t.sync_interaction(ask.front_seq(), &ask);
        let requested = t
            .history_since(0)
            .into_iter()
            .find(|e| e.method == "interaction/requested")
            .unwrap();
        let questions = requested.payload["questions"].as_array().unwrap();
        assert_eq!(questions[0]["multiSelect"], true);
        assert_eq!(questions[1]["multiSelect"], false);
        ask.cancel();
        asked.await.unwrap();
    }

    /// 浏览器接手（`handoff_to_user`）的提问带 `browserHandoff: true`，GUI 据此打开这个
    /// 会话的浏览器面板；普通提问不带这个键，`kind` 照旧是 user_input（嵌入 SDK 只认它）。
    #[tokio::test]
    async fn browser_handoff_questions_are_marked() {
        let ask = std::sync::Arc::new(Ask::new(cordis::Context::new()));
        let question = |id: Option<&str>| dock_spine::Question {
            question: "接手？".into(),
            options: vec![dock_spine::QuestionOption {
                label: "已完成".into(),
                description: String::new(),
                preview: None,
                id: None,
            }],
            multi_select: None,
            id: id.map(str::to_string),
        };
        for (id, marked) in [(Some(dock_spine::HANDOFF_QUESTION_ID), true), (None, false)] {
            let waiting = ask.clone();
            let asked = tokio::spawn(async move { waiting.ask(vec![question(id)]).await });
            while ask.front_seq().is_none() {
                tokio::task::yield_now().await;
            }
            let mut t = Transcript::new();
            t.sync_interaction(ask.front_seq(), &ask);
            let requested = t
                .history_since(0)
                .into_iter()
                .find(|e| e.method == "interaction/requested")
                .unwrap();
            assert_eq!(requested.payload["kind"], "user_input");
            assert_eq!(
                requested.payload.get("browserHandoff").is_some(),
                marked,
                "{}",
                requested.payload
            );
            ask.cancel();
            asked.await.unwrap();
        }
    }

    fn notice() -> LogEvent {
        LogEvent::LlmStream(LlmOutput {
            text: COMPACT_NOTICE.into(),
            ..LlmOutput::default()
        })
    }

    /// 压缩完成那条通知投影成 `item/compaction`，不是一条助手消息。轮中的
    /// 自动压缩就落在这一轮里；空闲时手动 `/compact` 开一轮马上收掉，不留一轮挂着。
    #[test]
    fn compact_notice_becomes_a_compaction_item() {
        let mut t = Transcript::new();
        t.ingest_log(LogEvent::User("hi".into()));
        t.ingest_log(LogEvent::LlmStream(LlmOutput {
            text: "working".into(),
            ..LlmOutput::default()
        }));
        t.ingest_log(notice());
        t.ingest_log(LogEvent::LlmStream(LlmOutput::default()));
        t.ingest_log(LogEvent::LlmStream(LlmOutput {
            text: "done".into(),
            ..LlmOutput::default()
        }));
        t.ingest_log(LogEvent::TurnEnd(TurnEndStatus::Completed));
        assert_eq!(
            methods(&t),
            [
                "turn/started",
                "item/user_message",
                "item/message_delta",
                "item/compaction",
                "item/message_delta",
                "turn/completed",
            ]
        );
        assert_eq!(deltas(&t), ["working", "done"]);

        t.ingest_log(notice());
        assert_eq!(
            methods(&t)[6..],
            ["turn/started", "item/compaction", "turn/completed"]
        );
    }

    /// 自动压缩失败那条说明不是助手消息：失败卡由 `context/compacted` 画，
    /// 不再多推一条一样意思的文字。之后模型照常说话，增量不受影响。
    #[test]
    fn auto_compact_failure_text_is_not_a_message() {
        let mut t = Transcript::new();
        t.ingest_log(LogEvent::User("hi".into()));
        t.ingest_log(LogEvent::LlmStream(LlmOutput {
            text: format!("{AUTO_COMPACT_FAILED_PREFIX}压缩失败：摘要过短。"),
            ..LlmOutput::default()
        }));
        t.ingest_log(LogEvent::LlmStream(LlmOutput {
            text: "继续".into(),
            ..LlmOutput::default()
        }));
        assert_eq!(deltas(&t), ["继续"]);
    }

    /// 压缩进展只推不记：不占序号、不进 `thread/history`。
    #[test]
    fn compaction_progress_is_pushed_but_not_recorded() {
        let mut t = Transcript::new();
        let mut rx = t.tx.subscribe();
        t.ingest_log(LogEvent::User("hi".into()));
        let before = t.latest_seq();
        t.compaction(&CompactProgress {
            trigger: dock_spine::CompactTrigger::Auto,
            status: CompactStatus::Running,
            phase: dock_spine::CompactPhase::Summary,
            attempt: 2,
            max_attempts: 3,
            retry_reason: Some("摘要过短".into()),
            output_tokens: 120,
            before_tokens: 90_000,
            after_tokens: None,
            started: std::time::Instant::now(),
            finished: None,
        });
        assert_eq!(t.latest_seq(), before);
        assert!(!methods(&t).iter().any(|m| m == "context/compacted"));
        let pushed = std::iter::from_fn(|| rx.try_recv().ok())
            .find(|e| e.method == "context/compacted")
            .expect("推给订阅者");
        let params = &pushed.as_notification()["params"];
        assert_eq!(params["seq"], 0);
        assert_eq!(params["status"], "running");
        assert_eq!(params["trigger"], "auto");
        assert_eq!(params["phase"], "summary");
        assert_eq!(params["attempt"], 2);
        assert_eq!(params["retryReason"], "摘要过短");
        assert_eq!(params["outputTokens"], 120);
        assert_eq!(params["beforeTokens"], 90_000);
        assert_eq!(params["turnId"], "t1");
    }

    /// 工具参数的流式片段只推不记；那次调用开始之后不再推。
    #[test]
    fn tool_input_deltas_are_pushed_but_not_recorded() {
        let mut t = Transcript::new();
        let mut rx = t.tx.subscribe();
        t.ingest_log(LogEvent::User("hi".into()));
        let before = t.latest_seq();
        let input = |chunk: u32, delta: &str| PageToolInput {
            page: std::sync::Arc::from(ROOT_IDENTITY),
            call_id: "c1".into(),
            name: "mcp_canvas__canvas_edit".into(),
            chunk,
            delta: delta.into(),
        };
        t.tool_input(&input(0, r#"{"add":["#));
        assert_eq!(t.latest_seq(), before, "不占序号");
        assert!(!methods(&t).iter().any(|m| m == "item/tool_input_delta"));
        let pushed: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok())
            .filter(|e| e.method == "item/tool_input_delta")
            .collect();
        assert_eq!(pushed.len(), 1, "推给订阅者");
        let params = &pushed[0].as_notification()["params"];
        assert_eq!(params["seq"], 0);
        assert_eq!(params["toolCallId"], "c1");
        assert_eq!(params["toolName"], "mcp_canvas__canvas_edit");
        assert_eq!(params["chunk"], 0);
        assert_eq!(params["delta"], r#"{"add":["#);
        assert_eq!(params["turnId"], "t1");
        // 采样收尾、调用开始了：同一个调用晚到的片段不再推。
        t.ingest_log(LogEvent::LlmStream(LlmOutput {
            tool_calls: vec![dock_spine::ToolCall {
                id: "c1".into(),
                name: "mcp_canvas__canvas_edit".into(),
                arguments: r#"{"add":[]}"#.into(),
            }],
            ..LlmOutput::default()
        }));
        t.tool_input(&input(1, "]}"));
        assert!(
            !std::iter::from_fn(|| rx.try_recv().ok()).any(|e| e.method == "item/tool_input_delta")
        );
    }

    /// 命令跑着时的输出片段只推不记；没开始的调用不推。
    #[test]
    fn tool_output_deltas_are_pushed_but_not_recorded() {
        let mut t = Transcript::new();
        let mut rx = t.tx.subscribe();
        t.ingest_log(LogEvent::User("hi".into()));
        let output = |id: &str, chunk: u32, delta: &str, skipped: u64| PageToolOutput {
            page: std::sync::Arc::from(ROOT_IDENTITY),
            call_id: id.into(),
            name: "bash".into(),
            chunk,
            delta: delta.into(),
            skipped,
        };
        t.tool_output(&output("c1", 0, "太早了\n", 0));
        t.ingest_log(LogEvent::LlmStream(LlmOutput {
            tool_calls: vec![dock_spine::ToolCall {
                id: "c1".into(),
                name: "bash".into(),
                arguments: r#"{"command":"npm test"}"#.into(),
            }],
            ..LlmOutput::default()
        }));
        let before = t.latest_seq();
        t.tool_output(&output("c1", 0, "ok 1\n", 0));
        t.tool_output(&output("c1", 1, "ok 9\n", 4096));
        assert_eq!(t.latest_seq(), before, "不占序号");
        assert!(!methods(&t).iter().any(|m| m == "item/tool_output_delta"));
        let pushed: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok())
            .filter(|e| e.method == "item/tool_output_delta")
            .map(|e| e.as_notification()["params"].clone())
            .collect();
        assert_eq!(pushed.len(), 2, "没开始的那段不推：{pushed:?}");
        assert_eq!(pushed[0]["seq"], 0);
        assert_eq!(pushed[0]["toolCallId"], "c1");
        assert_eq!(pushed[0]["delta"], "ok 1\n");
        assert_eq!(pushed[1]["chunk"], 1);
        assert_eq!(pushed[1]["skipped"], 4096);
        assert_eq!(pushed[1]["turnId"], "t1");
    }

    /// 同组子代理之间直接发的一条（父会话里的 `Notice`）投成带 `to` 的
    /// `item/agent_message`；主会话闲着时挂在最近那一轮上，不开新的一轮。子代理自己的
    /// 投影里不出（那是父会话的记录）。
    #[test]
    fn teammate_messages_project_with_their_recipient_without_opening_a_turn() {
        let mut t = Transcript::new();
        t.ingest_log(LogEvent::User("派两个人".into()));
        t.turn_ended(&TurnEndStatus::Completed);
        t.ingest_log(dock_spine::agent_message_notice(
            "kid-a",
            "kid-b",
            "你查 runner\n我查 store",
        ));
        let events = t.history_since(0);
        let last = events.last().unwrap();
        assert_eq!(last.method, "item/agent_message");
        assert_eq!(last.turn_id, "t1", "挂在最近那一轮上");
        assert_eq!(last.payload["from"], "kid-a");
        assert_eq!(last.payload["to"], "kid-b");
        assert_eq!(last.payload["kind"], "message");
        assert_eq!(last.payload["text"], "你查 runner\n我查 store");
        assert!(
            !events.iter().skip(2).any(|e| e.method == "turn/started"),
            "不为它开一轮：{:?}",
            events.iter().map(|e| &e.method).collect::<Vec<_>>()
        );
    }

    #[test]
    fn notice_is_not_projected() {
        let mut t = Transcript::new();
        t.ingest_log(LogEvent::User("hi".into()));
        let after_user = t.history_since(0).len();
        t.ingest_log(LogEvent::Notice {
            kind: dock_spine::NoticeKind::WorkflowReport,
            title: "deep-research · planner 上报".into(),
            body: "阶段性结论".into(),
        });
        assert_eq!(
            t.history_since(0).len(),
            after_user,
            "Notice 不该变成 dock.1 事件：{:?}",
            t.history_since(0)
                .iter()
                .map(|e| &e.method)
                .collect::<Vec<_>>()
        );
    }

    #[test]
    fn stream_text_delta_suffix_on_utf8_growth() {
        assert_eq!(stream_text_delta("你", "你好").as_deref(), Some("好"));
        assert_eq!(stream_text_delta("你好", "你好").as_deref(), None);
    }

    #[test]
    fn stream_text_delta_does_not_slice_inside_multibyte_char() {
        let previous = "a".repeat(45);
        let current = "bash 工具被权限拒 1m29 需要审批）。我用";
        assert!(!current.is_char_boundary(previous.len()));
        assert_eq!(
            stream_text_delta(&previous, current).as_deref(),
            Some(current)
        );
        assert_eq!(stream_text_delta(&previous, "").as_deref(), None);
    }

    /// 回归：开着的页一个 token 一条增量，`thread/history` 以前原样整份给（一轮几千条、
    /// 长会话几十 MB）。连着的并成两条：前面的并一条（第一条的时间、倒数第二条的 seq），
    /// 最后一条原样；思考 / 正文、不同的轮各算各的，别的事件原样、顺序不变。
    #[test]
    fn compact_stream_deltas_keeps_text_seq_and_time_span() {
        let mut t = Transcript::new();
        t.ingest_log(LogEvent::User("hi".into()));
        let mut think = String::new();
        for (i, piece) in ["先", "看", "看", "文件"].into_iter().enumerate() {
            think.push_str(piece);
            t.clock = Some(1000 + i as u128);
            t.ingest_log(LogEvent::LlmStream(LlmOutput {
                reasoning: think.clone(),
                ..Default::default()
            }));
        }
        let mut text = String::new();
        for (i, piece) in ["好", "的"].into_iter().enumerate() {
            text.push_str(piece);
            t.clock = Some(2000 + i as u128);
            t.ingest_log(LogEvent::LlmStream(LlmOutput {
                reasoning: think.clone(),
                text: text.clone(),
                ..Default::default()
            }));
        }
        t.clock = None;
        t.ingest_log(LogEvent::User("again".into()));
        let mut again = String::new();
        for piece in ["一", "二", "三"] {
            again.push_str(piece);
            t.ingest_log(LogEvent::LlmStream(LlmOutput {
                text: again.clone(),
                ..Default::default()
            }));
        }

        let raw = t.history_since(0);
        let compact = compact_stream_deltas(raw.clone());
        let deltas = |events: &[ProjectedEvent]| -> Vec<(String, String, u64, String)> {
            events
                .iter()
                .filter(|e| e.method.ends_with("_delta"))
                .map(|e| {
                    let d = e.payload["delta"].as_str().unwrap_or_default().to_string();
                    (e.method.clone(), d, e.seq, e.timestamp.clone())
                })
                .collect()
        };
        let before = deltas(&raw);
        assert_eq!(before.len(), 4 + 2 + 3, "{before:?}");
        let after = deltas(&compact);
        let seq = |i: usize| before[i].2;
        assert_eq!(
            after,
            vec![
                (
                    "item/reasoning_delta".into(),
                    "先看看".into(),
                    seq(2),
                    "1000".into()
                ),
                (
                    "item/reasoning_delta".into(),
                    "文件".into(),
                    seq(3),
                    "1003".into()
                ),
                // 只有两条的不并。
                (
                    "item/message_delta".into(),
                    "好".into(),
                    seq(4),
                    "2000".into()
                ),
                (
                    "item/message_delta".into(),
                    "的".into(),
                    seq(5),
                    "2001".into()
                ),
                // 下一轮另起一段。
                (
                    "item/message_delta".into(),
                    "一二".into(),
                    seq(7),
                    before[6].3.clone()
                ),
                (
                    "item/message_delta".into(),
                    "三".into(),
                    seq(8),
                    before[8].3.clone()
                ),
            ]
        );
        let others = |events: &[ProjectedEvent]| -> Vec<(String, u64)> {
            events
                .iter()
                .filter(|e| !e.method.ends_with("_delta"))
                .map(|e| (e.method.clone(), e.seq))
                .collect()
        };
        assert_eq!(others(&raw), others(&compact));
        let order: Vec<u64> = compact.iter().map(|e| e.seq).collect();
        assert!(order.windows(2).all(|w| w[0] < w[1]), "{order:?}");
    }

    /// 模型的思考过程按增量推 `item/reasoning_delta`，排在同一次采样的正文前面；
    /// 下一轮从头算，不把上一轮的思考当前缀。
    #[test]
    fn llm_stream_projects_reasoning_deltas_before_text() {
        let mut t = Transcript::new();
        t.ingest_log(LogEvent::User("hi".into()));
        t.ingest_log(LogEvent::LlmStream(LlmOutput {
            reasoning: "先看".into(),
            ..Default::default()
        }));
        t.ingest_log(LogEvent::LlmStream(LlmOutput {
            reasoning: "先看文件".into(),
            text: "好".into(),
            ..Default::default()
        }));
        t.ingest_log(LogEvent::User("again".into()));
        t.ingest_log(LogEvent::LlmStream(LlmOutput {
            reasoning: "先看文件".into(),
            ..Default::default()
        }));
        let got: Vec<(String, String)> = t
            .history_since(0)
            .into_iter()
            .filter(|e| e.method.ends_with("_delta"))
            .map(|e| {
                let delta = e
                    .payload
                    .get("delta")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                (e.method.clone(), delta.to_string())
            })
            .collect();
        let want = [
            ("item/reasoning_delta", "先看"),
            ("item/reasoning_delta", "文件"),
            ("item/message_delta", "好"),
            ("item/reasoning_delta", "先看文件"),
        ];
        assert_eq!(
            got,
            want.map(|(m, d)| (m.to_string(), d.to_string())).to_vec()
        );
    }

    /// 旧会话落盘的 reasoning 缺开标签：投影只推 thinking_blocks 摘要，不推 AQEA 密文。
    #[test]
    fn leaky_reasoning_with_thinking_blocks_projects_summary_only() {
        use dock_base::types::ThinkingBlock;
        let mut t = Transcript::new();
        t.ingest_log(LogEvent::User("hi".into()));
        t.ingest_log(LogEvent::LlmStream(LlmOutput {
            reasoning:
                "AQEAxY98byFUH9pW8-HCEzli3wAAAAAa3tDx-</signature>\n\n用户问有哪些未提交的改动。"
                    .into(),
            thinking_blocks: vec![ThinkingBlock::Thinking {
                thinking: "用户问有哪些未提交的改动。".into(),
                signature: "AQEAxY98byFUH9pW8-HCEzli3wAAAAAa3tDx-".into(),
            }],
            ..Default::default()
        }));
        let got: Vec<(String, String)> = t
            .history_since(0)
            .into_iter()
            .filter_map(|e| {
                if e.method == "item/reasoning_delta" {
                    Some((
                        e.method.clone(),
                        e.payload["delta"].as_str().unwrap_or("").to_string(),
                    ))
                } else {
                    None
                }
            })
            .collect();
        assert_eq!(got.len(), 1, "{got:?}");
        assert_eq!(got[0].1, "用户问有哪些未提交的改动。");
        assert!(!got[0].1.contains("AQEA"), "{got:?}");
        assert!(!got[0].1.contains("signature"), "{got:?}");
    }

    #[test]
    fn llm_stream_rewrite_after_long_prefix_does_not_panic() {
        let mut t = Transcript::new();
        t.ingest_log(LogEvent::User("hi".into()));
        t.ingest_log(LogEvent::LlmStream(LlmOutput {
            text: "a".repeat(45),
            ..Default::default()
        }));
        t.ingest_log(LogEvent::LlmStream(LlmOutput {
            text: "bash 工具被权限拒 1m29 需要审批）。我用".into(),
            ..Default::default()
        }));
        assert!(deltas(&t).iter().any(|d| d.contains("需要审批）")));
    }

    #[test]
    fn llm_stream_empty_resets_prefix_before_next_sample() {
        let mut t = Transcript::new();
        t.ingest_log(LogEvent::User("hi".into()));
        t.ingest_log(LogEvent::LlmStream(LlmOutput {
            text: "a".repeat(45),
            ..Default::default()
        }));
        t.ingest_log(LogEvent::LlmStream(LlmOutput::default()));
        t.ingest_log(LogEvent::LlmStream(LlmOutput {
            text: "bash 工具被权限拒 1m29 需要审批）。我用".into(),
            ..Default::default()
        }));
        let got = deltas(&t);
        assert_eq!(
            got.last().map(String::as_str),
            Some("bash 工具被权限拒 1m29 需要审批）。我用")
        );
    }

    /// 回归：流式每一段都是「有文本、没工具」，以前每段都发一对
    /// turn/completed + turn/started（轮次 id 一路涨）。现在一轮只在
    /// `session/turn-end`（`turn_ended`）时结束一次；用量更新发的是原样副本，
    /// 完整回复只推一次。
    #[test]
    fn a_streamed_reply_is_one_turn_and_pushed_once() {
        let mut t = Transcript::new();
        t.ingest_log(LogEvent::User("hi".into()));
        t.ingest_log(LogEvent::LlmStream(LlmOutput::default()));
        for s in ["当前", "当前目录", "当前目录只有", "当前目录只有"] {
            t.ingest_log(LogEvent::LlmStream(LlmOutput {
                text: s.into(),
                ..Default::default()
            }));
        }
        assert!(
            !methods(&t).iter().any(|m| m == "turn/completed"),
            "流式中途不该结束：{:?}",
            methods(&t)
        );
        t.turn_ended(&TurnEndStatus::Completed);
        t.turn_ended(&TurnEndStatus::Completed);
        assert_eq!(deltas(&t).concat(), "当前目录只有");
        let m = methods(&t);
        assert_eq!(
            m.iter().filter(|m| *m == "turn/started").count(),
            1,
            "{m:?}"
        );
        assert_eq!(
            m.iter().filter(|m| *m == "turn/completed").count(),
            1,
            "{m:?}"
        );
        assert_eq!(m.last().map(String::as_str), Some("turn/completed"));
    }

    /// 回归：一轮出错（如模型请求失败）以前只回给 TUI，dock.1 客户端只看到
    /// `turn/completed {status: completed}`、没有任何产出，不知道出了错。
    #[test]
    fn turn_end_reports_failure_and_cancel() {
        let completed = |t: &Transcript| {
            t.history_since(0)
                .into_iter()
                .filter(|e| e.method == "turn/completed")
                .map(|e| e.payload)
                .collect::<Vec<_>>()
        };
        let mut t = Transcript::new();
        t.ingest_log(LogEvent::User("hi".into()));
        t.turn_ended(&TurnEndStatus::Failed("模型请求失败：HTTP 400".into()));
        t.ingest_log(LogEvent::User("again".into()));
        t.turn_ended(&TurnEndStatus::Cancelled);
        let ends = completed(&t);
        assert_eq!(ends.len(), 2, "{ends:?}");
        assert_eq!(ends[0]["status"], "failed");
        assert_eq!(ends[0]["error"], "模型请求失败：HTTP 400");
        assert_eq!(ends[1]["status"], "cancelled");
        assert!(ends[1].get("error").is_none(), "{:?}", ends[1]);
    }

    /// 回放照落盘的 `turn-end` 报每一轮的结果（停止、出错带原文，用它的时间），
    /// 不再一律补成完成；只有更早、没有这一行的会话才按旧规则补（最后一次采样
    /// 带错误算失败）。
    #[test]
    fn replay_reports_recorded_turn_ends_and_falls_back_for_old_rows() {
        let at = |s: u64| UNIX_EPOCH + std::time::Duration::from_secs(s);
        let events = vec![
            LogEvent::User("a".into()),
            LogEvent::LlmStream(LlmOutput {
                text: "partial".into(),
                ..Default::default()
            }),
            LogEvent::TurnEnd(TurnEndStatus::Cancelled),
            LogEvent::User("b".into()),
            LogEvent::TurnEnd(TurnEndStatus::Failed("HTTP 404".into())),
            // 旧会话接着往下聊：这一轮没有 turn-end。
            LogEvent::User("c".into()),
            LogEvent::LlmStream(LlmOutput {
                error: Some("HTTP 500".into()),
                ..Default::default()
            }),
        ];
        let times = vec![
            at(100),
            at(110),
            at(133),
            at(200),
            at(201),
            at(300),
            at(302),
        ];
        let mut t = Transcript::new();
        t.replay(&events, &times);
        let ends: Vec<_> = t
            .history_since(0)
            .into_iter()
            .filter(|e| e.method == "turn/completed")
            .collect();
        assert_eq!(ends.len(), 3, "{:?}", methods(&t));
        assert_eq!(ends[0].payload["status"], "cancelled");
        assert_eq!(ends[0].timestamp, "133000", "用 turn-end 自己的时间");
        assert_eq!(ends[1].payload["status"], "failed");
        assert_eq!(ends[1].payload["error"], "HTTP 404");
        assert_eq!(ends[2].payload["status"], "failed");
        assert_eq!(ends[2].payload["error"], "HTTP 500");
    }

    /// 回归：`item/tool_completed` 以前恒为 completed，客户端只能按输出猜失败。
    /// 现在照 Dock 落下的 `is_error` 报：失败 failed、停止时补的「已中断。」cancelled、
    /// 用户在权限门拒绝的 denied。
    #[test]
    fn tool_completed_status_follows_the_recorded_flag() {
        let tool = |id: &str, content: &str, is_error: bool| LogEvent::ToolExecute {
            id: id.into(),
            name: "bash".into(),
            arguments: "{}".into(),
            content: content.into(),
            images: Vec::new(),
            is_error,
        };
        let mut t = Transcript::new();
        t.ingest_log(LogEvent::User("hi".into()));
        t.ingest_log(tool("a", "ok", false));
        t.ingest_log(tool("b", "exit status: 1\nboom", true));
        t.ingest_log(tool("c", dock_spine::INTERRUPTED_TOOL_RESULT, true));
        t.ingest_log(tool("d", dock_spine::PERMISSION_DENIED_TOOL_RESULT, true));
        // 停止时还在跑的那次调用：写明跑了多久、带着已产出的输出，仍算 cancelled。
        let stopped = dock_base::types::interrupted_tool_result(
            std::time::Duration::from_millis(1200),
            "partial line",
        );
        t.ingest_log(tool("e", &stopped, true));
        // 无人值守时等审批超时：也是被拒绝（以拒绝的那句开头）。
        let timed_out =
            dock_spine::approval_timed_out_tool_result(std::time::Duration::from_secs(900));
        t.ingest_log(tool("f", &timed_out, true));
        let statuses: Vec<_> = t
            .history_since(0)
            .into_iter()
            .filter(|e| e.method == "item/tool_completed")
            .map(|e| e.payload["status"].as_str().unwrap_or("").to_string())
            .collect();
        assert_eq!(
            statuses,
            [
                "completed",
                "failed",
                "cancelled",
                "denied",
                "cancelled",
                "denied"
            ]
        );
    }

    /// 智能授权替用户做的决定挂到那次工具调用上（`item/tool_approval`），回放也一样；
    /// 别的 Notice 照旧不投影。
    #[test]
    fn approval_notes_attach_to_their_tool_call() {
        let events = vec![
            LogEvent::User("跑测试".into()),
            dock_spine::approval_notice("c1", dock_spine::ApprovalBy::Judge, "跑项目的测试"),
            LogEvent::Notice {
                kind: NoticeKind::WorkflowDone,
                title: "x".into(),
                body: "y".into(),
            },
            dock_spine::approval_notice(
                "c2",
                dock_spine::ApprovalBy::Timeout,
                "等了 15 分钟没人批准",
            ),
        ];
        let mut live = Transcript::new();
        for e in events.clone() {
            live.ingest_log(e);
        }
        let mut replayed = Transcript::new();
        let times = vec![UNIX_EPOCH; events.len()];
        replayed.replay(&events, &times);
        for t in [live, replayed] {
            let notes: Vec<_> = t
                .history_since(0)
                .into_iter()
                .filter(|e| e.method == "item/tool_approval")
                .map(|e| e.payload)
                .collect();
            assert_eq!(notes.len(), 2, "{notes:?}");
            assert_eq!(notes[0]["toolCallId"], "c1");
            assert_eq!(notes[0]["by"], "judge");
            assert_eq!(notes[0]["reason"], "跑项目的测试");
            assert_eq!(notes[1]["by"], "timeout");
        }
    }

    /// 回归：从落盘事件重建投影（重开会话、看关着的会话）以前时间戳全是「现在」，
    /// 最后一轮只有 turn/started 没有 turn/completed —— 客户端当它还在跑。
    #[test]
    fn replay_closes_every_turn_and_keeps_recorded_times() {
        let at = |s: u64| UNIX_EPOCH + std::time::Duration::from_secs(s);
        let events = vec![
            LogEvent::User("a".into()),
            LogEvent::LlmStream(LlmOutput {
                text: "ok".into(),
                ..Default::default()
            }),
            LogEvent::User("b".into()),
            LogEvent::LlmStream(LlmOutput {
                error: Some("HTTP 500".into()),
                ..Default::default()
            }),
        ];
        let times = vec![at(100), at(130), at(200), at(203)];
        let mut t = Transcript::new();
        t.replay(&events, &times);
        let all = t.history_since(0);
        let ends: Vec<_> = all
            .iter()
            .filter(|e| e.method == "turn/completed")
            .collect();
        assert_eq!(ends.len(), 2, "每一轮都要收尾：{:?}", methods(&t));
        assert_eq!(ends[0].payload["status"], "completed");
        assert_eq!(ends[1].payload["status"], "failed");
        assert_eq!(ends[1].payload["error"], "HTTP 500");
        let started: Vec<_> = all.iter().filter(|e| e.method == "turn/started").collect();
        assert_eq!(started[0].timestamp, "100000", "用落盘的时间");
        assert_eq!(ends[0].timestamp, "130000");
        assert_eq!(ends[1].timestamp, "203000");
    }

    #[test]
    fn llm_stream_emits_char_suffix_when_text_grows() {
        let mut t = Transcript::new();
        t.ingest_log(LogEvent::User("hi".into()));
        t.ingest_log(LogEvent::LlmStream(LlmOutput {
            text: "你".into(),
            ..Default::default()
        }));
        t.ingest_log(LogEvent::LlmStream(LlmOutput {
            text: "你好".into(),
            ..Default::default()
        }));
        assert_eq!(deltas(&t), vec!["你".to_string(), "好".to_string()]);
    }

    /// 回放（重开会话 / 看关着的会话）也要带上附件：客户端刷新后全靠它取像素。
    #[test]
    fn replayed_user_message_keeps_attachment_digest() {
        let mut t = Transcript::new();
        let events = vec![LogEvent::User(dock_base::types::UserMessage {
            text: "[Image #1] 这是什么".into(),
            images: vec![dock_base::types::UserImage {
                digest: Some("ab".repeat(32)),
                mime: "image/png".into(),
                data: std::sync::Arc::from([7u8; 32].as_slice()),
                width: 8,
                height: 8,
            }],
        })];
        t.replay(&events, &[]);
        let user = t
            .history_since(0)
            .into_iter()
            .find(|e| e.method == "item/user_message")
            .expect("user message");
        assert_eq!(user.payload["attachments"][0]["digest"], "ab".repeat(32));
        assert_eq!(user.payload["attachments"][0]["index"], 0);
    }

    #[test]
    fn user_message_includes_attachment_metadata() {
        let mut t = Transcript::new();
        t.ingest_log_with(LogEvent::User(dock_base::types::UserMessage {
            text: "[Image #1] 这是什么".into(),
            images: vec![dock_base::types::UserImage {
                digest: None,
                mime: "image/png".into(),
                data: std::sync::Arc::from([7u8; 32].as_slice()),
                width: 8,
                height: 8,
            }],
        }));
        let user = t
            .history_since(0)
            .into_iter()
            .find(|e| e.method == "item/user_message")
            .expect("user message");
        assert_eq!(user.payload["content"], "[Image #1] 这是什么");
        assert_eq!(user.payload["attachments"][0]["mimeType"], "image/png");
        assert!(user.payload["attachments"][0].get("data").is_none());
        // 客户端没有本地预览时按摘要取像素：索引与摘要都要带上。
        assert_eq!(user.payload["attachments"][0]["index"], 0);
        assert_eq!(
            user.payload["attachments"][0]["digest"]
                .as_str()
                .unwrap()
                .len(),
            64,
            "摘要应是 sha256 十六进制"
        );
    }
}
