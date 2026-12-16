//! 分出独立会话（docs/SUBAGENT-FORK.md 第 3 节，P3）：和发起调用的那一页平级的新会话，
//! 不交回结果，用户在它自己的页面里接着推进。来源照记（`by: model`、哪次调用），没有 owner。
//!
//! 只分得出「自己」（`subagent_type: self`）：角色是子代理定义，不是一份完整的预设。
//! 要不要分由用户点头——`task` 那边先过权限门，再调这里。

use cordis::Context;

use crate::agent::presets::AgentPresets;
use crate::host::session_port::SessionRef;
use crate::host::tabs::Tabs;
use crate::names::{AGENT_PRESETS, SESSIONS, SESSION_PORT, TABS};
use crate::session::lineage::{now_ms, ForkPoint, Lineage, Origin, Seed};
use crate::session::log::{ForkSnapshot, Sessions};
use crate::session::spawn_plan::{self, Isolation, SpawnKind, SpawnPlan};

use super::types::ForkSeed;

/// 从 `caller` 那一页分出一个独立会话，送去第一条消息，回新会话的 id。
///
/// `seed.context` 是 fork 时新会话带着 `caller` 最近一次请求的历史；`empty` 时空白起步。
/// 新会话在 `caller` 的工作目录下、用它此刻的预设。`task` 是那次工具调用的 id（记进来源）。
pub async fn spawn_independent(
    caller: &Context,
    seed: ForkSeed,
    description: &str,
    prompt: &str,
    task: Option<String>,
) -> Result<String, String> {
    let has_source = caller
        .get::<Sessions>(SESSIONS)
        .is_some_and(|s| !s.live_session_id().is_empty());
    if !has_source {
        return Err("这个会话还没落盘，分不出独立会话".into());
    }
    let page = open_independent(caller, detach_open(seed, description, prompt, task)).await?;
    let new = page.get::<Sessions>(SESSIONS).ok_or("新会话没有会话服务")?;
    Ok(new.live_session_id())
}

/// `task` 的 `detach` 开独立会话要的东西：fork 时连同拍下的请求头一起交过去（新会话冻结它）。
fn detach_open(seed: ForkSeed, description: &str, prompt: &str, task: Option<String>) -> Open {
    Open {
        context: seed.context,
        head: (seed.context == Seed::Fork).then_some((seed.system, seed.tools)),
        history: seed.history,
        title: description.to_string(),
        first: Some(first_message(seed.context, prompt)),
        by: Origin::Model,
        task,
        preset: None,
        cwd: None,
    }
}

/// 开一个平级的独立会话要的东西（[`open_independent`]）。
#[derive(Clone, Debug)]
pub struct Open {
    /// `fork`：带上 `history`（来源会话的对话）；`empty`：空白起步。
    pub context: Seed,
    /// fork 时来源会话那次请求实际发出的系统提示和工具表（[`Sessions::fork_head`]）：新会话
    /// 一生都用它、历史前缀锁住，首轮请求和来源逐字节一致、打得中前缀缓存
    /// （docs/SUBAGENT-FORK.md 第 5 节不变式 1）。`None` = 来源还没采样过，新会话自己拼。
    pub head: Option<crate::session::log::FixedHead>,
    pub history: Vec<dock_base::types::LogEvent>,
    pub title: String,
    /// 第一条消息；`None` = 先不发（排着，之后经 `SessionRef::submit` 送）。
    pub first: Option<String>,
    pub by: Origin,
    /// 记进来源的那次调用 / 插件 id。
    pub task: Option<String>,
    /// 空白起步用哪个预设；`None` = `caller` 此刻的。fork 沿用来源会话的。
    pub preset: Option<String>,
    /// 在哪个目录；`None` = `caller` 的工作目录。
    pub cwd: Option<std::path::PathBuf>,
}

