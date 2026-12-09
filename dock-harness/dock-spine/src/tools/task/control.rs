//! Mailbox tools for the independent `subagent` grain.

use serde::Deserialize;

use crate::tools::registry::tool_result;
use dock_base::types::{ToolCall, ToolResult, ToolSpec};

use cordis::Context;

use super::backend::SubagentBackend;
use super::store::InterruptOutcome;
use super::types::{SubagentOwner, SubagentRequest, SubagentRuntimeOverrides};
use super::{SubagentLife, Subagents};
use crate::names::SESSIONS;
use crate::session::log::Sessions;

pub(super) const SEND_TOOL_NAME: &str = "send_message";

const NO_SUBAGENTS: &str = "(no subagents)";

pub(super) fn send_spec() -> ToolSpec {
    ToolSpec {
        name: SEND_TOOL_NAME.into(),
        description: "Send a message to an adjacent agent: one of your direct subagents (agent_id from task / list_agents), or, when you are a subagent, the agent that started you (its id is in your first task), or a teammate spawned into the same team (list_agents shows them). Other siblings and yourself are rejected. A running target reads it at its next step. An idle subagent starts its next turn when its parent writes; a teammate's message only waits for the target's next turn unless wake is true. Does not wait for a reply and does not end your turn."
            .into(),
        parameters_json: r#"{"type":"object","properties":{"agent_id":{"type":"string"},"message":{"type":"string"},"wake":{"type":"boolean","description":"Teammates only: start an idle teammate's turn now. That turn runs with the narrower of your and its capabilities. Default false."}},"required":["agent_id","message"]}"#.into(),
    }
}

pub(super) fn list_spec() -> ToolSpec {
    ToolSpec {
        name: "list_agents".into(),
        description: "List your subagents that can still be continued (running or idle), with queued message counts, and, when you are in a team, your teammates. Disposed ones are omitted. This is the status source of truth after send_message.".into(),
        parameters_json: r#"{"type":"object","properties":{}}"#.into(),
    }
}

pub(super) fn interrupt_spec() -> ToolSpec {
    ToolSpec {
        name: "interrupt_agent".into(),
        description: "Stop your subagent's current turn and park it idle. Queued messages are kept and will run next. Already-idle is a no-op — it does not start a turn; use send_message to wake an idle subagent.".into(),
        parameters_json: r#"{"type":"object","properties":{"agent_id":{"type":"string"}},"required":["agent_id"]}"#.into(),
    }
}

#[derive(Debug, Deserialize)]
struct SendInput {
    /// 旧名 `subagent_id` 仍然收：`/resume` 回来的历史里全是它。
    #[serde(alias = "subagent_id")]
    agent_id: String,
    message: String,
    #[serde(default)]
    wake: bool,
}

#[derive(Debug, Deserialize)]
struct InterruptInput {
    /// 与 `send_message` 同名；旧名 `subagent_id` 仍然收。
    #[serde(alias = "subagent_id")]
    agent_id: String,
}

pub(super) async fn run_send(sub: &Subagents, sender: String, call: ToolCall) -> ToolResult {
    let input: SendInput = match serde_json::from_str(&call.arguments) {
        Ok(v) => v,
        Err(e) => return tool_result(call, format!("Error: invalid send_message arguments: {e}")),
    };
    if input.message.trim().is_empty() {
        return tool_result(call, "Error: message is required");
    }
    match sub.send_between(&sender, input.agent_id.trim(), &input.message, input.wake) {
        Ok(msg) => tool_result(call, msg),
        Err(e) => tool_result(call, format!("Error: {e}")),
    }
}

pub(super) async fn run_list(sub: &Subagents, sender: String, call: ToolCall) -> ToolResult {
    tool_result(call, sub.list_agents_of(&sender))
}

pub(super) async fn run_interrupt(sub: &Subagents, sender: String, call: ToolCall) -> ToolResult {
    let input: InterruptInput = match serde_json::from_str(&call.arguments) {
        Ok(v) => v,
        Err(e) => {
            return tool_result(
                call,
                format!("Error: invalid interrupt_agent arguments: {e}"),
            );
        }
    };
    let id = input.agent_id.trim();
    if let Err(e) = sub.ensure_child_of(&sender, id) {
        return tool_result(call, format!("Error: {e}"));
    }
    tool_result(call, sub.interrupt_agent(id))
}

