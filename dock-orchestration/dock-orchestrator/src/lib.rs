//! `dock-orchestrator`：Orchestration 层的多会话控制面（docs/SUBAGENT-FORK.md 第 7 节，P5 / P7）。
//!
//! 多会话原语：起会话、给会话发消息、
//! 列出 / 停掉会话树、排队。**只是机制**——什么时候起、发什么、停哪棵，由插件（Rhai）定，
//! 所有插件都能用（`host.session_*`，见 `tools/dynamic_runner/rhai_host.rs`）。
//!
//! - **起**：平级的独立会话（[`open_independent`]），来源记 `by: plugin`、`task` 记插件 id；
//!   `fork` 带上来源会话最近一次请求的历史，`empty` 空白起步；照样过 `session/spawn` 工作区策略。
//! - **排队**：经这里起的会话同时在跑的有上限（[`DEFAULT_MAX_RUNNING`]）；满了新会话先开好页、
//!   第一条消息排着，前面的跑完一轮（`TurnEnd`）再送。
//! - **预算**：只报不管——[`SessionInfo::tokens`] 是它用掉的 token，到多少停由插件决定
//!   （和子代理「到点提醒不止损」同一个思路）。
//! - **树**：按来源（`lineage.parent`）连起来；停一棵就是停它和它下面所有开着的会话。
//!
//! 只认开着的会话（分页里的）；关掉的会话要先打开。
//!
//! 依赖方向：这里依赖 `dock-spine`（Harness），spine 不知道这里。Rhai 的 `host.session_*` 经 spine 的
//! 宿主扩展点（`"rhaiExtensions"`）登记，见 [`rhai`]。

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use cordis::{plugin, Context, Inject, Plugin};
use indexmap::IndexMap;

use dock_spine::lineage::{Origin, Seed};
use dock_spine::{
    open_independent, OpenIndependent as Open, PageTurnEnd, SessionRef, Sessions, Tabs, SESSIONS,
    SESSION_PORT, SESSION_TURN_END, TABS,
};

mod project_task;
mod rhai;

pub use project_task::tool_project_task;

/// Named `"orchestrator"`：[`Orchestrator`]。
pub const ORCHESTRATOR: &str = "orchestrator";

/// 经这里起的会话同时在跑的上限。
pub const DEFAULT_MAX_RUNNING: usize = 4;

/// 起一个会话要的东西。
#[derive(Clone, Debug, Default)]
pub struct StartSpec {
    pub prompt: String,
    pub title: Option<String>,
    /// 从哪个会话分出（落盘的会话 id）；`None` = 调用方那一页。
    pub from: Option<String>,
    pub context: Seed,
    /// 空白起步用哪个预设；`None` = 来源那一页此刻的。
    pub preset: Option<String>,
    pub cwd: Option<PathBuf>,
    /// 谁起的（插件 id），记进来源。
    pub by: String,
}

/// 一个开着的会话。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionInfo {
    pub id: String,
    /// 页身份（`main` / `main#N`）：钩子载荷里的 `identity` 就是它。
    pub identity: String,
    pub title: String,
    /// 来源里的父会话；根会话是 `None`。
    pub parent: Option<String>,
    pub root: String,
    /// `queued`（经这里起、第一条消息还排着）/ `running` / `idle`。
    pub status: &'static str,
    /// 经这里起的：哪个插件起的。
    pub started_by: Option<String>,
    /// 用掉的 token（输入 + 输出，含它的子代理）。
    pub tokens: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum State {
    Queued,
    Running,
    Idle,
}

#[derive(Debug)]
struct Started {
    by: String,
    state: State,
    pending: VecDeque<String>,
}

#[derive(Debug)]
struct Inner {
    max_running: usize,
    started: IndexMap<String, Started>,
}

/// Named `"orchestrator"`。
#[derive(Clone)]
pub struct Orchestrator {
    root: Context,
    inner: Arc<Mutex<Inner>>,
}

impl Orchestrator {
    pub fn new(root: Context) -> Self {
        Self {
            root,
            inner: Arc::new(Mutex::new(Inner {
                max_running: DEFAULT_MAX_RUNNING,
                started: IndexMap::new(),
            })),
        }
    }

    pub fn max_running(&self) -> usize {
        self.inner.lock().unwrap().max_running
    }

    /// 改同时在跑的上限（至少 1）。调大了顺手把排着的放出去。
    pub fn set_max_running(&self, n: usize) {
        self.inner.lock().unwrap().max_running = n.max(1);
        self.launch_queued();
    }

    fn tabs(&self) -> Result<Arc<Tabs>, String> {
        self.root
            .get::<Tabs>(TABS)
            .ok_or_else(|| "没有分页服务，用不了多会话原语".to_string())
    }

    /// 开着的、落过盘的那一页。
    pub fn page_of(&self, session: &str) -> Option<Context> {
        let tabs = self.tabs().ok()?;
        tabs.contexts().into_iter().find(|c| {
            c.get::<Sessions>(SESSIONS)
                .is_some_and(|s| s.live_session_id() == session)
        })
    }