/// 从 `caller` 那一页开一个平级的独立会话：记来源（`caller` 落过盘才有）、过 `session/spawn`
/// 工作区策略、设标题、送第一条消息。`task` 的 `detach` 和多会话原语（`Orchestrator::start`）共用。
/// 回新会话那一页。
pub async fn open_independent(caller: &Context, open: Open) -> Result<Context, String> {
    let tabs = caller
        .get::<Tabs>(TABS)
        .ok_or("没有分页服务，开不了独立会话")?;
    let sessions = caller.get::<Sessions>(SESSIONS).ok_or("这一页没有会话")?;
    let source = sessions.live_session_id();
    if open.context == Seed::Fork && source.is_empty() {
        return Err("来源会话还没落盘，fork 不了".into());
    }
    let cwd = open
        .cwd
        .clone()
        .unwrap_or_else(|| crate::session::cwd::session_cwd(caller));
    if !cwd.is_dir() {
        return Err(format!("{} 不是目录", cwd.display()));
    }
    let source_lineage = sessions.lineage();
    let (isolation, mut notes) = plan_workspace(caller, &source, open.context, &cwd);
    let lineage = (!source.is_empty()).then(|| Lineage {
        root: Lineage::root_of(&source, source_lineage.as_ref()),
        parent: source.clone(),
        at: {
            // 分出时来源走到哪：第几条显示事件、第几轮（最近那条用户消息，同子代理的记法）。
            let events = sessions.events();
            let turns = events
                .iter()
                .filter(|e| matches!(e, dock_base::types::LogEvent::User(_)))
                .count();
            ForkPoint {
                events: events.len(),
                turn: turns.checked_sub(1),
            }
        },
        context: open.context,
        agent: "self".into(),
        by: open.by,
        task: open.task.clone(),
        time: now_ms(),
        from: None,
        promoted: None,
        base: isolation.as_ref().map(|i| i.iso.base.clone()),
    });
    let opened = match open.context {
        Seed::Fork => {
            let cut = open.history.len();
            tabs.fork_session(
                &source,
                &cwd,
                ForkSnapshot {
                    events: open.history,
                    times: Vec::new(),
                    compact_prefix: None,
                    compact_from: 0,
                    whole: false,
                    title: Some(open.title.clone()),
                    cut,
                    through_user: None,
                    source_lineage,
                    lineage,
                },
            )
            .await
            .inspect(|page| tabs.announce_opened(page))
        }
        Seed::Empty => {
            let preset = open.preset.clone().or_else(|| {
                caller
                    .get::<AgentPresets>(AGENT_PRESETS)
                    .map(|p| p.current_id())
            });
            tabs.open_new_session_from(caller.clone(), &cwd, preset.as_deref())
                .await
                .inspect(|page| {
                    if let Some(s) = page.get::<Sessions>(SESSIONS) {
                        s.set_lineage(lineage);
                    }
                })
        }
    };
    let page = match opened {
        Ok(page) => page,
        Err(e) => {
            // 页没开成：刚建的工作树还没人用过，收掉（没改动就删），不留孤儿。
            if let Some(done) = &isolation {
                if let Err(err) = dock_sandbox::space::settle_isolated(&done.iso) {
                    tracing::warn!("独立会话没开成，收工作树失败：{err}");
                }
            }
            return Err(e);
        }
    };
    let new = page.get::<Sessions>(SESSIONS).ok_or("新会话没有会话服务")?;
    // fork：冻结来源的请求头、锁住抄来的历史前缀（同 fork 出来的子代理，见 `runner.rs`）。
    if let (Seed::Fork, Some((system, tools))) = (open.context, open.head) {
        new.set_fixed_head(system, tools);
        new.lock_prefix();
    }
    new.set_live_title(open.title.clone());
    if let Some(done) = isolation {
        new.pin_space(done.iso.space.clone());
        new.pin_workspace_cwd(done.cwd.clone());
        new.persist_place();
        notes.insert(0, done.reminder);
    }
    if !notes.is_empty() {
        new.append(dock_base::types::LogEvent::SystemReminder(
            notes.join("\n\n"),
        ));
    }
    if let Some(first) = open.first {
        let port = page
            .get::<SessionRef>(SESSION_PORT)
            .ok_or("新会话没有会话入口")?;
        port.submit(first, true);
    }
    Ok(page)
}