impl Subagents {
    /// 用户（TUI 框底输入）发给子代理：不走相邻授权。`urgent`：在跑就作为插话
    /// 在下一个步骤边界并进这一轮（不打断），idle 就开下一轮。
    pub fn send_message(&self, id: &str, message: &str, urgent: bool) -> Result<String, String> {
        let was_running = if urgent {
            self.store.push_urgent(id, message.to_string())?
        } else {
            self.store.enqueue_queued(id, message.to_string())?
        };
        // 闲着时用户这一句开了新的一轮：结果送达父级但不叫醒它（在跑时并进的是父级
        // 开的那一轮，照旧）。
        if !was_running {
            self.store.set_user_turn(id, true);
        }
        Ok(send_ack(id, urgent, was_running))
    }

    /// 模型的 `send_message`：只走相邻的一条边，外加同组兄弟之间那一条。
    ///
    /// - 父 → 直接子：进孩子的队列。在跑就在下一步读到，idle 就开下一轮。
    /// - 子 → 启动它的会话：进父信箱（workflow 的孩子进 run 自己的队列）。
    /// - 组员 → 同组组员（同一父级、`task` 时给了同一个 `team`）：见 [`Self::send_to_teammate`]。
    ///
    /// 别的兄弟、隔代、自己一律拒绝。发送方身份由调用方的会话给出，模型填不了。
    /// `wake` 只对组员之间有意义：父级发的照旧叫醒。
    pub fn send_between(
        &self,
        sender: &str,
        target: &str,
        message: &str,
        wake: bool,
    ) -> Result<String, String> {
        if target.is_empty() {
            return Err("agent_id 不能为空".into());
        }
        if target == sender {
            return Err("不能给自己发消息".into());
        }
        if let Some(slot) = self.store.get(target) {
            if slot.parent != sender && self.store.get(sender).is_some() {
                return self.send_to_teammate(sender, target, message, wake);
            }
            self.ensure_child_of(sender, target)?;
            // 父级发话：这一轮（或下一轮）是父级要的结果，结束时照常叫醒它。
            self.store.set_user_turn(target, false);
            // 父级插话了：这一组的互发重新计数。
            if let Some(team) = self.store.team_of(target) {
                self.store.reset_team_hops(sender, &team);
            }
            let was_running = self.store.enqueue_queued(target, message.to_string())?;
            return Ok(if was_running {
                format!("message delivered to running agent {target}; it reads it at its next step")
            } else {
                format!("message delivered to idle agent {target}; its next turn is starting now")
            });
        }
        match self.store.get(sender) {
            Some(me) if me.parent == target => {
                self.deliver_report(sender, message)?;
                Ok(format!("message delivered to {target}"))
            }
            Some(me) => Err(format!(
                "{target} 不是启动你的代理；子代理只能发给 {}",
                me.parent
            )),
            None => Err(format!("未知的代理 {target}")),
        }
    }

    /// 组员之间直接发话（参考 Codex 的 `send_message` / `followup_task` 与 Claude Code
    /// agent teams 的信箱）。
    ///
    /// - 只认**同一父级、同一组**：`task` 时显式给的 `team`，不按「同一个父级」推断。
    /// - 在跑的对方下一步读到；闲着的默认不叫醒，收着等它下一轮开跑时带上。`wake` 才
    ///   开新一轮，而且 Stop 之后、父级下一次开一轮之前叫不醒（[`ChildStore::team_wakes_open`]），
    ///   那一轮按两边能力档位的交集跑（runner 里收窄）。
    /// - 父级不插话时一组最多互发 [`super::store::TEAM_HOP_LIMIT`] 条；发给预设声明的枢纽
    ///   （组员每一跳向它汇报）不计数。
    /// - 每条都在父级那一页记一条只给人看的 `Notice`：父级的模型看不到（组员停下时的回合
    ///   结束通知才带结果给它），用户看得到组里在说什么。
    fn send_to_teammate(
        &self,
        sender: &str,
        target: &str,
        message: &str,
        wake: bool,
    ) -> Result<String, String> {
        let (Some(me), Some(them)) = (self.store.get(sender), self.store.get(target)) else {
            return Err(format!("未知的代理 {target}"));
        };
        let my_team = me.team.lock().unwrap().clone();
        let their_team = them.team.lock().unwrap().clone();
        let same_team = me.parent == them.parent
            && my_team.is_some()
            && my_team == their_team
            && !them.detached.load(std::sync::atomic::Ordering::Relaxed);
        if !same_team {
            return Err(format!(
                "{target} 不是你的组员；子代理只能发给 {}，或者 task 时分在同一个 team 里的兄弟",
                me.parent
            ));
        }
        let team = my_team.unwrap_or_default();
        let idle = them.life() == SubagentLife::Idle;
        if wake && idle && !self.store.team_wakes_open(&me.parent) {
            return Err(format!(
                "用户刚停下了这一组；{target} 闲着，现在叫不醒它。把情况用 send_message 回报给 {}",
                me.parent
            ));
        }
        // 发给预设声明的枢纽不计数：组员 → 枢纽是单向汇报，单靠它转不成圈；圈里总有一条
        // 从枢纽发出去、或组员之间直发的消息，那些照数，来回停不下照样会被拦住。
        if !self.store.is_declared_hub(target, &team) {
            self.store.take_team_hop(&me.parent, &team)?;
        }
        let inbound = super::store::Inbound {
            from: Some(sender.to_string()),
            text: message.to_string(),
        };
        let ack = if idle && !wake {
            self.store.hold_for_next_turn(target, inbound)?;
            format!(
                "message held for idle teammate {target}; it reads it when its next turn starts (pass wake: true to start that turn now)"
            )
        } else {
            let was_running = self.store.enqueue_inbound(target, inbound)?;
            if was_running {
                format!(
                    "message delivered to running teammate {target}; it reads it at its next step"
                )
            } else {
                // 兄弟开的这一轮不是用户开的：结束时照常叫醒父级。
                self.store.set_user_turn(target, false);
                format!(
                    "message delivered to idle teammate {target}; its next turn is starting now"
                )
            }
        };
        self.store.note_sibling_message(sender, target, message);
        Ok(ack)
    }

