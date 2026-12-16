//! Dock `ChildRunner`: Grok coordinator seam; child body is isolate
//! `"sessions"`+`"turn"`+`"agentPresets"` + [`GrokStep`].

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use cordis::Context;
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

use crate::agent::capability::CapabilityMode;
use crate::agent::presets::{AgentPreset, AgentPresets, SubagentDef};
use crate::agent::runtime::{GrokStep, LoopHandle};
use crate::agent::turn::TurnControl;
use crate::names::{AGENT_PRESETS, CAPABILITY, MODEL_OVERRIDE, SESSIONS, TURN};
use crate::session::log::Sessions;
use dock_base::types::TurnOutcome;

use super::coordinator::{
    ChildCompletion, ChildControl, ChildRunOutput, ChildRunRequest, ChildRunner, SendBoxFuture,
    StartedChild,
};
use super::store::{ChildStore, Inbound};
use super::types::{SubagentResult, SubagentValidateTypeOutcome};
use super::{current_depth, DEPTH};

/// Session id carried by every child spawn (see [`crate::session::log::ROOT_IDENTITY`]).
pub(super) const PARENT_SESSION_ID: &str = crate::session::log::ROOT_IDENTITY;

pub(super) struct DockChildControl {
    turn: Arc<TurnControl>,
    cancelled: Arc<AtomicBool>,
    token: CancellationToken,
}

impl ChildControl for DockChildControl {
    fn cancel(&self) {
        self.cancelled.store(true, Ordering::Relaxed);
        self.turn.cancel();
        self.token.cancel();
    }
}

/// Page context captured when `task` is called, keyed by the child id.
///
/// The runner itself is built on the root ctx (one coordinator). The child
/// has to be isolated from the calling page, or `goal` / `todos`
/// — not re-isolated for subagents — resolve to page 1.
#[derive(Clone, Default)]
pub(super) struct SpawnParents(Arc<Mutex<HashMap<String, Context>>>);

impl SpawnParents {
    pub(super) fn note(&self, id: &str, parent: Context) {
        self.0.lock().unwrap().insert(id.to_string(), parent);
    }

    fn take(&self, id: &str) -> Option<Context> {
        self.0.lock().unwrap().remove(id)
    }
}

pub(super) struct DockChildRunner {
    pub ctx: Context,
    pub store: ChildStore,
    pub spawn_parents: SpawnParents,
}

impl ChildRunner for DockChildRunner {
    type Control = DockChildControl;
    type RunFuture = SendBoxFuture<ChildRunOutput>;
    type ValidateFuture = SendBoxFuture<SubagentValidateTypeOutcome>;

    fn run(&self, run: ChildRunRequest<Self::Control>) -> Self::RunFuture {
        let parent = self.parent_for(&run.request.id);
        let store = self.store.clone();
        Box::pin(async move { run_dock_child(parent, store, run).await })
    }

    fn validate_type(
        &self,
        subagent_type: String,
        _parent_session_id: String,
        caller_ctx: cordis::Context,
    ) -> Self::ValidateFuture {
        // 角色表跟着发起调用的那一页走（预设按页）。**用请求里带来的那个 ctx**：
        // 协调器跑在自己的 task 里，task-local 的执行 ctx 到不了这里，退回根就会
        // 拿根那份名册（默认预设）去校验 —— 页面上的角色会被说成不认识。
        Box::pin(async move { validate_roster(&caller_ctx, &subagent_type) })
    }

    fn on_completed(&self, completion: ChildCompletion) {
        if let Some(s) = self.store.snapshot(&completion.request.id) {
            if !s.done {
                // `run()` returns after the first turn; drive_child still owns
                // the slot and has already parked / continued.
                return;
            }
        }
        self.store
            .set_output(&completion.request.id, completion.result.output.to_string());
    }
}

impl DockChildRunner {
    /// Calling page when `task` noted one; otherwise the root ctx this runner
    /// was built with (tests and spawns that have no executing page).
    fn parent_for(&self, child_id: &str) -> Context {
        self.spawn_parents
            .take(child_id)
            .unwrap_or_else(|| self.ctx.clone())
    }
}

fn validate_roster(ctx: &Context, subagent_type: &str) -> SubagentValidateTypeOutcome {
    let Some(presets) = ctx.get::<AgentPresets>(AGENT_PRESETS) else {
        return SubagentValidateTypeOutcome::Unknown {
            available: Vec::new(),
        };
    };
    let roster = presets.current_roster();
    if roster.contains_key(subagent_type) {
        SubagentValidateTypeOutcome::Ok
    } else {
        SubagentValidateTypeOutcome::Unknown {
            available: roster.keys().cloned().collect(),
        }
    }
}

pub(super) fn child_prompt(subagent_type: &str, description: &str, prompt: &str) -> String {
    format!("[{subagent_type}] {description}\n\n{prompt}")
}

/// fork 出生的子代理收到的第一条消息：说明它是分出来的分支、上下文是什么，再接任务。
pub(super) fn fork_prompt(
    seed: &super::types::ForkSeed,
    description: &str,
    prompt: &str,
) -> String {
    use crate::session::lineage::Seed;
    let note = match (seed.self_identity, seed.context) {
        (true, Seed::Fork) => "You are a branch forked from the main session: everything above is the main conversation so far. Do only the task below, then hand back your result.",
        (true, Seed::Empty) => "You are a branch of the main session, started blank: you do not see the main conversation. Do only the task below, then hand back your result.",
        (false, _) => "You are a branch forked from the main session, working under the role described in the reminder just above. Everything before it is the main conversation so far. Do only the task below, then hand back your result.",
    };
    format!("[fork] {description}\n\n{note}\n\n{prompt}")
}

/// 预设叠加（docs/SUBAGENT-FORK.md 2.1）：角色的人设与可用工具，追加在历史后面。
pub(super) fn overlay_reminder(typ: &str, preset: &AgentPreset) -> String {
    crate::agent::presets::overlay_text(
        &format!(
            "Role overlay: from here on you work as the {typ} role ({}).",
            preset.name
        ),
        preset,
    )
}

/// 角色跑起来用的那份预设：角色文件 + 从所属预设继承的按需名单与范围（技能 / MCP /
/// 插件 / hooks / 分组 / 共享状态）。派活和预览走同一份。
pub(super) fn role_preset(
    def: &SubagentDef,
    typ: &str,
    parent_presets: Option<&AgentPresets>,
) -> AgentPreset {
    let mut preset = def.to_preset(typ);
    let parent_preset = parent_presets.map(|p| p.current());
    // 角色没写按需名单就继承所属预设的。
    if preset.on_demand_tools.is_none() {
        preset.on_demand_tools = parent_preset
            .as_ref()
            .and_then(|p| p.on_demand_tools.clone());
    }
    // 角色文件不写这几项，跟着所属预设走。
    if let Some(parent) = &parent_preset {
        preset.inherit_scope(parent);
    }
    preset
}

/// 角色自己那一档：只读角色就是只读，否则按工具集算最窄一档（不写工具集 = 全部）。
pub(super) fn role_ceiling(preset: &AgentPreset) -> CapabilityMode {
    if preset.read_only {
        CapabilityMode::ReadOnly
    } else {
        preset.tools.as_ref().map_or(CapabilityMode::All, |tools| {
            CapabilityMode::covering(tools.iter().map(String::as_str))
        })
    }
}