    /// 起一个平级的独立会话，回它的 id。`caller` 是调用方那一页（`spec.from` 没给时从它分）。
    pub async fn start(&self, caller: &Context, spec: StartSpec) -> Result<String, String> {
        let prompt = spec.prompt.trim().to_string();
        if prompt.is_empty() {
            return Err("prompt 不能为空".into());
        }
        let source = match spec.from.as_deref() {
            Some(id) => self
                .page_of(id)
                .ok_or_else(|| format!("会话 {id} 没有开着"))?,
            None => caller.clone(),
        };
        // fork：带上来源最近一次请求的头和那次的历史（新会话冻结这份头，前缀和来源一致）；
        // 来源还没采样过（或历史被压缩 / 撤回改短了）就只带历史，新会话自己拼请求头。
        let (head, history) = match spec.context {
            Seed::Fork => {
                let sessions = source
                    .get::<Sessions>(SESSIONS)
                    .ok_or("来源那一页没有会话")?;
                match sessions.fork_head() {
                    Some(h) => (Some((h.system, h.tools)), h.history),
                    None => (None, sessions.model_history()),
                }
            }
            Seed::Empty => (None, Vec::new()),
        };
        if spec.context == Seed::Fork && spec.preset.is_some() {
            return Err("fork 沿用来源会话的预设，preset 只对 empty 起效".into());
        }
        let run_now = {
            let inner = self.inner.lock().unwrap();
            running(&inner) < inner.max_running
        };
        let title = spec
            .title
            .clone()
            .filter(|t| !t.trim().is_empty())
            .unwrap_or_else(|| prompt.chars().take(24).collect());
        let page = open_independent(
            &source,
            Open {
                context: spec.context,
                head,
                history,
                title,
                first: run_now.then(|| prompt.clone()),
                by: Origin::Plugin,
                task: Some(spec.by.clone()),
                preset: spec.preset.clone(),
                cwd: spec.cwd.clone(),
            },
        )
        .await?;
        let id = page
            .get::<Sessions>(SESSIONS)
            .map(|s| s.live_session_id())
            .unwrap_or_default();
        if id.is_empty() {
            return Err("新会话没落盘".into());
        }
        self.inner.lock().unwrap().started.insert(
            id.clone(),
            Started {
                by: spec.by,
                state: if run_now {
                    State::Running
                } else {
                    State::Queued
                },
                pending: if run_now {
                    VecDeque::new()
                } else {
                    VecDeque::from([prompt])
                },
            },
        );
        Ok(id)
    }

    /// 给一个开着的会话发一条消息：在跑就排在它后面，闲着就开一轮。经这里起、还排着的会话，
    /// 消息跟在第一条后面一起等。
    pub fn send(&self, session: &str, text: &str) -> Result<(), String> {
        let text = text.trim();
        if text.is_empty() {
            return Err("消息不能为空".into());
        }
        {
            let mut inner = self.inner.lock().unwrap();
            if let Some(s) = inner.started.get_mut(session) {
                if s.state == State::Queued {
                    s.pending.push_back(text.to_string());
                    return Ok(());
                }
                s.state = State::Running;
            }
        }
        let page = self
            .page_of(session)
            .ok_or_else(|| format!("会话 {session} 没有开着"))?;
        let port = page
            .get::<SessionRef>(SESSION_PORT)
            .ok_or("那一页没有会话入口")?;
        port.submit(text.to_string(), false);
        Ok(())
    }

    /// 开着的会话（落过盘的），按分页顺序。
    pub fn list(&self) -> Vec<SessionInfo> {
        let Ok(tabs) = self.tabs() else {
            return Vec::new();
        };
        let inner = self.inner.lock().unwrap();
        tabs.contexts()
            .into_iter()
            .filter_map(|page| {
                let sessions = page.get::<Sessions>(SESSIONS)?;
                let id = sessions.live_session_id();
                if id.is_empty() {
                    return None;
                }
                let lineage = sessions.lineage();
                let started = inner.started.get(&id);
                let working = page
                    .get::<SessionRef>(SESSION_PORT)
                    .is_some_and(|p| p.working());
                let status = match started.map(|s| &s.state) {
                    Some(State::Queued) => "queued",
                    _ if working => "running",
                    Some(State::Running) => "running",
                    _ => "idle",
                };
                let totals = sessions.ledger().totals;
                Some(SessionInfo {
                    identity: sessions.identity().to_string(),
                    title: sessions.live_title().unwrap_or_default(),
                    parent: lineage.as_ref().map(|l| l.parent.clone()),
                    root: lineage
                        .as_ref()
                        .map(|l| l.root.clone())
                        .filter(|r| !r.is_empty())
                        .unwrap_or_else(|| id.clone()),
                    status,
                    started_by: started.map(|s| s.by.clone()),
                    tokens: totals.input_tokens + totals.output_tokens,
                    id,
                })
            })
            .collect()
    }