    /// `target` 必须是 `sender` 的直接子代理。
    pub(super) fn ensure_child_of(&self, sender: &str, target: &str) -> Result<(), String> {
        match self.store.get(target) {
            None => Err(format!("未知的代理 {target}")),
            Some(slot) if slot.parent != sender => Err(format!(
                "{target} 不是你的直接子代理；只能发给自己启动的子代理或启动你的代理"
            )),
            Some(_) => Ok(()),
        }
    }

    /// `parent` 名下还能续的孩子。
    pub fn list_agents_of(&self, parent: &str) -> String {
        let mut out = self.list_rows(self.store.children_of(parent));
        // 组员：调用方自己是某一组的孩子时，列出同组还能续的兄弟。
        let mates = self.store.teammates_of(parent);
        if !mates.is_empty() {
            let team = self.store.team_of(parent).unwrap_or_default();
            let rows = self.list_rows(mates);
            out = if out == NO_SUBAGENTS {
                format!("teammates (team {team}):\n{rows}")
            } else {
                format!("{out}\n\nteammates (team {team}):\n{rows}")
            };
        }
        out
    }

    fn list_rows(&self, snaps: Vec<super::SubagentSnap>) -> String {
        let rows: Vec<String> = snaps
            .into_iter()
            .filter(|s| !s.done)
            .map(|s| {
                let status = if s.idle { "idle" } else { "running" };
                let (queued, urgent) = self.store.inbox_pending(&s.id);
                let mut inbox = String::new();
                if queued > 0 {
                    inbox.push_str(&format!(" queued={queued}"));
                }
                if urgent {
                    inbox.push_str(" urgent");
                }
                let label = if s.description.trim().is_empty() {
                    s.subagent_type.clone()
                } else {
                    format!("{} — {}", s.subagent_type, s.description)
                };
                format!("{} [{status}]{inbox} — {label}", s.id)
            })
            .collect();
        if rows.is_empty() {
            NO_SUBAGENTS.into()
        } else {
            rows.join("\n")
        }
    }

    pub fn interrupt_agent(&self, id: &str) -> String {
        match self.store.request_interrupt(id) {
            InterruptOutcome::Requested => format!("interrupt requested for agent {id}"),
            InterruptOutcome::Settled => format!(
                "agent {id} is already idle; interrupt does not start a turn — use send_message"
            ),
            InterruptOutcome::Missing => format!("unknown agent {id}"),
        }
    }

    pub fn deliver_report(&self, from_id: &str, output: &str) -> Result<String, String> {
        if self.store.snapshot(from_id).is_none() {
            return Err("direct parent is not live; message was not delivered".into());
        };
        self.store.push_report(from_id, output);
        Ok("message delivered to the agent that started you".into())
    }