/// 问策略、照决定隔离（或只追加提醒）。建不出工作树不拦着它起：留在共用工作区，提醒里说清楚。
#[allow(clippy::too_many_arguments)]
fn isolate_child(
    parent: &Context,
    store: &ChildStore,
    id: &str,
    sessions: &Sessions,
    typ: &str,
    self_identity: bool,
    fork: &Option<super::types::ForkSeed>,
    preset: &AgentPreset,
) {
    use crate::session::spawn_plan::{self, SpawnKind, SpawnPlan};
    let space = crate::session::cwd::session_space(parent);
    let cwd = crate::session::cwd::session_cwd(parent);
    let git = spawn_plan::in_git_repo(&space.root);
    let decided = spawn_plan::plan(
        parent,
        SpawnPlan {
            kind: SpawnKind::Subagent,
            parent: parent
                .get::<Sessions>(SESSIONS)
                .map(|s| s.live_session_id())
                .unwrap_or_default(),
            identity: id.to_string(),
            agent: if self_identity {
                "self".into()
            } else {
                typ.to_string()
            },
            context: fork
                .as_ref()
                .map_or(crate::session::lineage::Seed::Empty, |f| f.context),
            read_only: preset.read_only,
            cwd: cwd.clone(),
            git,
            isolate: false,
            reminder: None,
        },
    );
    let mut notes = Vec::new();
    if decided.isolate && git {
        match spawn_plan::isolate(&space, &cwd, id) {
            Ok(done) => {
                sessions.pin_space(done.iso.space.clone());
                sessions.pin_workspace_cwd(done.cwd.clone());
                store.set_isolated(id, done.iso);
                notes.push(done.reminder);
            }
            Err(e) => {
                tracing::warn!(target: "dock::task", agent = %id, "隔离工作树没建出来：{e}");
                notes.push(format!(
                    "Workspace: an isolated worktree could not be created ({e}); you share the parent's working directory {}. Other agents may edit the same files.",
                    cwd.display()
                ));
            }
        }
    }
    notes.extend(decided.reminder.filter(|r| !r.trim().is_empty()));
    if !notes.is_empty() {
        sessions.append(dock_base::types::LogEvent::SystemReminder(
            notes.join("\n\n"),
        ));
    }
}

/// 孩子在自己隔离的 ctx 上 provide 的那几份服务（会话、turn、预设、能力档位、模型覆写）。
///
/// 跟着孩子的整个生命走：交给 [`drive_child`] 那个任务，它退出（孩子真正结束：停掉、收掉、
/// 闲置超时）时 drop，这时才注销；起不来提前返回时在 [`run_dock_child`] 里就 drop 了。
/// 不在 [`ChildStore::dispose`] 里注销：那里可能是别处发起的停止，孩子的循环还在收尾，
/// 半路服务没了它会报「找不到会话」而不是「已取消」。
///
/// `Disposable` 丢掉不会注销，`provide` 的清理又是异步的（`dispose_sync` 会跳过），
/// 所以 drop 时起一个任务 `dispose().await`。不这样的话每个跑完的子代理都在运行时的服务表
/// 里留着一份（连带装着整段历史的 Sessions），直到整棵树卸下。
#[derive(Default)]
struct ChildServices(Vec<cordis::Disposable>);

impl ChildServices {
    fn push(&mut self, d: cordis::Disposable) {
        self.0.push(d);
    }
}

impl Drop for ChildServices {
    fn drop(&mut self) {
        let held = std::mem::take(&mut self.0);
        if held.is_empty() {
            return;
        }
        // 后 provide 的先撤。不在 tokio 里（进程正在退出）就算了：整棵树也在卸。
        if let Ok(rt) = tokio::runtime::Handle::try_current() {
            rt.spawn(async move {
                for d in held.into_iter().rev() {
                    let _ = d.dispose().await;
                }
            });
        }
    }
}