    /// `session` 和它下面（按来源连起来）所有开着的会话，`session` 在最前。
    pub fn tree(&self, session: &str) -> Vec<String> {
        let all = self.list();
        let mut out = vec![session.to_string()];
        let mut i = 0;
        while i < out.len() {
            let here = out[i].clone();
            for s in &all {
                if s.parent.as_deref() == Some(here.as_str()) && !out.contains(&s.id) {
                    out.push(s.id.clone());
                }
            }
            i += 1;
        }
        out.retain(|id| all.iter().any(|s| &s.id == id));
        out
    }

    /// 停一个会话（`tree` 时连它下面的一起停）：在跑的这一轮停下（同用户点停止，子代理跟着停），
    /// 排着的消息丢掉。会话本身不关。回停了哪些。
    pub fn stop(&self, session: &str, tree: bool) -> Result<Vec<String>, String> {
        let targets = if tree {
            self.tree(session)
        } else if self.page_of(session).is_some() {
            vec![session.to_string()]
        } else {
            Vec::new()
        };
        if targets.is_empty() {
            return Err(format!("会话 {session} 没有开着"));
        }
        {
            let mut inner = self.inner.lock().unwrap();
            for id in &targets {
                if let Some(s) = inner.started.get_mut(id) {
                    s.pending.clear();
                    s.state = State::Idle;
                }
            }
        }
        for id in &targets {
            if let Some(port) = self
                .page_of(id)
                .and_then(|p| p.get::<SessionRef>(SESSION_PORT))
            {
                // 已经交给那一页、排在这一轮后面的消息也丢掉（停了就别再接着跑）。
                while port.take_queued(None).is_some() {}
                port.cancel();
            }
        }
        self.launch_queued();
        Ok(targets)
    }

    /// 那一页跑完一轮：经这里起的会话记成闲着，腾出的名额放排着的会话出去。
    fn on_turn_end(&self, page_identity: &str) {
        let Some(page) = self.tabs().ok().and_then(|t| {
            t.contexts().into_iter().find(|c| {
                c.get::<Sessions>(SESSIONS)
                    .is_some_and(|s| s.identity() == page_identity)
            })
        }) else {
            return;
        };
        let Some(id) = page.get::<Sessions>(SESSIONS).map(|s| s.live_session_id()) else {
            return;
        };
        let more = page
            .get::<SessionRef>(SESSION_PORT)
            .is_some_and(|p| p.has_queued());
        {
            let mut inner = self.inner.lock().unwrap();
            match inner.started.get_mut(&id) {
                Some(s) if s.state == State::Running && !more => s.state = State::Idle,
                _ => return,
            }
        }
        self.launch_queued();
    }

    /// 有空名额就按起的先后放排着的会话出去。
    fn launch_queued(&self) {
        loop {
            let next = {
                let mut inner = self.inner.lock().unwrap();
                if running(&inner) >= inner.max_running {
                    return;
                }
                let Some((id, s)) = inner
                    .started
                    .iter_mut()
                    .find(|(_, s)| s.state == State::Queued)
                else {
                    return;
                };
                s.state = State::Running;
                (id.clone(), std::mem::take(&mut s.pending))
            };
            let (id, pending) = next;
            let Some(port) = self
                .page_of(&id)
                .and_then(|p| p.get::<SessionRef>(SESSION_PORT))
            else {
                // 那一页已经关了：这一条作废，接着放下一个。
                self.inner.lock().unwrap().started.shift_remove(&id);
                continue;
            };
            for text in pending {
                port.submit(text, false);
            }
        }
    }
}

fn running(inner: &Inner) -> usize {
    inner
        .started
        .values()
        .filter(|s| s.state == State::Running)
        .count()
}

/// 挂 `"orchestrator"`，盯着各页的回合结束（放排着的会话出去），并把 `host.session_*` 登记进
/// Rhai 宿主的扩展点。
pub fn orchestrator() -> Plugin {
    plugin(
        "orchestrator",
        Inject::from([dock_spine::RHAI_EXTENSIONS]),
        |ctx, _: &()| {
            let orch = Orchestrator::new(ctx.clone());
            let d = ctx.provide(ORCHESTRATOR, orch)?;
            let root = ctx.clone();
            let listen = ctx.on(SESSION_TURN_END, move |end: &PageTurnEnd| {
                // 别在发事件的那一拍回头去锁各页的会话：放到下一拍。
                let root = root.clone();
                let page = end.page.to_string();
                tokio::spawn(async move {
                    if let Some(orch) = root.get::<Orchestrator>(ORCHESTRATOR) {
                        orch.on_turn_end(&page);
                    }
                });
            })?;
            let ext = ctx
                .get::<dock_spine::RhaiExtensions>(dock_spine::RHAI_EXTENSIONS)
                .map(|e| e.add(rhai::extension()));
            ctx.effect("orchestrator.turn-end", |scope| {
                scope.own(listen);
                if let Some(ext) = ext {
                    scope.own(ext);
                }
                Ok(())
            })?;
            Ok(Some(d))
        },
    )
}