    /// 在跑的子代理 `id` 在步边界取走父级排队的消息，已包好 `<system-reminder>`。
    pub fn drain_child_inbox(&self, id: &str) -> Vec<String> {
        let Some(parent) = self.store.get(id).map(|s| s.parent.clone()) else {
            return Vec::new();
        };
        self.store
            .take_queued_for_step(id)
            .iter()
            .map(|m| {
                let from = m.from.as_deref().unwrap_or(&parent);
                super::format::wrap_reminder(&format!("Agent {from} sent a message:\n{}", m.text))
            })
            .collect()
    }

    /// 同 [`Self::drain_parent_notices`]，并把子代理交回来的东西记成回流（docs/SUBAGENT-FORK.md
    /// 4.3）：并进 `sessions` 这段会话、并在它此刻的末尾。会话没落盘（没有 id）就只送不记。
    pub fn drain_parent_notices_into(
        &self,
        sessions: &crate::session::log::Sessions,
    ) -> Vec<String> {
        let notices = self.store.drain_notices(sessions.identity());
        let session = sessions.live_session_id();
        if !session.is_empty() {
            let at = sessions.events().len();
            for child in notices.iter().filter_map(super::store::notice_child) {
                self.store.record_merge(child, result_merge(&session, at));
            }
        }
        notices
            .iter()
            .map(|n| super::format::wrap_reminder(&super::format::format_parent_notice(n)))
            .collect()
    }

    /// 前台等到的结果：作为 `task` 的工具结果并进 `sessions`，记一笔回流。
    pub fn record_result_merge(&self, child: &str, sessions: &crate::session::log::Sessions) {
        let session = sessions.live_session_id();
        if !session.is_empty() {
            self.store
                .record_merge(child, result_merge(&session, sessions.events().len()));
        }
    }

    /// 会话 `parent` 的下一次采样要带的通知。Bodies already wrapped in `<system-reminder>`.
    pub fn drain_parent_notices(&self, parent: &str) -> Vec<String> {
        self.store
            .drain_notices(parent)
            .iter()
            .map(|n| super::format::wrap_reminder(&super::format::format_parent_notice(n)))
            .collect()
    }

    pub fn consume_completion(&self, id: &str) {
        self.store.consume_completion(id);
    }
}

fn result_merge(session: &str, at: usize) -> crate::session::lineage::Merge {
    crate::session::lineage::Merge {
        session: session.to_string(),
        events: at,
        time: crate::session::lineage::now_ms(),
        kind: crate::session::lineage::MergeKind::Result,
    }
}

fn send_ack(id: &str, urgent: bool, was_running: bool) -> String {
    match (urgent, was_running) {
        (true, true) => format!(
            "urgent message delivered to running subagent {id}; it joins the current turn at the next step"
        ),
        (true, false) => {
            format!("urgent message delivered to idle subagent {id}; the next turn is starting now")
        }
        (false, true) => format!(
            "queued message accepted for running subagent {id}; it reads it at its next step"
        ),
        (false, false) => {
            format!("queued message delivered to idle subagent {id}; the next turn is starting now")
        }
    }
}