async fn run_dock_child(
    parent: Context,
    store: ChildStore,
    run: ChildRunRequest<DockChildControl>,
) -> ChildRunOutput {
    let wall = Instant::now();
    let id = run.request.id.clone();
    let typ = run.request.subagent_type.clone();
    let desc = run.request.description.clone();
    // 槽位先建：角色不认识时也要留下槽位与快照，`resume_from` 才有东西可读。
    // 回报指令要写**记在册上的**父级（发起调用的那一页，如 `main#2`）：请求上的
    // `parent_session_id` 被后端统一绑成了 `main`，照它写的话分页的孩子回话会被
    // `send_message` 以「不是启动你的代理」挡回去。
    let parent_id = store
        .ensure_owned(
            &id,
            desc.clone(),
            typ.clone(),
            run.request.owner.clone(),
            &run.request.parent_session_id,
            false,
        )
        .parent
        .clone();
    // 角色表按页取（预设按页）：常驻标记也在那儿，回收时才知道该不该跳过。
    let parent_presets = parent.get::<AgentPresets>(AGENT_PRESETS);
    // `current()` 而不是 `subagent()`：后者每次都 resync()（重读用户层与项目层、
    // 重解析全部 YAML），孩子起跑这条热路径上没必要。
    // fork 出生（docs/SUBAGENT-FORK.md 第 2 节）：`self` 不在名册上，用父会话自己的预设。
    let fork = run.request.fork.clone();
    let self_identity = fork.as_ref().is_some_and(|f| f.self_identity);
    let def = if self_identity {
        Some(None)
    } else {
        parent_presets
            .as_ref()
            .and_then(|p| p.current().agents.get(&typ).cloned())
            .map(Some)
    };
    let Some(def) = def else {
        return failed(
            &id,
            &store,
            wall,
            format!("unknown subagent type {typ}"),
            false,
        );
    };

    let resume = run
        .request
        .resume_from
        .as_deref()
        .map(|src| store.events(src))
        .unwrap_or_default();
    // 复活是用户在界面上接着聊：原话就是这一轮的开头，不再加 `[type] 描述`。
    let mut prompt = if run.request.revive {
        run.request.prompt.clone()
    } else {
        match &fork {
            Some(seed) => fork_prompt(seed, &desc, &run.request.prompt),
            None => child_prompt(&typ, &desc, &run.request.prompt),
        }
    };

    let mut child = parent
        .isolate("sessions")
        .isolate("turn")
        .isolate("agentPresets");
    // 这两项要**先隔离再 provide**：没隔离的名字 provide 进的是共用注册表，
    // 第二个同样收窄的孩子会撞上「service 已注册」直接起不来——一次
    // `parallel(jobs)` 起四个 read-only researcher 就是四个全挂。
    //
    // 只在真要收窄时隔离：不隔离才继承得到父会话那一份（虽然 `MAX_SUBAGENT_DEPTH`
    // 目前不允许孙子，但别让这条依赖埋在这里）。
    // 组员也挂一档，得有一份它自己的可改：角色解析出来后收到它自己那一档，兄弟叫醒它
    // 的那一轮再临时收窄。
    let in_team = store.team_of(&id).is_some();
    let cap_mode = run
        .request
        .runtime_overrides
        .capability_mode
        .or(in_team.then_some(CapabilityMode::All));
    if cap_mode.is_some() {
        child = child.isolate(CAPABILITY);
    }
    if !run.request.runtime_overrides.llm.is_empty() {
        child = child.isolate(MODEL_OVERRIDE);
    }
    let child = child;
    let sessions = Sessions::isolated_as(child.clone(), id.clone());
    if let Some(page) = parent.get::<Sessions>(SESSIONS).and_then(|s| s.ui_page()) {
        sessions.pin_page_home(page);
    }
    // 子代理在父会话的工作区和工作目录里干活（限制模式的可写根也是父会话的工作区）；
    // 父会话没钉就一起跟随进程 cwd。
    if let Some(parent) = parent.get::<Sessions>(SESSIONS) {
        if let Some(space) = parent.pinned_space() {
            sessions.pin_space(space);
        }
        if let Some(cwd) = parent.workspace_cwd() {
            sessions.pin_workspace_cwd(cwd);
        }
    }
    if !resume.is_empty() {
        // 复活接着聊：带上原来的时刻，回看历史时不会全变成「现在」。
        let times = run
            .request
            .resume_from
            .as_deref()
            .map(|src| store.event_times(src))
            .unwrap_or_default();
        sessions.seed_with_times(resume, times);
    }
    // 落盘到父会话目录下（`subagents/<id>/`）：关掉会话、重启 Dock 后还能看。父会话
    // 不落盘（侧边聊天的旁问页、测试）就只在内存里。
    if let Some(dir) = parent
        .get::<Sessions>(SESSIONS)
        .and_then(|s| s.disk_session_dir())
        .map(|d| crate::session::persist::subagent_dir(&d, &id))
    {
        store.set_transcript_dir(&id, dir.clone());
        sessions.attach_child_dir(dir);
    }
    // 来源（docs/SUBAGENT-FORK.md 第 4 节）：从父会话此刻派出、空白起步、用的是 `typ` 这个角色。
    // 只记第一次：同一个 id 复活接着聊不算新生。
    if let Some(ps) = parent.get::<Sessions>(SESSIONS) {
        let pid = ps.live_session_id();
        if !pid.is_empty() {
            use crate::session::lineage::{now_ms, ForkPoint, Lineage, Origin, Seed};
            let events = ps.events();
            let turns = events
                .iter()
                .filter(|e| matches!(e, dock_base::types::LogEvent::User(_)))
                .count();
            store.set_lineage_once(
                &id,
                Lineage {
                    root: Lineage::root_of(&pid, ps.lineage().as_ref()),
                    parent: pid,
                    at: ForkPoint {
                        events: events.len(),
                        turn: turns.checked_sub(1),
                    },
                    context: fork.as_ref().map_or(Seed::Empty, |f| f.context),
                    agent: if self_identity {
                        "self".into()
                    } else {
                        typ.clone()
                    },
                    by: if run.request.owner.is_workflow() {
                        Origin::Workflow
                    } else {
                        Origin::Model
                    },
                    task: None,
                    time: now_ms(),
                    from: None,
                    promoted: None,
                    base: None,
                },
            );
        }
    }
    let mut hold = ChildServices::default();
    match child.provide(SESSIONS, sessions.clone()) {
        Ok(d) => hold.push(d),
        Err(e) => {
            return failed(&id, &store, wall, format!("child sessions: {e}"), false);
        }
    }
    match child.provide(TURN, TurnControl::new()) {
        Ok(d) => hold.push(d),
        Err(e) => {
            return failed(&id, &store, wall, format!("child turn: {e}"), false);
        }
    }
    // 能力档位只在收窄时才挂：没挂等于不设限，主会话永远没有这一项。
    // 组员这里先挂一份，等角色解析出来再收到它自己那一档（见下面 `set_cap_base`）。
    if let Some(mode) = cap_mode {
        match child.provide(CAPABILITY, mode) {
            Ok(d) => hold.push(d),
            Err(e) => {
                return failed(&id, &store, wall, format!("child capability: {e}"), false);
            }
        }
    }
    // 采样覆写同理：没点名就一项都不挂，采样照 `"settings"` 走。
    if !run.request.runtime_overrides.llm.is_empty() {
        let over = run.request.runtime_overrides.llm.clone();
        match child.provide(MODEL_OVERRIDE, over) {
            Ok(d) => hold.push(d),
            Err(e) => {
                return failed(
                    &id,
                    &store,
                    wall,
                    format!("child model override: {e}"),
                    false,
                );
            }
        }
    }
    // 它实际在用的模型与推理强度：采样覆写（workflow 的 `agent(model:)`）优先，
    // 否则跟父会话走（见 `llm/http` 里选模型的那段）。
    let over = child.get::<crate::host::settings::ModelOverride>(MODEL_OVERRIDE);
    let settings = child.get::<crate::host::settings::AppSettings>(crate::names::SETTINGS);
    let model = over.as_ref().and_then(|o| o.model.clone()).or_else(|| {
        settings
            .as_ref()
            .map(|s| s.model())
            .filter(|m| !m.is_empty())
    });
    let effort = over
        .as_ref()
        .and_then(|o| o.effort.clone())
        .or_else(|| {
            settings
                .as_ref()
                .map(|s| s.effort())
                .filter(|e| !e.is_empty())
        })
        .or_else(|| {
            // 最后回退到模型自己的默认强度 —— 跟采样时选强度的那段同一个顺序
            // （`llm/http` 的 `WireParams::resolve`），不然这里报的是「没设」，
            // 而它实际用的是模型默认那一档。
            model
                .as_deref()
                .and_then(dock_base::config::lookup_model)
                .map(|c| c.default_effort())
                .filter(|e| !e.is_empty())
        });
    store.set_model(&id, model, effort);

    // `self`：父会话这一页的预设原样；角色：角色文件 + 继承（fork 时它叠加在父会话的请求头上，
    // 工具 schema 照抄父会话，能不能调由这份预设在执行时卡，见 `Tools::outside_allowlist`）。
    let preset = match (&def, parent_presets.as_deref()) {
        (Some(def), presets) => role_preset(def, &typ, presets),
        (None, Some(presets)) => presets.current(),
        (None, None) => {
            return failed(&id, &store, wall, "fork self: 父会话没有预设".into(), false);
        }
    };
    if let Some(seed) = &fork {
        sessions.set_fixed_head(seed.system.clone(), seed.tools.clone());
        sessions.lock_prefix();
        // 窗口跟父会话的走：fork 带着父会话的整段对话，第一步之前就要能判断该不该压缩
        // （P4：不在分出前替它压，到了门槛它自己压，见 `Compact::maybe_auto`）。
        if let Some(window) = parent
            .get::<Sessions>(SESSIONS)
            .map(|s| s.usage().window)
            .filter(|w| *w > 0)
        {
            sessions.set_window(window);
        }
        // 复活接着聊的（`revive`）对话从它自己的记录接上，不再抄父会话的。
        if !seed.history.is_empty() && !run.request.revive && run.request.resume_from.is_none() {
            sessions.seed_with_times(seed.history.clone(), Vec::new());
        }
        // 角色叠加：人设、规则、可用工具写在历史后面，不动前缀。
        if !seed.self_identity {
            sessions.append(dock_base::types::LogEvent::SystemReminder(
                overlay_reminder(&typ, &preset),
            ));
        }
    }
    // 到点提醒的间隔跟派它的那一页的预设走（P4）。
    if let Some(presets) = parent_presets.as_deref() {
        store.set_checkin(&id, presets.current().subagent_policy().checkin());
    }
    // 工作区（docs/SUBAGENT-FORK.md 7.4）：问 `session/spawn` 策略要不要隔离、给什么提醒。
    // 复活接着聊的沿用原来那棵（还在槽位上），不再新建。
    if !run.request.revive && run.request.resume_from.is_none() && store.isolated(&id).is_none() {
        isolate_child(
            &parent,
            &store,
            &id,
            &sessions,
            &typ,
            self_identity,
            &fork,
            &preset,
        );
    }
    // 它能做到哪一档：只读角色就是只读，否则按工具集算，再压上这次委派的收窄。它叫醒
    // 组员时，组员那一轮不会超过这一档。
    let role_ceiling = role_ceiling(&preset);
    let ceiling = run
        .request
        .runtime_overrides
        .capability_mode
        .map_or(role_ceiling, |m| m.intersect(role_ceiling));
    store.set_ceiling(&id, ceiling);
    // 组员平时就跑在自己这一档：角色档压在前面挂的那一档上（没收窄时那是 `All`）。
    // 组员叫醒它的那一轮再拿这一档和发件人的上限求交（`turn_capability`），不然只读
    // 角色被能写的兄弟叫醒，就跑在对方的档位上——MCP / 动态包绕过角色允许名单，只有
    // 档位挡得住。设不上就不起这个孩子。
    if in_team {
        if let Err(e) = child.set(CAPABILITY, ceiling) {
            return failed(&id, &store, wall, format!("child capability: {e}"), false);
        }
        store.set_cap_base(&id, ceiling);
    }
    store.set_parent_page(&id, parent.clone());
    // 工具表的排序依据从父会话继承：子代理那张表要和主会话那张共用同一个分组，
    // 才会是它的真前缀，公共头（system + tools）才有得命中。
    let order = parent_presets
        .as_ref()
        .map(|p| p.universal_tools())
        .unwrap_or_default();
    match child.provide(
        AGENT_PRESETS,
        AgentPresets::overlay_with_order(preset, order),
    ) {
        Ok(d) => hold.push(d),
        Err(e) => {
            return failed(&id, &store, wall, format!("child agentPresets: {e}"), false);
        }
    }
    // 「做完要回报」写进初始任务，不进人设或工具描述：那两处排在请求头里，
    // 子代理专属的一段会让它的头和父级分叉。角色拿不到 `send_message` 就不写，
    // 别让它去调一颗看不见的工具。复活接着聊的不再写：对话里第一条任务已经带着。
    if !run.request.revive
        && child
            .get::<AgentPresets>(AGENT_PRESETS)
            .is_some_and(|p| p.allows(super::control::SEND_TOOL_NAME))
    {
        super::format::append_reply_instruction(&mut prompt, &parent_id);
    }
    let Some(turn) = child.get::<TurnControl>(TURN) else {
        return failed(&id, &store, wall, "child turn missing".into(), false);
    };
    store.set_turn(&id, turn.clone());
    store.set_sessions(&id, sessions.clone());

    let cancelled = Arc::new(AtomicBool::new(false));
    let promoted = run
        .reporter
        .started(StartedChild {
            child_session_id: id.clone(),
            control: DockChildControl {
                turn: turn.clone(),
                cancelled: cancelled.clone(),
                token: run.cancellation.clone(),
            },
        })
        .await;
    if !promoted {
        turn.cancel();
        return failed(&id, &store, wall, "cancelled before start".into(), true);
    }

    let (first_tx, first_rx) = oneshot::channel();
    let store_w = store.clone();
    let child_w = child.clone();
    let id_w = id.clone();
    let parent_w = parent.clone();
    let coord_cancel = run.cancellation.clone();
    let surface_completion = run.request.surface_completion;
    tokio::spawn(async move {
        // 孩子提供的服务跟着这个任务走：drive_child 退出（孩子真正结束）才注销。
        let _services = hold;
        drive_child(
            parent_w,
            child_w,
            store_w,
            id_w,
            prompt,
            cancelled,
            coord_cancel,
            surface_completion,
            first_tx,
        )
        .await;
    });

    match first_rx.await {
        Ok(out) => out,
        Err(_) => failed(&id, &store, wall, "child worker dropped".into(), false),
    }
}

