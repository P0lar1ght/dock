//! `host.session_*`：多会话原语的 Rhai 绑定，经 spine 的宿主扩展点登记，所有插件都能用。

use std::sync::Arc;

use rhai::{Dynamic, EvalAltResult, ImmutableString, Map};

use dock_spine::lineage::Seed;
use dock_spine::{RhaiExtension, RhaiHost};

use crate::{Orchestrator, StartSpec, ORCHESTRATOR};

type R<T> = Result<T, Box<EvalAltResult>>;

fn fail<T>(msg: String) -> R<T> {
    Err(msg.into())
}

fn orch(host: &RhaiHost) -> R<Arc<Orchestrator>> {
    host.plugin_ctx()
        .get::<Orchestrator>(ORCHESTRATOR)
        .ok_or_else(|| "orchestrator is not mounted; host.session_* is unavailable".into())
}

fn session_start(host: &mut RhaiHost, spec: Map) -> R<ImmutableString> {
    let orch = orch(host)?;
    let text = |key: &str| {
        spec.get(key)
            .and_then(|v| v.clone().into_string().ok())
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
    };
    let context = match text("context").as_deref() {
        None | Some("empty") => Seed::Empty,
        Some("fork") => Seed::Fork,
        Some(other) => {
            return fail(format!(
                "host.session_start: context must be \"fork\" or \"empty\", got {other:?}"
            ))
        }
    };
    let start = StartSpec {
        prompt: text("prompt").unwrap_or_default(),
        title: text("title"),
        from: text("from"),
        context,
        preset: text("preset"),
        cwd: text("cwd").map(std::path::PathBuf::from),
        by: host.plugin_id().to_string(),
    };
    let caller = host.page();
    let handle = tokio::runtime::Handle::try_current().map_err(|e| e.to_string())?;
    let id = tokio::task::block_in_place(|| handle.block_on(orch.start(&caller, start)))
        .map_err(|e| format!("host.session_start: {e}"))?;
    Ok(id.into())
}

fn session_send(host: &mut RhaiHost, id: ImmutableString, text: ImmutableString) -> R<()> {
    orch(host)?
        .send(id.as_str(), text.as_str())
        .map_err(|e| format!("host.session_send: {e}").into())
}

fn session_list(host: &mut RhaiHost) -> R<rhai::Array> {
    let opt = |v: Option<String>| v.map_or(Dynamic::UNIT, Into::into);
    Ok(orch(host)?
        .list()
        .into_iter()
        .map(|s| {
            let mut m = Map::new();
            m.insert("id".into(), s.id.into());
            m.insert("identity".into(), s.identity.into());
            m.insert("title".into(), s.title.into());
            m.insert("parent".into(), opt(s.parent));
            m.insert("root".into(), s.root.into());
            m.insert("status".into(), s.status.into());
            m.insert("started_by".into(), opt(s.started_by));
            m.insert("tokens".into(), (s.tokens as rhai::INT).into());
            Dynamic::from_map(m)
        })
        .collect())
}

fn session_stop_tree(host: &mut RhaiHost, id: ImmutableString, tree: bool) -> R<rhai::Array> {
    let stopped = orch(host)?
        .stop(id.as_str(), tree)
        .map_err(|e| format!("host.session_stop: {e}"))?;
    Ok(stopped.into_iter().map(Dynamic::from).collect())
}

fn session_stop(host: &mut RhaiHost, id: ImmutableString) -> R<rhai::Array> {
    session_stop_tree(host, id, false)
}

fn session_max_running(host: &mut RhaiHost, n: rhai::INT) -> R<()> {
    if n < 1 {
        return fail("host.session_max_running needs n >= 1".into());
    }
    orch(host)?.set_max_running(n as usize);
    Ok(())
}

/// 登记 `host.session_*` 的那组扩展。
pub(crate) fn extension() -> RhaiExtension {
    RhaiExtension {
        register: Arc::new(|engine: &mut rhai::Engine| {
            engine.register_fn("session_start", session_start);
            engine.register_fn("session_send", session_send);
            engine.register_fn("session_list", session_list);
            engine.register_fn("session_stop", session_stop);
            engine.register_fn("session_stop", session_stop_tree);
            engine.register_fn("session_max_running", session_max_running);
        }),
        builtins: vec![(
            "host.session_*".into(),
            "Multi-session primitives (dock-orchestrator, docs/SUBAGENT-FORK.md Orchestration): run other sessions side by side. session_start opens an independent session and sends prompt; spec: prompt, title?, from? (session id to branch from; default the page that triggered this script), context? (\"empty\" default | \"fork\": carry that session's conversation), preset? (empty only), cwd?. Its lineage records by: plugin and this plugin's id; the workspace policy (session/spawn) applies. Sessions started here run at most session_max_running at once (default 4); extra ones open right away with their first message queued. session_send queues behind a running turn or starts one on an idle session. session_list returns the open sessions: #{ id, identity, title, parent, root, status: queued|running|idle, started_by, tokens } — tokens is reported, not enforced: stop by policy. session_stop stops a session's current turn (its subagents too) and drops what is queued; tree: true also stops every open session branched from it. Returns the stopped ids. Open sessions only. Runtime only.".into(),
            vec![
                "host.session_start(spec: Map) -> String".into(),
                "host.session_send(id: String, text: String)".into(),
                "host.session_list() -> Array".into(),
                "host.session_stop(id: String) -> Array".into(),
                "host.session_stop(id: String, tree: bool) -> Array".into(),
                "host.session_max_running(n: i64)".into(),
            ],
        )],
    }
}