impl Subagents {
    /// 用户在界面上接着跟一个已经收掉的子代理聊（会话关过、Dock 重启过、空闲太久被回收、
    /// 被停掉的都算）：**同一个 id** 从它的对话接着起一轮，原话就是这一轮的开头。
    ///
    /// - `parent`：启动它的那一页（得开着）；对话先从内存里拿，没有就读那一页落盘目录下的
    ///   `subagents/<id>/`。
    /// - 还活着（在跑 / 空闲）的不走这里，直接 [`Self::send_message`]。
    /// - workflow 派的不能复活（它属于那次 run，不是这个会话）；角色已经不在预设里的也不行。
    /// - 这一轮是用户开的：结果送进父信箱但不叫醒父级。
    pub fn revive(&self, parent: &Context, agent_id: &str, message: &str) -> Result<(), String> {
        let message = message.trim();
        if message.is_empty() {
            return Err("消息不能为空".into());
        }
        let sessions = parent
            .get::<Sessions>(SESSIONS)
            .ok_or("这一页没有会话服务")?;
        let parent_identity = sessions.identity().to_string();
        // 「同 id 没有活着的槽位」到「放回槽位」之间不让第二次复活插进来：两次都从盘上
        // 读到同一份、各自 spawn 一次，协调器不一定拦得住。
        let revive_lock = self.store.revive_lock.clone();
        let _one_at_a_time = revive_lock.lock().unwrap();
        // 内存里那份跟着换走的会话脱离了：不作数，从当前会话的落盘目录接（别的会话
        // 派的在这里就找不到）。还在收尾的先不动，等它收完。
        self.store.forget_detached(agent_id)?;
        let live = self.store.get(agent_id);
        if live
            .as_ref()
            .is_some_and(|s| s.life() != SubagentLife::Done)
        {
            return Err(format!("子代理 {agent_id} 还在，直接发消息就行"));
        }
        // 先看清是谁、能不能接着聊，再动内存里的槽位：以前先 `take_settled` 删了槽位才校验，
        // 被拒（workflow 派的、角色不在了）时子代理就从内存里消失了。
        let mut from_disk = None;
        let (subagent_type, workflow, team) = match &live {
            Some(slot) => {
                if slot.parent != parent_identity {
                    return Err(format!("子代理 {agent_id} 不是这个会话派的"));
                }
                (
                    slot.subagent_type.clone(),
                    matches!(slot.owner, SubagentOwner::Workflow { .. }),
                    slot.team.lock().unwrap().clone(),
                )
            }
            None => {
                let dir = sessions
                    .existing_session_dir()
                    .ok_or("这个会话没有落盘，找不到子代理的对话")?;
                let loaded = crate::session::persist::load_subagent(&dir, agent_id)
                    .ok_or_else(|| format!("这个会话没有子代理 {agent_id}"))?;
                let picked = (
                    loaded.0.subagent_type.clone(),
                    loaded.0.workflow,
                    loaded.0.team.clone(),
                );
                from_disk = Some(loaded);
                picked
            }
        };
        if workflow {
            return Err("workflow 派的子代理不能接着聊".into());
        }
        // `self` 分出来的分支不在名册上：用父会话此刻的请求头接着跑（对话从它自己的记录接上）。
        let is_self = subagent_type == super::types::SELF_AGENT;
        let has_role = is_self
            || parent
                .get::<crate::agent::presets::AgentPresets>(crate::names::AGENT_PRESETS)
                .is_some_and(|p| p.subagent(&subagent_type).is_some());
        if !has_role {
            return Err(format!(
                "角色「{subagent_type}」已经不在当前预设里，没法接着聊"
            ));
        }
        let (description, events, times, started_wall, tool_call_id, lineage, merges) =
            match from_disk {
                Some((meta, events, times)) => (
                    meta.description,
                    events,
                    times,
                    std::time::UNIX_EPOCH + std::time::Duration::from_millis(meta.started_ms),
                    meta.tool_call_id,
                    meta.lineage,
                    meta.merges,
                ),
                None => {
                    let s = self
                        .store
                        .take_settled(agent_id)
                        .ok_or_else(|| format!("子代理 {agent_id} 还在，直接发消息就行"))?;
                    (
                        s.description,
                        s.events,
                        s.times,
                        s.started_wall,
                        s.tool_call_id,
                        s.lineage,
                        s.merges,
                    )
                }
            };

        self.note_spawn_parent(agent_id, parent.clone());
        self.remember(
            agent_id,
            description.clone(),
            subagent_type.clone(),
            SubagentOwner::Task,
            &parent_identity,
            super::keep_alive_of(parent, &subagent_type),
        );
        self.store.restore_identity(
            agent_id,
            started_wall,
            tool_call_id,
            events,
            times,
            lineage,
            merges,
        );
        // 复活的组员回到原来那一组。
        if team.is_some() {
            self.store.set_team(agent_id, team);
        }
        self.store.set_user_turn(agent_id, true);

        let request = SubagentRequest {
            id: agent_id.to_string(),
            prompt: message.to_string(),
            description,
            subagent_type,
            parent_session_id: parent_identity,
            // 从内存槽位里接（上面刚放回去的那份对话）。
            resume_from: Some(agent_id.to_string()),
            runtime_overrides: SubagentRuntimeOverrides::default(),
            run_in_background: true,
            surface_completion: true,
            await_to_completion: false,
            owner: SubagentOwner::Task,
            cancel_token: tokio_util::sync::CancellationToken::new(),
            revive: true,
            fork: if is_self {
                let head = sessions
                    .fork_head()
                    .ok_or("这个会话还没有发出过请求，没法接着这个分支聊")?;
                Some(super::types::ForkSeed {
                    system: head.system,
                    tools: head.tools,
                    history: Vec::new(),
                    context: crate::session::lineage::Seed::Empty,
                    self_identity: true,
                })
            } else {
                None
            },
        };
        let backend = self.backend().clone();
        let store = self.store.clone();
        let id = agent_id.to_string();
        tokio::spawn(async move {
            // 起不来（通道断了、协调器拒了）就把这个槽位收掉并写明原因：以前只打一条日志，
            // 槽位一直挂着 running，界面上是个半活的子代理。
            let failure = match backend.spawn(request).await {
                Err(e) => Some(e.to_string()),
                // 协调器在孩子起跑前回绝（会话停了、准入关着……）：没跑过一轮、用时为 0。
                // 跑过一轮再失败的照常走子代理自己的收尾，不在这儿收。
                Ok(r) if !r.success && r.turns == 0 && r.duration_ms == 0 => {
                    Some(r.error.unwrap_or_else(|| "协调器没让它起跑".into()))
                }
                Ok(_) => None,
            };
            if let Some(why) = failure {
                tracing::error!(subagent_id = %id, "revive spawn failed: {why}");
                store.finish(&id, format!("接着聊没起来：{why}"), false);
            }
        });
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 同族工具用同一个参数名：`send_message` 与 `interrupt_agent` 都叫
    /// `agent_id`，否则模型照着前一颗的写法调后一颗就是一次参数错误。
    /// 旧名 `subagent_id` 继续收，`/resume` 回来的历史里已有的调用不至于失效。
    #[test]
    fn mailbox_tools_take_one_id_name() {
        for spec in [send_spec(), interrupt_spec()] {
            let params: serde_json::Value = serde_json::from_str(&spec.parameters_json).unwrap();
            assert!(
                params["required"]
                    .as_array()
                    .unwrap()
                    .contains(&serde_json::json!("agent_id")),
                "{}: {params}",
                spec.name
            );
            assert!(
                params["properties"].get("subagent_id").is_none(),
                "{params}"
            );
        }

        let new: InterruptInput = serde_json::from_str(r#"{"agent_id":"kid-1"}"#).unwrap();
        assert_eq!(new.agent_id, "kid-1");
        let old: InterruptInput = serde_json::from_str(r#"{"subagent_id":"kid-2"}"#).unwrap();
        assert_eq!(old.agent_id, "kid-2");
        let old: SendInput =
            serde_json::from_str(r#"{"subagent_id":"kid-3","message":"hi","priority":"urgent"}"#)
                .unwrap();
        assert_eq!(old.agent_id, "kid-3");
    }
}

#[cfg(test)]
mod team_tests {
    use super::super::store::{ChildStore, Inbound, TEAM_HOP_LIMIT};
    use super::super::types::SubagentOwner;
    use super::*;
    use dock_base::types::{agent_message_note, LogEvent};

    const PAGE: &str = "main#3";

    fn subagents() -> Subagents {
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        Subagents {
            backend: super::super::backend::ChannelBackend::for_session(tx, PAGE),
            store: ChildStore::new(),
            workflow_max_concurrent_agents: 1,
            spawn_parents: Default::default(),
        }
    }

    /// `PAGE` 派的一个孩子，跑完第一轮闲着；`team` 给了就分进那一组。
    fn idle_kid(sub: &Subagents, id: &str, team: Option<&str>) {
        sub.store
            .ensure_owned(id, "d".into(), "t".into(), SubagentOwner::Task, PAGE, false);
        sub.store.set_team(id, team.map(str::to_string));
        sub.store.park_idle(id, String::new(), false);
    }

    /// 同组：闲着的对方默认只收着不开轮；`wake` 才开轮，开轮的那条带着发件人。
    #[test]
    fn teammates_message_each_other_and_wake_only_on_request() {
        let sub = subagents();
        idle_kid(&sub, "a", Some("review"));
        idle_kid(&sub, "b", Some("review"));

        let ack = sub
            .send_between("a", "b", "先别动 store.rs", false)
            .unwrap();
        assert!(ack.contains("held"), "{ack}");
        assert!(sub.snapshot("b").unwrap().idle, "不叫醒就不开轮");

        let ack = sub
            .send_between("a", "b", "看一眼 runner.rs", true)
            .unwrap();
        assert!(ack.contains("starting now"), "{ack}");
        assert!(sub.snapshot("b").unwrap().running(), "wake 才开轮");
        assert_eq!(
            sub.store.take_queued("b"),
            Some(Inbound {
                from: Some("a".into()),
                text: "看一眼 runner.rs".into()
            })
        );
        // 开轮前收着的那条：在跑时下一步一并读到，写明是谁发的。
        let step = sub.drain_child_inbox("b");
        assert_eq!(step.len(), 1, "{step:?}");
        assert!(step[0].contains("Agent a sent a message:"), "{}", step[0]);
        assert!(step[0].contains("先别动 store.rs"), "{}", step[0]);
    }

    /// 只认显式的同一组：不分组的兄弟、别的组、别的页派的都照旧拒。父子两条边不受影响。
    #[test]
    fn only_the_same_team_under_the_same_parent_counts() {
        let sub = subagents();
        idle_kid(&sub, "a", Some("review"));
        idle_kid(&sub, "b", Some("review"));
        idle_kid(&sub, "loner", None);
        idle_kid(&sub, "other", Some("build"));
        sub.store.ensure_owned(
            "far",
            "d".into(),
            "t".into(),
            SubagentOwner::Task,
            "main",
            false,
        );
        sub.store.set_team("far", Some("review".into()));

        for target in ["loner", "other", "far"] {
            let err = sub.send_between("a", target, "hi", true).unwrap_err();
            assert!(err.contains("不是你的组员"), "{target}: {err}");
        }
        let err = sub.send_between("loner", "a", "hi", false).unwrap_err();
        assert!(err.contains("不是你的组员"), "{err}");

        assert!(sub.send_between(PAGE, "a", "接着做", false).is_ok());
        assert!(sub.send_between("b", PAGE, "做完了", false).is_ok());
    }

    /// 父级不插话时一组最多互发 [`TEAM_HOP_LIMIT`] 条；父级给组员发一句就重新计数。
    #[test]
    fn the_hop_budget_stops_ping_pong_until_the_parent_steps_in() {
        let sub = subagents();
        idle_kid(&sub, "a", Some("review"));
        idle_kid(&sub, "b", Some("review"));
        for n in 0..TEAM_HOP_LIMIT {
            let (from, to) = if n % 2 == 0 { ("a", "b") } else { ("b", "a") };
            sub.send_between(from, to, "再想想", false)
                .unwrap_or_else(|e| panic!("第 {n} 条：{e}"));
        }
        let err = sub.send_between("a", "b", "再想想", false).unwrap_err();
        assert!(err.contains("回报给 main#3"), "{err}");

        sub.send_between(PAGE, "a", "我看过了，继续", false)
            .unwrap();
        assert!(sub.send_between("a", "b", "继续", false).is_ok());
    }

    /// 组员发给预设声明的枢纽（每一跳一条的汇报）不占互发额度；枢纽发出去的照数——
    /// 来回停不下的圈里总有这一边。
    #[tokio::test]
    async fn reports_to_the_declared_hub_do_not_spend_the_hop_budget() {
        use crate::agent::collab::TeamDef;
        use crate::agent::presets::{AgentPreset, AgentPresets};
        let sub = subagents();
        for (id, role) in [("h", "观"), ("a", "甲")] {
            sub.store.ensure_owned(
                id,
                "d".into(),
                role.into(),
                SubagentOwner::Task,
                PAGE,
                false,
            );
            sub.store.set_team(id, Some("守望".into()));
            sub.store.park_idle(id, String::new(), false);
        }
        let mut preset = AgentPreset::new("warden");
        preset.teams = Some(vec![TeamDef {
            name: "守望".into(),
            members: vec!["观".into(), "甲".into()],
            hub: Some("观".into()),
            note: String::new(),
        }]);
        let page = cordis::Context::new().isolate(crate::names::AGENT_PRESETS);
        let _p = page
            .provide(crate::names::AGENT_PRESETS, AgentPresets::overlay(preset))
            .unwrap();
        for id in ["h", "a"] {
            sub.store.set_parent_page(id, page.clone());
        }
        for n in 0..TEAM_HOP_LIMIT * 2 {
            sub.send_between("a", "h", "这一跳没有发现", false)
                .unwrap_or_else(|e| panic!("第 {n} 条汇报：{e}"));
        }
        for n in 0..TEAM_HOP_LIMIT {
            sub.send_between("h", "a", "再看看", false)
                .unwrap_or_else(|e| panic!("枢纽第 {n} 条：{e}"));
        }
        let err = sub.send_between("h", "a", "再看看", false).unwrap_err();
        assert!(err.contains("回报给 main#3"), "{err}");
    }

    /// Stop 之后兄弟叫不醒闲着的组员、收着的话也清掉；用户开下一轮再放开。
    #[test]
    fn stop_closes_teammate_wakes_until_the_next_user_turn() {
        let sub = subagents();
        idle_kid(&sub, "a", Some("review"));
        idle_kid(&sub, "b", Some("review"));
        sub.send_between("a", "b", "收着", false).unwrap();

        sub.store.cancel_running_children_of(PAGE);
        assert!(sub.store.take_held("b").is_empty(), "Stop 清掉收着的话");
        let err = sub.send_between("a", "b", "起来干活", true).unwrap_err();
        assert!(err.contains("叫不醒"), "{err}");
        assert!(sub.snapshot("b").unwrap().idle);

        sub.store.reopen_team_wakes(Some(PAGE));
        assert!(sub.send_between("a", "b", "起来干活", true).is_ok());
    }

    /// 组员回报过也照样叫醒父级：组里互相等着时谁都不再找父级，不叫醒就静默挂住。
    #[test]
    fn a_teammates_turn_end_wakes_the_parent_even_after_a_report() {
        let sub = subagents();
        idle_kid(&sub, "a", Some("review"));
        idle_kid(&sub, "solo", None);
        for (id, wakes) in [("a", true), ("solo", false)] {
            sub.store.mark_running(id);
            sub.store.push_report(id, "结论");
            sub.store.drain_notices(PAGE);
            sub.store.push_turn_end(id, None, false);
            assert_eq!(sub.store.has_parent_notices(PAGE), wakes, "{id}");
            sub.store.drain_notices(PAGE);
        }
    }

    /// 每条组员互发都在派它们的那一页记一条只给人看的通知。
    #[tokio::test]
    async fn each_teammate_message_is_noted_on_the_parent_page() {
        let sub = subagents();
        idle_kid(&sub, "a", Some("review"));
        idle_kid(&sub, "b", Some("review"));
        let page = cordis::Context::new().isolate(crate::names::SESSIONS);
        let _s = page
            .provide(crate::names::SESSIONS, Sessions::tab(page.clone(), 3))
            .unwrap();
        sub.store.set_parent_page("b", page.clone());

        sub.send_between("a", "b", "你查 runner，我查 store", false)
            .unwrap();
        let events = page.get::<Sessions>(SESSIONS).unwrap().events();
        let notes: Vec<_> = events.iter().filter_map(agent_message_note).collect();
        assert_eq!(notes.len(), 1, "{events:?}");
        assert_eq!(
            (
                notes[0].from.as_str(),
                notes[0].to.as_str(),
                notes[0].text.as_str()
            ),
            ("a", "b", "你查 runner，我查 store")
        );
        let model = page.get::<Sessions>(SESSIONS).unwrap().model_history();
        assert!(
            !model.iter().any(|e| matches!(e, LogEvent::Notice { .. })),
            "父级的模型看不到组员互发"
        );
    }

    /// 收件人刚派出来、runner 还没给它挂上父页时，组员已经发话了：通知照样记在
    /// 父页上（两边同一个父级，从发件人那边找得到）。
    #[tokio::test]
    async fn a_message_to_a_just_spawned_teammate_is_still_noted() {
        let sub = subagents();
        idle_kid(&sub, "a", Some("review"));
        idle_kid(&sub, "b", Some("review"));
        let page = cordis::Context::new().isolate(crate::names::SESSIONS);
        let _s = page
            .provide(crate::names::SESSIONS, Sessions::tab(page.clone(), 3))
            .unwrap();
        sub.store.set_parent_page("a", page.clone());

        sub.send_between("a", "b", "先别动 store", false).unwrap();
        let events = page.get::<Sessions>(SESSIONS).unwrap().events();
        let notes: Vec<_> = events.iter().filter_map(agent_message_note).collect();
        assert_eq!(notes.len(), 1, "{events:?}");
        assert_eq!(notes[0].text, "先别动 store");
    }

    /// 组员的 `list_agents` 列出同组还能续的兄弟。
    #[test]
    fn a_teammate_lists_its_team() {
        let sub = subagents();
        idle_kid(&sub, "a", Some("review"));
        idle_kid(&sub, "b", Some("review"));
        idle_kid(&sub, "loner", None);
        let listed = sub.list_agents_of("a");
        assert!(listed.contains("teammates (team review)"), "{listed}");
        assert!(listed.contains("b [idle]"), "{listed}");
        assert!(!listed.contains("loner"), "{listed}");
        assert_eq!(sub.list_agents_of("loner"), NO_SUBAGENTS);
    }
}