#[allow(clippy::too_many_arguments)] // 绘制 / 布局 / 注册参数天然多，抽结构体只是把参数搬个家，留给需要时再拆
async fn drive_child(
    parent: Context,
    child: Context,
    store: ChildStore,
    id: String,
    mut prompt: String,
    cancelled: Arc<AtomicBool>,
    coord_cancel: CancellationToken,
    // `SubagentRequest::surface_completion`：false 时回合结束通知不入父信箱。
    surface_completion: bool,
    first_tx: oneshot::Sender<ChildRunOutput>,
) {
    let wall = Instant::now();
    let handle = LoopHandle::new(child.clone(), Arc::new(GrokStep));
    let mut first_tx = Some(first_tx);
    // Child usage already billed to the parent.
    let mut folded = dock_base::usage::UsageLedger::default();
    // 开这一轮的组员（它发来的话叫醒了这个孩子）；父级 / 用户开的是 `None`。
    let mut opener: Option<String> = None;

    loop {
        if store
            .get(&id)
            .is_some_and(|s| s.dispose.load(Ordering::Relaxed))
            || (first_tx.is_some() && coord_cancel.is_cancelled())
        {
            let out = failed(&id, &store, wall, "cancelled".into(), true);
            if let Some(tx) = first_tx.take() {
                let _ = tx.send(out);
            }
            store.dispose(&id, "cancelled".into(), true);
            return;
        }

        if let Some(turn) = child.get::<TurnControl>(TURN) {
            turn.reset();
        }
        store.reset_reported(&id);
        store.mark_running(&id);
        // 闲着时收着的组员消息排在这一轮开头。
        let held = store.take_held(&id);
        if !held.is_empty() {
            prompt = format!(
                "{}\n\n{prompt}",
                held.iter()
                    .map(inbound_text)
                    .collect::<Vec<_>>()
                    .join("\n\n")
            );
        }
        // 组员叫醒的这一轮按两边的交集跑：只读的叫不动能写的去写。收窄不上就不跑这一轮
        // （宁可这一轮失败，也不带着原来的档位去跑组员要它做的事）。
        let clamp_failed = turn_capability(&store, &id, opener.as_deref())
            .and_then(|mode| child.set(CAPABILITY, mode).err())
            .map(|e| format!("这一轮的能力档位没设上：{e}"));

        let outcome = if let Some(e) = clamp_failed {
            Err(e)
        } else if first_tx.is_some() {
            tokio::select! {
                _ = coord_cancel.cancelled() => Err("cancelled".into()),
                out = DEPTH.scope(current_depth() + 1, handle.run(prompt.clone())) => match out {
                    Ok(TurnOutcome::Text(t)) => Ok(t),
                    Err(e) => Err(format!("{e}")),
                },
            }
        } else {
            match DEPTH
                .scope(current_depth() + 1, handle.run(prompt.clone()))
                .await
            {
                Ok(TurnOutcome::Text(t)) => Ok(t),
                Err(e) => Err(format!("{e}")),
            }
        };
        if let Some(s) = child.get::<Sessions>(SESSIONS) {
            store.set_events(&id, s.events());
        }
        // 这一轮的临时收窄到此为止。
        // 还原不上就停在收窄档：只会更严，不会越权；记一笔，下一轮开头
        // `turn_capability` 会再设一次，那次也设不上就不跑。
        if opener.take().is_some() {
            if let Some(base) = store.cap_base(&id) {
                if let Err(e) = child.set(CAPABILITY, base) {
                    tracing::warn!(target: "dock::task", agent = %id, "能力档位还原失败：{e}");
                }
            }
        }
        // 一轮跑完算一次这个孩子的上下文占用：跟主会话同一套算法，锚点取它自己的
        // 会话，所以读不到父会话的用量。压缩也发生在一轮里，这一算就是压缩后的数。
        let base = crate::prompt::context_usage::base_of(&child);
        store.set_context_base(&id, base);
        let sessions = child.get::<Sessions>(SESSIONS);
        store.set_context(
            &id,
            crate::prompt::context_usage::usage_from(&base, sessions.as_deref()),
        );
        if let (Some(child_s), Some(parent_s)) = (
            child.get::<Sessions>(SESSIONS),
            parent.get::<Sessions>(SESSIONS),
        ) {
            // The child keeps one cumulative ledger across turns, so fold only
            // what this turn added — re-folding the total would bill the parent
            // once per turn.
            let child_ledger = child_s.ledger();
            let mut delta = child_ledger.delta_since(&folded);
            if cancelled.load(Ordering::Relaxed) && delta.totals.model_calls > 0 {
                delta.mark_incomplete();
            }
            parent_s.fold_subagent_ledger(&delta);
            folded = child_ledger;
        }

        let slot = store.get(&id);
        let dispose = slot
            .as_ref()
            .is_some_and(|s| s.dispose.load(Ordering::Relaxed))
            || (first_tx.is_some() && coord_cancel.is_cancelled());
        let interrupt = slot
            .as_ref()
            .is_some_and(|s| s.interrupt.swap(false, Ordering::Relaxed));

        if dispose {
            let msg = match &outcome {
                Ok(t) => t.clone(),
                Err(e) => e.clone(),
            };
            let out = failed(&id, &store, wall, msg.clone(), true);
            if let Some(tx) = first_tx.take() {
                let _ = tx.send(out);
            }
            store.dispose(&id, msg, true);
            return;
        }

        let duration_ms = wall.elapsed().as_millis() as u64;
        let was_cancelled = cancelled.load(Ordering::Relaxed)
            || interrupt
            || matches!(&outcome, Err(e) if e.contains("cancel"));
        // 模型请求出错不是 `Err`（错误在最后一次采样里，循环照常收尾），照主会话
        // `end_turn` 的规矩也算失败——交给父级的结果和回合结束通知也一样，不然父级
        // 拿到的是「完成」、正文为空。
        let sample_error = child
            .get::<Sessions>(SESSIONS)
            .and_then(|s| s.last_sample_error());
        let (success, output) = match (&outcome, &sample_error) {
            (Err(e), _) | (Ok(_), Some(e)) => (false, format!("failed: {e}")),
            (Ok(text), None) => (true, text.clone()),
        };
        // 隔离在工作树里的：把这一轮的改动提交进它的分支，报告交给父会话（结果和回合结束通知都带上）。
        let output = match store.isolated(&id).and_then(|iso| {
            crate::session::spawn_plan::report(&iso, &format!("dock: {id} 这一轮的改动"))
        }) {
            Some(note) => format!("{output}\n\n{note}"),
            None => output,
        };
        store.set_failed(&id, !was_cancelled && !success);
        // One parent notice per finished turn. The child's text rides it when
        // it did not message its parent; a caller that already has the result
        // (foreground spawn) drops the notice again.
        let reported = store
            .get(&id)
            .is_some_and(|s| s.reported_this_turn.load(Ordering::Relaxed));
        // `surface_completion: false` 的孩子（workflow 的子代理、以后的 harness
        // 内部子代理）根本不该在父信箱里露面：run 还没结束就推一条"某个孩子跑
        // 完了"，主线程就会在半份结果上开一轮。
        if surface_completion {
            store.push_turn_end(
                &id,
                (!reported).then(|| super::format::cap_turn_text(&output)),
                was_cancelled && interrupt,
            );
        }
        let next_ready = take_inbox(&store, &id);
        if next_ready.is_none() {
            store.park_idle(&id, output.clone(), was_cancelled && interrupt);
        } else {
            store.set_output(&id, output.clone());
        }
        let first_out = ChildRunOutput {
            result: SubagentResult {
                success: success && !interrupt,
                output: Arc::from(output.clone()),
                error: if success { None } else { Some(output.clone()) },
                cancelled: interrupt,
                subagent_id: id.clone(),
                child_session_id: id.clone(),
                duration_ms,
                ..Default::default()
            },
        };
        if let Some(tx) = first_tx.take() {
            let _ = tx.send(first_out);
        }

        let next = match next_ready {
            Some(msg) => Some(msg),
            None => wait_next(&store, &id).await,
        };
        match next {
            None => {
                store.dispose(&id, output, false);
                return;
            }
            // 下一轮的开头就是这条消息本身：在跑时用户发来的已经作为插话并进
            // 了那一轮（`push_urgent`），这里只剩 idle 时收到的、和掉队的插话。
            Some(NextMsg::Urgent(m)) => prompt = m,
            Some(NextMsg::Queued(m)) => {
                prompt = inbound_text(&m);
                opener = m.from;
            }
        }
    }
}

