//! Named `"views"`：harness 状态的只读投影，给插件看（Rhai 里是 `host.view(name)`，
//! docs/HARNESS-POLICY.md 第 4 节）。
//!
//! 一份视图 = 名字 + 「给定这一页，投影出一个 JSON」的函数。函数在调用时按这一页
//! live-lookup 它要的服务，所以不关住任何 `Arc`；服务没挂（或这一页没有）就是 `None`，
//! 脚本里拿到 `()`。只读：要改状态走工具，照样过权限门。
//!
//! 内置的几份在这里登记：`session`、`todos`、`goal`，以及自带策略插件拼上下文要的原料——
//! `preset`（人设、协作方式）、`instructions`、`memory`、`chat`、`skills`、`workflows`、
//! `roster`、`team`、`mcp`（docs/HARNESS-POLICY.md）；spine 之外的 crate 拿
//! `ctx.get::<Views>(VIEWS)` 再 [`Views::register`] 加自己的。

use std::sync::{Arc, Mutex};

use cordis::{plugin, Context, Disposable, Inject, Plugin};
use indexmap::IndexMap;
use serde_json::{json, Value};

use crate::agent::presets::AgentPresets;
use crate::host::settings::AppSettings;
use crate::names::{AGENT_PRESETS, GOAL, SESSIONS, SETTINGS, TODOS, VIEWS};
use crate::session::log::Sessions;
use dock_base::types::LogEvent;

type ViewFn = Arc<dyn Fn(&Context) -> Option<Value> + Send + Sync>;

/// 视图登记表。按名字查，同名后登记的盖不住先登记的（报错）。
#[derive(Clone, Default)]
pub struct Views {
    inner: Arc<Mutex<IndexMap<String, ViewFn>>>,
}

impl Views {
    /// 登记一份视图；回的 Disposable 撤掉它。
    pub fn register(
        &self,
        name: &str,
        view: impl Fn(&Context) -> Option<Value> + Send + Sync + 'static,
    ) -> cordis::Result<Disposable> {
        {
            let mut inner = self.inner.lock().unwrap();
            if inner.contains_key(name) {
                return Err(cordis::Error::plugin(format!("视图 {name} 已经登记过")));
            }
            inner.insert(name.to_string(), Arc::new(view));
        }
        let inner = self.inner.clone();
        let name = name.to_string();
        Ok(Disposable::from_fn(move || {
            inner.lock().unwrap().shift_remove(&name);
        }))
    }

    /// 视图 `name` 在页 `exec` 上的投影。`None` = 没这份视图，或这一页没有它要的状态。
    pub fn read(&self, name: &str, exec: &Context) -> Option<Value> {
        // 先把函数拿出锁再调：投影里可能又去查别的视图。
        let view = self.inner.lock().unwrap().get(name).cloned()?;
        view(exec)
    }

    pub fn has(&self, name: &str) -> bool {
        self.inner.lock().unwrap().contains_key(name)
    }

    /// 登记过的视图名，按登记先后。
    pub fn names(&self) -> Vec<String> {
        self.inner.lock().unwrap().keys().cloned().collect()
    }
}

/// 这一页的会话：身份、是不是主会话、工作目录、预设、模型、窗口、已有几轮。
fn session_view(exec: &Context) -> Option<Value> {
    let sessions = exec.get::<Sessions>(SESSIONS)?;
    let space = sessions.space();
    let preset = exec.get::<AgentPresets>(AGENT_PRESETS).map(|p| {
        let current = p.current();
        json!({ "id": p.current_id(), "name": current.name })
    });
    let model = exec.get::<AppSettings>(SETTINGS).map(|s| s.model());
    let turns = sessions.with_log(|events, _| {
        events
            .iter()
            .filter(|e| matches!(e, LogEvent::User(_)))
            .count()
    });
    Some(json!({
        "identity": sessions.identity(),
        "main": sessions.is_main(),
        "session": sessions.live_session_id(),
        "cwd": crate::session::cwd::session_cwd(exec).display().to_string(),
        "root": space.root.display().to_string(),
        "home": space.home.display().to_string(),
        "preset": preset,
        "model": model,
        "window": sessions.usage().window,
        "turns": turns,
    }))
}