/// 独立会话的工作区（docs/SUBAGENT-FORK.md 7.4）：问 `session/spawn` 策略，要隔离就建好工作树。
/// 回建好的隔离（没有就是 `None`）和要追加的提醒。建不出来不拦着：共用工作区，提醒里说清楚。
fn plan_workspace(
    caller: &Context,
    source: &str,
    context: Seed,
    cwd: &std::path::Path,
) -> (Option<Isolation>, Vec<String>) {
    let space = crate::session::cwd::session_space(caller);
    let git = spawn_plan::in_git_repo(&space.root);
    let decided = spawn_plan::plan(
        caller,
        SpawnPlan {
            kind: SpawnKind::Independent,
            parent: source.to_string(),
            identity: String::new(),
            agent: "self".into(),
            context,
            read_only: false,
            cwd: cwd.to_path_buf(),
            git,
            isolate: false,
            reminder: None,
        },
    );
    let mut notes = Vec::new();
    let mut isolation = None;
    if decided.isolate && git {
        match spawn_plan::isolate(&space, cwd, "session") {
            Ok(done) => isolation = Some(done),
            Err(e) => notes.push(format!(
                "Workspace: an isolated worktree could not be created ({e}); this session shares {} with the session it was split from.",
                cwd.display()
            )),
        }
    }
    notes.extend(decided.reminder.filter(|r| !r.trim().is_empty()));
    (isolation, notes)
}

/// 独立会话收到的第一条消息：说明它从哪来、不用交回，再接任务。
fn first_message(context: Seed, prompt: &str) -> String {
    let note = match context {
        Seed::Fork => "This session was forked from another one: everything above is that conversation so far. Continue with the task below on your own; you do not report back, the user follows up here.",
        Seed::Empty => "This session was split off from another one and starts blank. Work on the task below on your own; you do not report back, the user follows up here.",
    };
    format!("{note}\n\n{prompt}")
}