/// 发来的一条话进对话时的样子：组员发的带上是谁（和步边界并进的写法一样），父级发的
/// 就是原话。
fn inbound_text(m: &Inbound) -> String {
    match &m.from {
        Some(from) => format!("Agent {from} sent a message:\n{}", m.text),
        None => m.text.clone(),
    }
}

/// 这一轮挂哪一档。只有组员挂着可改的一档（[`ChildStore::cap_base`]）；组员 `opener`
/// 开的这一轮取两边的交集，开它的组员已经不在了就按只读。
fn turn_capability(store: &ChildStore, id: &str, opener: Option<&str>) -> Option<CapabilityMode> {
    let base = store.cap_base(id)?;
    Some(match opener {
        Some(from) => base.intersect(store.ceiling_of(from)),
        None => base,
    })
}

#[derive(Debug)]
enum NextMsg {
    Queued(Inbound),
    Urgent(String),
}

async fn wait_next(store: &ChildStore, id: &str) -> Option<NextMsg> {
    loop {
        let slot = store.get(id)?;
        if slot.dispose.load(Ordering::Relaxed) {
            return None;
        }
        if let Some(msg) = take_inbox(store, id) {
            return Some(msg);
        }
        let notified = slot.wake.notified();
        tokio::pin!(notified);
        // `notified()` is lazy: enable() inserts the waiter before the
        // second inbox check so enqueue+notify cannot be lost.
        if notified.as_mut().enable() {
            continue;
        }
        if slot.dispose.load(Ordering::Relaxed) {
            return None;
        }
        if let Some(msg) = take_inbox(store, id) {
            return Some(msg);
        }
        notified.await;
    }
}