/// 这一页的待办：每条的内容、状态、优先级，加上统计和修订号（清单每改一次加一）。
fn todos_view(exec: &Context) -> Option<Value> {
    let todos = exec.get::<crate::tools::todo_write::Todos>(TODOS)?;
    let items: Vec<Value> = todos
        .snapshot()
        .into_iter()
        .map(|(id, item)| {
            json!({
                "id": id,
                "content": item.content,
                "status": item.status,
                "priority": item.priority,
            })
        })
        .collect();
    let stats = todos.stats();
    Some(json!({
        "items": items,
        "total": stats.total(),
        "open": stats.open(),
        "settled": stats.settled(),
        "revision": todos.revision(),
    }))
}

/// 这一页的目标：在不在跑、标题、进展、用了几次请求、跑了多久。
fn goal_view(exec: &Context) -> Option<Value> {
    let goal = exec.get::<crate::tools::goal::Goal>(GOAL)?;
    Some(json!({
        "active": goal.active(),
        "paused": goal.paused(),
        "present": goal.present(),
        "completed": goal.completed(),
        "objective": goal.title(),
        "status": goal.status(),
        "requests": goal.requests(),
        "elapsed_ms": goal.elapsed().as_millis() as u64,
        "owner": goal.external_owner(),
    }))
}

/// 挂 `"views"`，登记内置的几份。
pub fn views() -> Plugin {
    plugin("views", Inject::new(), |ctx, _: &()| {
        let views = Views::default();
        let owned = vec![
            views.register("session", session_view)?,
            views.register("todos", todos_view)?,
            views.register("goal", goal_view)?,
            views.register("preset", |exec| {
                Some(exec.get::<AgentPresets>(AGENT_PRESETS)?.view())
            })?,
            views.register("instructions", crate::prompt::project_instructions::view)?,
            views.register("memory", crate::tools::memory::view)?,
            views.register("chat", crate::tools::project_task::view)?,
            views.register("skills", crate::tools::skills::view)?,
            views.register("workflows", crate::tools::workflow::view)?,
            views.register("roster", crate::tools::task::roster_view)?,
            views.register("team", crate::tools::task::team_view)?,
            views.register("mcp", crate::tools::mcp::view)?,
        ];
        let provided = ctx.provide(VIEWS, views)?;
        crate::prompt::context_book::own_sections(ctx, owned)?;
        Ok(Some(provided))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn register_read_and_dispose() {
        let views = Views::default();
        let d = views.register("x", |_| Some(json!({ "n": 1 }))).unwrap();
        assert!(views.register("x", |_| None).is_err(), "同名不能盖");
        let ctx = Context::new();
        assert_eq!(views.read("x", &ctx), Some(json!({ "n": 1 })));
        assert_eq!(views.read("nope", &ctx), None);
        d.dispose_sync();
        assert!(!views.has("x"));
    }

    /// 内置的 `session` 视图按页取：身份、主会话、轮数都是这一页的。
    #[tokio::test]
    async fn session_view_reads_the_page() {
        let root = Context::new();
        crate::install_without_llm(&root).await.unwrap();
        let views = root.require::<Views>(VIEWS).unwrap();
        let sessions = root.require::<Sessions>(SESSIONS).unwrap();
        sessions.append(LogEvent::User("你好".to_string().into()));
        let v = views.read("session", &root).expect("session view");
        assert_eq!(v["main"], json!(true));
        assert_eq!(v["turns"], json!(1));
        assert_eq!(v["identity"], json!(sessions.identity()));
        assert_eq!(views.read("todos", &root), None, "没挂待办就没有");
    }
}