/// 升格（docs/SUBAGENT-FORK.md 第 3 节）：把 `caller` 这一页派的一个停下的子代理，转成平级的
/// 独立会话。新会话带着子代理自己的对话、用这一页此刻的预设；子代理原来是某个角色的话，
/// 历史后面叠加那个角色的说明（不丢它的分工）。来源保留子代理出生时的，另记 `from`（哪个子代理）
/// 和 `promoted`（何时）；子代理那边记下 `promoted_to`、不再归父会话管，然后收掉。
///
/// 谁来点头由调用方管：用户在界面上点的直接调；模型提议的先过权限门。回新会话那一页。
pub async fn promote(caller: &Context, agent_id: &str) -> Result<Context, String> {
    use crate::names::SUBAGENTS;
    use crate::tools::task::Subagents;

    let subs = caller.get::<Subagents>(SUBAGENTS).ok_or("没有子代理服务")?;
    let sessions = caller.get::<Sessions>(SESSIONS).ok_or("这一页没有会话")?;
    let source = sessions.live_session_id();
    if source.is_empty() {
        return Err("这个会话还没落盘，升格不了".into());
    }
    let identity = sessions.identity().to_string();
    // 在内存里的（在跑 / 空闲 / 刚结束）先看；收掉了的从这一页的落盘目录读。
    let (subagent_type, description, events, lineage) = match subs.snapshot(agent_id) {
        Some(snap) => {
            if snap.parent != identity {
                return Err(format!("子代理 {agent_id} 不是这一页派的"));
            }
            if snap.running() {
                return Err(format!("子代理 {agent_id} 还在跑，等它停下再转成独立会话"));
            }
            let already = subs
                .store
                .get(agent_id)
                .and_then(|slot| slot.promoted_to.lock().unwrap().clone());
            if already.is_some() {
                return Err(format!("子代理 {agent_id} 已经转成独立会话了"));
            }
            if snap.subagent_type.is_empty() {
                return Err(format!("子代理 {agent_id} 没有角色记录"));
            }
            (
                snap.subagent_type.clone(),
                snap.description.clone(),
                subs.events(agent_id),
                snap.lineage.clone(),
            )
        }
        None => {
            let dir = sessions
                .existing_session_dir()
                .ok_or("这个会话没有落盘，找不到子代理")?;
            let (meta, events, _) = crate::session::persist::load_subagent(&dir, agent_id)
                .ok_or_else(|| format!("这个会话没有子代理 {agent_id}"))?;
            if meta.promoted_to.is_some() {
                return Err(format!("子代理 {agent_id} 已经转成独立会话了"));
            }
            (meta.subagent_type, meta.description, events, meta.lineage)
        }
    };
    if events.is_empty() {
        return Err(format!("子代理 {agent_id} 还没有对话，转不成独立会话"));
    }
    // 子代理隔离在工作树里的：独立会话接着在那棵树里干，基线记进来源（会话删掉时据此收尾）。
    let isolated = subs
        .store
        .get(agent_id)
        .and_then(|slot| slot.isolated.lock().unwrap().take());
    let lineage = Lineage {
        from: Some(agent_id.to_string()),
        promoted: Some(now_ms()),
        base: isolated.as_ref().map(|i| i.base.clone()),
        ..lineage.unwrap_or_else(|| Lineage {
            root: Lineage::root_of(&source, sessions.lineage().as_ref()),
            parent: source.clone(),
            at: ForkPoint::default(),
            context: Seed::Empty,
            agent: subagent_type.clone(),
            by: Origin::Model,
            task: None,
            time: now_ms(),
            from: None,
            promoted: None,
            base: None,
        })
    };
    // 开页失败时把工作树还给子代理（还在它的槽位里，退出收尾 / 下次升格都找得到）。
    let give_back = |isolated: Option<dock_sandbox::space::Isolated>| {
        if let Some(iso) = isolated {
            subs.store.set_isolated(agent_id, iso);
        }
    };
    let Some(tabs) = caller.get::<Tabs>(TABS) else {
        give_back(isolated);
        return Err("没有分页服务，转不成独立会话".into());
    };
    let cwd = crate::session::cwd::session_cwd(caller);
    let cut = events.len();
    let opened = tabs
        .fork_session(
            &source,
            &cwd,
            ForkSnapshot {
                events,
                times: Vec::new(),
                compact_prefix: None,
                compact_from: 0,
                whole: true,
                title: Some(description.clone()),
                cut,
                through_user: None,
                source_lineage: sessions.lineage(),
                lineage: Some(lineage),
            },
        )
        .await;
    let page = match opened {
        Ok(page) => page,
        Err(e) => {
            give_back(isolated);
            return Err(e);
        }
    };
    tabs.announce_opened(&page);
    let new = page.get::<Sessions>(SESSIONS).ok_or("新会话没有会话服务")?;
    new.set_live_title(description);
    if let Some(iso) = &isolated {
        new.pin_space(iso.space.clone());
        new.pin_workspace_cwd(iso.space.root.clone());
        new.persist_place();
    }
    if subagent_type != super::types::SELF_AGENT {
        let role = caller
            .get::<AgentPresets>(AGENT_PRESETS)
            .and_then(|p| p.current().agents.get(&subagent_type).cloned())
            .map(|def| {
                super::runner::role_preset(
                    &def,
                    &subagent_type,
                    caller.get::<AgentPresets>(AGENT_PRESETS).as_deref(),
                )
            });
        if let Some(role) = role {
            new.append(dock_base::types::LogEvent::SystemReminder(
                crate::agent::presets::overlay_text(
                    &format!(
                        "Role overlay: this session continues the {subagent_type} subagent ({}) as an independent session; keep working in that role.",
                        role.name
                    ),
                    &role,
                ),
            ));
        }
    }
    let id = new.live_session_id();
    // 子代理那边：记下转去了哪、不再归父会话管；还在内存里的收掉。
    if subs.snapshot(agent_id).is_some() {
        subs.store.set_promoted(agent_id, &id);
        subs.kill(agent_id);
    } else if let Some(dir) = sessions.existing_session_dir() {
        if let Some((mut meta, _, _)) = crate::session::persist::load_subagent(&dir, agent_id) {
            meta.promoted_to = Some(id.clone());
            meta.owner = None;
            let _ = crate::session::persist::save_subagent_meta(
                &crate::session::persist::subagent_dir(&dir, agent_id),
                &meta,
            );
        }
    }
    Ok(page)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::tabs::{tabs, TabKind, TabMount, TabsConfig};
    use cordis::{plugin, Inject};
    use dock_base::types::{LogEvent, ToolSpec, UserMessage};
    use std::sync::Arc;

    fn mount() -> TabMount {
        Arc::new(|id, kind| {
            plugin("tab-sessions", Inject::new(), move |ctx, _: &()| {
                let sessions = Sessions::tab(ctx.clone(), id);
                if kind == TabKind::Normal {
                    sessions.assign_ephemeral_id();
                }
                Ok(Some(ctx.provide(SESSIONS, sessions)?))
            })
        })
    }

    fn spec(name: &str) -> ToolSpec {
        ToolSpec {
            name: name.into(),
            description: format!("{name} tool"),
            parameters_json: "{}".into(),
        }
    }

    /// 来源页采样过一次：回 (来源页, 拍下的 fork 种子)。
    async fn sampled_source(dir: &std::path::Path) -> (Context, ForkSeed) {
        let root = Context::new();
        root.plugin(tabs(), TabsConfig::headless(mount()))
            .unwrap()
            .wait()
            .await
            .unwrap();
        let tabs = root.get::<Tabs>(TABS).unwrap();
        tabs.open().await.unwrap();
        let source = tabs.active_ctx();
        crate::enter_workspace(&source, dir).unwrap();
        let sessions = source.get::<Sessions>(SESSIONS).unwrap();
        sessions.append(LogEvent::User(UserMessage::from("帮我看看这个项目")));
        let sent = sessions.model_history();
        sessions.remember_head("PARENT SYSTEM @ 10:00", &[spec("bash")], sent.len());
        let head = sessions.fork_head().unwrap();
        let seed = ForkSeed {
            system: head.system,
            tools: head.tools,
            history: head.history,
            context: Seed::Fork,
            self_identity: true,
        };
        (source, seed)
    }

    /// 独立会话 fork（`task` 的 `detach`、`host.session_start` 的 fork）和 fork 出来的子代理一样：
    /// 冻结来源最近一次实际发出的系统提示和工具表、锁住抄来的历史前缀，首轮请求才和来源
    /// 逐字节一致（docs/SUBAGENT-FORK.md 第 5 节不变式 1）。以前只带历史，新会话自己重拼请求头。
    #[tokio::test]
    async fn a_forked_independent_session_freezes_the_sources_request_head() {
        // 新会话会落盘：`DOCK_HOME` 不隔离就写进本机真实的 ~/.dock/sessions（以前每跑一次
        // 留一条标题 branch、目录 .tmpXXXX 的会话）。
        let _env = dock_base::test_env::scoped().home();
        let dir = tempfile::tempdir().unwrap();
        let (source, seed) = sampled_source(dir.path()).await;
        let mut open = detach_open(seed.clone(), "branch", "去查一下 README", None);
        open.first = None; // 无头测试页没有会话入口；首条消息怎么送不在这条测的范围里。
        open.cwd = Some(dir.path().to_path_buf());
        let page = open_independent(&source, open).await.unwrap();
        let new = page.get::<Sessions>(SESSIONS).unwrap();
        assert_eq!(
            new.fixed_head(),
            Some((seed.system.clone(), seed.tools.clone())),
            "沿用来源拍下的请求头，不重拼"
        );
        assert_eq!(new.model_history(), seed.history, "历史是来源那次请求的");
        // 前缀锁住：前导提醒只能追加在尾部，不插到抄来的那条用户消息前面。
        new.insert_preamble(LogEvent::SystemReminder("后来的提醒".into()));
        let history = new.model_history();
        assert!(
            matches!(history.last(), Some(LogEvent::SystemReminder(r)) if r == "后来的提醒"),
            "{history:?}"
        );
        assert_eq!(history[..seed.history.len()], seed.history[..]);
        let saved = new.existing_session_dir().expect("独立会话落盘");
        assert!(
            // 路径本来就是按 dock_home() 拼的，比它没意义；比系统临时目录：隔离一没了，
            // 这里就是本机的 ~/.dock，不在临时目录下。
            saved.starts_with(std::env::temp_dir()),
            "要落在临时目录里的 DOCK_HOME，不碰本机的：{}",
            saved.display()
        );
    }

    /// 空白起步没有可沿用的前缀：照常自己拼请求头。
    #[tokio::test]
    async fn a_blank_independent_session_assembles_its_own_head() {
        let _env = dock_base::test_env::scoped().home();
        let dir = tempfile::tempdir().unwrap();
        let (source, mut seed) = sampled_source(dir.path()).await;
        seed.context = Seed::Empty;
        seed.history.clear();
        let mut open = detach_open(seed, "blank", "单独查一件事", None);
        assert!(open.head.is_none());
        open.first = None;
        open.cwd = Some(dir.path().to_path_buf());
        let page = open_independent(&source, open).await.unwrap();
        let new = page.get::<Sessions>(SESSIONS).unwrap();
        assert!(new.fixed_head().is_none());
        // 和 fork 那条一样：这页落盘也只落在隔离的 DOCK_HOME 里。
        let saved = new.disk_session_dir().expect("独立会话挂了盘");
        assert!(
            // 路径本来就是按 dock_home() 拼的，比它没意义；比系统临时目录：隔离一没了，
            // 这里就是本机的 ~/.dock，不在临时目录下。
            saved.starts_with(std::env::temp_dir()),
            "要落在临时目录里的 DOCK_HOME，不碰本机的：{}",
            saved.display()
        );
    }
}