fn take_inbox(store: &ChildStore, id: &str) -> Option<NextMsg> {
    if let Some(u) = store.take_urgent(id) {
        return Some(NextMsg::Urgent(u));
    }
    store.take_queued(id).map(NextMsg::Queued)
}

fn failed(
    id: &str,
    store: &ChildStore,
    wall: Instant,
    msg: String,
    cancelled: bool,
) -> ChildRunOutput {
    store.set_failed(id, !cancelled);
    store.dispose(id, msg.clone(), cancelled);
    ChildRunOutput {
        result: SubagentResult {
            success: false,
            cancelled,
            output: Arc::from(msg.clone()),
            error: Some(msg),
            subagent_id: id.to_owned(),
            child_session_id: id.to_owned(),
            duration_ms: wall.elapsed().as_millis() as u64,
            ..Default::default()
        },
    }
}

#[cfg(test)]
mod inbox_tests {
    use super::*;
    use std::time::Duration;

    #[tokio::test]
    async fn wait_next_sees_message_enqueued_before_wait() {
        let store = ChildStore::new();
        store.ensure("x", "d".into(), "t".into());
        store.enqueue_queued("x", "hello".into()).unwrap();
        store.park_idle("x", "out".into(), false);
        let got = tokio::time::timeout(Duration::from_millis(200), wait_next(&store, "x")).await;
        assert!(
            matches!(got, Ok(Some(NextMsg::Queued(ref s))) if s.text == "hello" && s.from.is_none()),
            "{got:?}"
        );
    }

    #[tokio::test]
    async fn wait_next_wakes_on_enqueue_while_idle() {
        let store = ChildStore::new();
        store.ensure("x", "d".into(), "t".into());
        store.park_idle("x", "out".into(), false);
        let store2 = store.clone();
        let join = tokio::spawn(async move { wait_next(&store2, "x").await });
        tokio::time::sleep(Duration::from_millis(20)).await;
        store.enqueue_queued("x", "later".into()).unwrap();
        let got = tokio::time::timeout(Duration::from_millis(200), join)
            .await
            .unwrap()
            .unwrap();
        assert!(
            matches!(got, Some(NextMsg::Queued(ref s)) if s.text == "later"),
            "{got:?}"
        );
    }

    #[test]
    fn enqueue_while_idle_marks_running_before_return() {
        let store = ChildStore::new();
        store.ensure("x", "d".into(), "t".into());
        store.park_idle("x", "out".into(), false);
        assert!(store.snapshot("x").unwrap().idle);
        let was_running = store.enqueue_queued("x", "hello".into()).unwrap();
        assert!(!was_running);
        assert!(store.snapshot("x").unwrap().running());
        assert_eq!(store.inbox_pending("x"), (1, false));
    }

    #[test]
    fn urgent_while_idle_marks_running_before_return() {
        let store = ChildStore::new();
        store.ensure("x", "d".into(), "t".into());
        store.park_idle("x", "out".into(), false);
        let was_running = store.push_urgent("x", "now".into()).unwrap();
        assert!(!was_running);
        assert!(store.snapshot("x").unwrap().running());
        assert_eq!(store.inbox_pending("x"), (0, true));
    }

    #[test]
    fn turn_end_without_report_carries_the_text() {
        let store = ChildStore::new();
        store.ensure("x", "d".into(), "t".into());
        store.push_turn_end("x", Some("FINDINGS".into()), false);
        let rendered: Vec<String> = store
            .drain_notices("main")
            .iter()
            .map(super::super::format::format_parent_notice)
            .collect();
        let text = rendered.join("\n");
        assert!(text.contains("FINDINGS"), "{text}");
        assert!(text.contains("finished its turn and is idle"), "{text}");
    }

    /// 组员开的那一轮按两边的交集跑：能写能跑的组员被只读的兄弟叫醒，这一轮只读；
    /// 父级开的照旧按它自己那一档；开它的组员已经不在了按只读。
    #[test]
    fn a_turn_a_teammate_opens_runs_at_the_narrower_capability() {
        use crate::agent::capability::CapabilityMode::{All, ReadOnly, ReadWrite};
        let store = ChildStore::new();
        store.ensure("writer", "d".into(), "t".into());
        store.ensure("reader", "d".into(), "t".into());
        store.set_cap_base("writer", All);
        store.set_ceiling("reader", ReadOnly);
        store.set_ceiling("writer", ReadWrite);
        assert_eq!(
            turn_capability(&store, "writer", Some("reader")),
            Some(ReadOnly)
        );
        assert_eq!(turn_capability(&store, "writer", None), Some(All));
        assert_eq!(
            turn_capability(&store, "writer", Some("gone")),
            Some(ReadOnly)
        );
        // 没挂可改那一档的（不在组里）不动它。
        assert_eq!(turn_capability(&store, "reader", Some("writer")), None);
    }

    /// 收窄靠在孩子自己那份 `capability` 上 `set`：隔离后 provide 的那一份改得动，父级
    /// 那边不受影响。
    #[tokio::test]
    async fn the_childs_own_capability_can_be_narrowed_and_restored() {
        use crate::agent::capability::CapabilityMode::{All, ReadOnly};
        let page = Context::new();
        let child = page.isolate("sessions").isolate(CAPABILITY);
        let _cap = child.provide(CAPABILITY, All).unwrap();
        child.set(CAPABILITY, ReadOnly).unwrap();
        assert_eq!(*child.get::<CapabilityMode>(CAPABILITY).unwrap(), ReadOnly);
        assert!(
            page.get::<CapabilityMode>(CAPABILITY).is_none(),
            "父级不受影响"
        );
        child.set(CAPABILITY, All).unwrap();
        assert_eq!(*child.get::<CapabilityMode>(CAPABILITY).unwrap(), All);
    }

    /// 回合结束通知的 Duration 是**这一轮**的用时：接着聊的那一轮不该把启动以来
    /// （含空闲等待）的时间都算进去，不然父级和界面上「跑完了这一轮 · 61s」其实只跑了 5s。
    #[test]
    fn turn_end_duration_counts_only_this_turn() {
        let store = ChildStore::new();
        store.ensure("x", "d".into(), "t".into());
        let long_ago = Instant::now() - Duration::from_secs(60);
        let slot = store.get("x").unwrap();
        *slot.started_at.lock().unwrap() = long_ago;
        *slot.turn_started_at.lock().unwrap() = long_ago;
        store.park_idle("x", "first".into(), false);
        store.mark_running("x");
        store.push_turn_end("x", Some("second".into()), false);
        let notices = store.drain_notices("main");
        let Some(super::super::store::ParentNotice::TurnEnd { duration_ms, .. }) = notices.last()
        else {
            panic!("要有回合结束通知：{}", notices.len());
        };
        assert!(*duration_ms < 60_000, "算进了空闲等待：{duration_ms}ms");
    }

    /// 上一轮收尾时队列里已经有下一条（没闲下来就接着跑）：下一轮的用时也从它开跑算，
    /// 不能接着上一轮的起点算。
    #[test]
    fn back_to_back_turns_each_count_their_own_duration() {
        let store = ChildStore::new();
        store.ensure("x", "d".into(), "t".into());
        let long_ago = Instant::now() - Duration::from_secs(60);
        *store.get("x").unwrap().turn_started_at.lock().unwrap() = long_ago;
        // 一直是 Running：上一轮收尾、下一轮开跑之间没有经过 idle。
        store.mark_running("x");
        store.push_turn_end("x", Some("second".into()), false);
        let notices = store.drain_notices("main");
        let Some(super::super::store::ParentNotice::TurnEnd { duration_ms, .. }) = notices.last()
        else {
            panic!("要有回合结束通知：{}", notices.len());
        };
        assert!(
            *duration_ms < 60_000,
            "接着上一轮的起点算了：{duration_ms}ms"
        );
    }

    #[test]
    fn reported_turn_pushes_one_notice_without_forwarded_text() {
        let store = ChildStore::new();
        store.ensure("x", "d".into(), "t".into());
        store.push_report("x", "progress-1");
        store.push_report("x", "progress-2");
        // The runner passes `None` when the child already reported.
        store.push_turn_end("x", None, false);
        let notices = store.drain_notices("main");
        let text = notices
            .iter()
            .map(super::super::format::format_parent_notice)
            .collect::<Vec<_>>()
            .join("\n");
        assert!(text.contains("progress-1"), "{text}");
        assert!(text.contains("progress-2"), "{text}");
        assert_eq!(notices.len(), 3, "{text}");
        assert!(matches!(
            notices.last(),
            Some(super::super::store::ParentNotice::TurnEnd { output: None, .. })
        ));
    }

    /// 收件页被叫醒了没有：`notify_one` 存下的许可会让 `notified()` 立刻返回。
    async fn woken(store: &ChildStore, parent: &str) -> bool {
        let wake = store.parent_wake(parent);
        tokio::time::timeout(Duration::from_millis(30), wake.notified())
            .await
            .is_ok()
    }

    /// #166：这一轮已经回报过，回合结束通知不再叫醒父级（否则父级被多叫醒一轮，空说
    /// 一句「已收到」），但通知还在，父级下一次采样照样取到。
    #[tokio::test]
    async fn a_turn_end_after_a_report_does_not_wake_the_parent_again() {
        let store = ChildStore::new();
        store.ensure("x", "d".into(), "t".into());
        store.push_report("x", "RESULT");
        assert!(woken(&store, "main").await, "回报要叫醒父级");
        assert_eq!(
            store.drain_notices("main").len(),
            1,
            "父级为回报开的那一轮取走了它"
        );

        store.push_turn_end("x", None, false);
        assert!(!store.has_parent_notices("main"), "回合结束不该再算待处理");
        assert!(!woken(&store, "main").await, "回合结束不该再叫醒父级");
        let later = store.drain_notices("main");
        assert!(
            matches!(
                later.as_slice(),
                [super::super::store::ParentNotice::TurnEnd { .. }]
            ),
            "通知还在，父级下一次采样带上"
        );
    }

    /// 没回报（通知带回合正文）、回报后失败或被取消的回合结束照旧叫醒父级。
    #[tokio::test]
    async fn turn_ends_the_parent_still_needs_wake_it() {
        let store = ChildStore::new();
        store.ensure("quiet", "d".into(), "t".into());
        store.push_turn_end("quiet", Some("FINDINGS".into()), false);
        assert!(
            store.has_parent_notices("main"),
            "没回报：正文只能靠这条通知送到"
        );
        assert!(woken(&store, "main").await);
        store.drain_notices("main");

        store.ensure("failed", "d".into(), "t".into());
        store.push_report("failed", "half");
        store.drain_notices("main");
        let _ = woken(&store, "main").await;
        store.set_failed("failed", true);
        store.push_turn_end("failed", None, false);
        assert!(store.has_parent_notices("main"), "回报后失败要让父级知道");
        assert!(woken(&store, "main").await);
        store.drain_notices("main");

        store.ensure("cancelled", "d".into(), "t".into());
        store.push_report("cancelled", "half");
        store.drain_notices("main");
        let _ = woken(&store, "main").await;
        store.push_turn_end("cancelled", None, true);
        assert!(store.has_parent_notices("main"), "回报后被取消要让父级知道");
        assert!(woken(&store, "main").await);
    }

    #[test]
    fn forgetting_a_closed_page_drops_its_wake_and_its_notices() {
        let store = ChildStore::new();
        store.ensure_owned(
            "kid",
            "d".into(),
            "t".into(),
            super::super::types::SubagentOwner::Task,
            "main#3",
            false,
        );
        store.push_turn_end("kid", Some("late".into()), false);
        let wake = store.parent_wake("main#3");
        assert!(store.has_parent_notices("main#3"));
        store.forget_parent("main#3");
        assert!(
            !store.has_parent_notices("main#3"),
            "关掉的页的通知送不到了，要丢掉"
        );
        assert!(
            !Arc::ptr_eq(&wake, &store.parent_wake("main#3")),
            "关页后唤醒表里不该还留着那一页"
        );
    }

    #[test]
    fn consume_completion_drops_only_that_childs_turn_end() {
        let store = ChildStore::new();
        store.ensure("a", "d".into(), "t".into());
        store.ensure("b", "d".into(), "t".into());
        store.push_turn_end("a", Some("A".into()), false);
        store.push_turn_end("b", Some("B".into()), false);
        store.consume_completion("a");
        let text = store
            .drain_notices("main")
            .iter()
            .map(super::super::format::format_parent_notice)
            .collect::<Vec<_>>()
            .join("\n");
        assert!(!text.contains("\"a\""), "{text}");
        assert!(text.contains("\"b\""), "{text}");
    }
}

#[cfg(test)]
mod parent_tests {
    use super::*;
    use crate::names::{AGENT_PRESETS, SESSIONS, TODOS};
    use crate::session::log::Sessions;
    use crate::tools::todo_write::Todos;
    use std::sync::Arc;

    struct Echo;

    impl crate::Sampler for Echo {
        fn sample<'a>(
            &'a self,
            request: crate::PromptRequest,
            mut on_delta: Box<dyn FnMut(crate::StreamDelta) + Send + 'a>,
        ) -> crate::BoxFuture<'a, crate::LlmOutput> {
            Box::pin(async move {
                let text = request
                    .history
                    .iter()
                    .rev()
                    .find_map(|e| match e {
                        dock_base::types::LogEvent::User(m) => Some(m.text.clone()),
                        _ => None,
                    })
                    .unwrap_or_default();
                on_delta(crate::StreamDelta::Text(text.clone()));
                crate::LlmOutput {
                    text,
                    ..Default::default()
                }
            })
        }
    }

    /// 回归：孩子在自己隔离的 ctx 上 provide 的服务（会话、turn、预设……）以前只把句柄存进
    /// 槽位，收尾时 `clear()` 丢掉——`Disposable` 丢掉不会注销，每个跑完的子代理都在运行时的
    /// 服务表里留着一份（连带装着整段历史的 Sessions），直到整棵树卸下。现在孩子真正结束
    /// （`drive_child` 退出）时注销；闲着等下一句的时候还在。
    #[tokio::test(flavor = "multi_thread")]
    async fn a_finished_child_releases_the_services_it_provided() {
        let _env = dock_base::test_env::scoped().home();
        let root = Context::new();
        crate::install_without_llm(&root).await.unwrap();
        root.plugin(crate::turn(), ())
            .unwrap()
            .wait()
            .await
            .unwrap();
        root.provide(
            AGENT_PRESETS,
            AgentPresets::load(dock_base::config::dock_home()),
        )
        .unwrap();
        root.plugin(crate::tool_task(), crate::TaskConfig::default())
            .unwrap()
            .wait()
            .await
            .unwrap();
        root.provide(
            crate::names::LLM,
            crate::Llm::from_sampler(root.clone(), Arc::new(Echo)),
        )
        .unwrap();
        root.plugin(crate::agent_loop(), ())
            .unwrap()
            .wait()
            .await
            .unwrap();
        let tools = root.require::<crate::Tools>(crate::names::TOOLS).unwrap();
        let sub = root
            .require::<crate::Subagents>(crate::names::SUBAGENTS)
            .unwrap();
        // 起一个后台孩子，等它跑完第一轮闲下来，回它隔离的 ctx。
        let spawn = |n: u32| {
            let tools = tools.clone();
            let sub = sub.clone();
            async move {
                let started = tools
                    .execute(dock_base::types::ToolCall {
                        id: format!("t{n}"),
                        name: "task".into(),
                        arguments: serde_json::json!({
                            "prompt": format!("hello {n}"),
                            "description": "release test",
                            "subagent_type": "general-purpose",
                            "run_in_background": true,
                        })
                        .to_string(),
                    })
                    .await;
                let id = started
                    .content
                    .lines()
                    .find_map(|l| l.trim().strip_prefix("agent_id:"))
                    .map(|s| s.trim().to_string())
                    .unwrap_or_else(|| panic!("no agent_id in {}", started.content));
                let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
                while sub.snapshot(&id).is_none_or(|s| s.running()) {
                    assert!(tokio::time::Instant::now() < deadline, "{id} 没跑完第一轮");
                    tokio::time::sleep(std::time::Duration::from_millis(15)).await;
                }
                let child = sub.child_sessions(&id).unwrap().ctx_for_tests();
                assert!(
                    child.get::<Sessions>(SESSIONS).is_some()
                        && child.get::<TurnControl>(TURN).is_some(),
                    "闲着等下一句时服务还在"
                );
                (id, child)
            }
        };
        let released = |child: Context, how: &'static str| async move {
            let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
            loop {
                let gone = child.get::<Sessions>(SESSIONS).is_none()
                    && child.get::<TurnControl>(TURN).is_none()
                    && child.get::<AgentPresets>(AGENT_PRESETS).is_none();
                if gone {
                    return;
                }
                assert!(
                    tokio::time::Instant::now() < deadline,
                    "{how}之后它 provide 的服务还挂着"
                );
                tokio::time::sleep(std::time::Duration::from_millis(15)).await;
            }
        };

        // 停掉一个（界面上的停止 / kill_task）。
        let (killed, killed_ctx) = spawn(1).await;
        sub.kill(&killed);
        released(killed_ctx, "停掉").await;

        // 闲置超时被收掉一个。
        let (idle, idle_ctx) = spawn(2).await;
        assert_eq!(sub.sweep_idle(std::time::Duration::ZERO), [idle]);
        released(idle_ctx, "闲置收掉").await;
    }

    /// 审阅 #377：provide 之后起不来提前返回（`return failed(...)`）时，`run_dock_child` 里的
    /// `hold` 跟着 drop——守卫一丢掉，它登记的服务就要下去。这几条提前返回从外面触发不稳定
    /// （「起之前就被取消」要卡在登记和回报 Started 之间），这里钉住它们靠的那一步。
    #[tokio::test]
    async fn dropping_child_services_releases_them() {
        let parent = Context::new();
        let child = parent.isolate(SESSIONS).isolate("turn");
        let mut hold = ChildServices::default();
        hold.push(
            child
                .provide(SESSIONS, Sessions::isolated_as(child.clone(), "early"))
                .unwrap(),
        );
        hold.push(child.provide(TURN, TurnControl::new()).unwrap());
        assert!(child.get::<Sessions>(SESSIONS).is_some());
        assert!(child.get::<TurnControl>(TURN).is_some());

        drop(hold);
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
        while child.get::<Sessions>(SESSIONS).is_some() || child.get::<TurnControl>(TURN).is_some()
        {
            assert!(
                tokio::time::Instant::now() < deadline,
                "守卫丢掉之后服务还挂着"
            );
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }

        // 复审 #377：后登记的先撤（和 provide 的次序反过来，后挂的可能依赖先挂的）。
        let order = Arc::new(Mutex::new(Vec::new()));
        let mut hold = ChildServices::default();
        for name in ["first", "second", "third"] {
            let order = order.clone();
            hold.push(cordis::Disposable::from_fn(move || {
                order.lock().unwrap().push(name)
            }));
        }
        drop(hold);
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
        while order.lock().unwrap().len() < 3 {
            assert!(tokio::time::Instant::now() < deadline, "没撤完：{order:?}");
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        assert_eq!(*order.lock().unwrap(), ["third", "second", "first"]);
    }

    /// 第 2 页记下的父 ctx 才是孩子的隔离根。从根隔离的话，没再隔离的
    /// `todos` 会落到第 1 页。
    #[tokio::test]
    async fn child_isolated_from_the_noted_page_sees_that_pages_todos() {
        let root = Context::new();
        root.provide(TODOS, Todos::new()).unwrap();
        let page = root.isolate(SESSIONS).isolate(TODOS);
        page.provide(SESSIONS, Sessions::tab(page.clone(), 2))
            .unwrap();
        page.provide(TODOS, Todos::new()).unwrap();

        let parents = SpawnParents::default();
        parents.note("child-1", page.clone());
        let runner = DockChildRunner {
            ctx: root.clone(),
            store: ChildStore::new(),
            spawn_parents: parents,
        };
        let parent = runner.parent_for("child-1");
        let child = parent
            .isolate(SESSIONS)
            .isolate("turn")
            .isolate(AGENT_PRESETS);
        child
            .provide(SESSIONS, Sessions::isolated_as(child.clone(), "child-1"))
            .unwrap();

        let seen = child.get::<Todos>(TODOS).unwrap();
        assert!(Arc::ptr_eq(&seen, &page.get::<Todos>(TODOS).unwrap()));
        assert!(!Arc::ptr_eq(&seen, &root.get::<Todos>(TODOS).unwrap()));

        let fallback = runner.parent_for("missing");
        assert!(Arc::ptr_eq(
            &fallback.get::<Todos>(TODOS).unwrap(),
            &root.get::<Todos>(TODOS).unwrap()
        ));
    }
}
