//! `memory/*`：记忆图谱与笔记管理（GUI 的「记忆」页）。
//!
//! 记忆笔记是 `$DOCK_HOME/memory/` 下的 Markdown，笔记之间用 `[[文件名]]` 互相链接。
//! 这里把它投成一张图（笔记是点、链接是边、内容相近的是「建议」边），并提供在界面里
//! 管理笔记的方法。引擎在 `dock-memory`（[`dock_memory::graph`] / [`dock_memory::notes`]）。
//!
//! **全部只认受信连接**：记忆是跨项目的私人内容，配对来的网页不能读、更不能改。
//! 记忆功能关着（`[memory] enabled = false`）也能看、能改——文件就在盘上，开关管的是
//! agent 用不用它（回包里的 `enabled` / `forcedOff` 给界面画提示）。
//!
//! 笔记 id 是 `<scope>/<相对路径>`（`global/topics/prefs.md`、
//! `workspace-dock-b4be1135/observations/_inbox/flush-….md`），`scope` 就是记忆目录下
//! 那一层的目录名。
//!
//! - `memory/graph { cwd? | threadId?, scopes?, similar? }` → `{ enabled, forcedOff, home,
//!   currentScope, scopes[], notes[], edges[], unresolved[], similarSkipped }`。
//!   `scopes`：`"current"`（默认：全局 + `cwd` / `threadId` 那个项目）、`"all"`，或点名的
//!   scope id 数组。`edges[].kind`：`link`（正文里的 `[[…]]`，有方向）/ `similar`
//!   （内容相近、还没链上，`score` 0–1）；`similar: false` 不算相似度。`unresolved` 是指向
//!   不存在的笔记的链接。只读，不建目录。
//! - `memory/search { query, cwd? | threadId?, scopes?, limit? }` → `{ hits: [{ id, line,
//!   snippet }] }`：按内容找（每个词都要出现），范围同 `memory/graph`。
//! - `memory/note/get { id, scopes?, cwd? | threadId? }` → `{ note, links: { outgoing[],
//!   backlinks[], unresolved[], targets[] } }`：全文 + `hash` + 出链 / 反链（带链接所在的
//!   那一行）；`targets` 是正文里每种 `[[写法]]` 指向的笔记 id（悬空为 `null`）。
//! - `memory/note/save { id, text, baseHash? }` → `{ note }`：`baseHash` 对不上回 `conflict`。
//! - `memory/note/create { scope, kind, title, text? }` → `{ note }`：文件名取自标题。
//! - `memory/note/rename { id, title?, name? }` → `{ note, oldId, relinked[] }`：`title` 换
//!   正文的一级标题，`name` 换文件名；指向它的链接跟着改写。
//! - `memory/note/move { id, scope?, kind? }` → `{ note, oldId, relinked[] }`：挪到别的
//!   scope / 观察升为主题。
//! - `memory/note/forget { id, hash }` → `{ archivedTo }`：归档 + 墓碑（同 `/memory` 的遗忘）。
//! - `memory/link { from, to }` / `memory/unlink { from, to | target }` → `{ note, changed }`：
//!   在 `from` 里加 / 去掉指向 `to` 的链接；`target` 是悬空链接里写的名字。
//! - 推送 `memory/changed {}`（连接级，只推受信连接）：有笔记变了（不管是界面、agent 还是
//!   外部编辑器改的），合并在 [`CHANGE_DEBOUNCE`] 内。第一次 `memory/graph` 之后才在后台开始
//!   监听（不拖这次请求），起好了推一次；那时记忆目录还没建（还没用过记忆）就每 [`DIR_POLL`]
//!   看一次，建出来再开始监听。
//!
//! 错误码：`invalid_params`、`not_found`、`read_only`（嵌套目录 / 旧版平铺的观察）、
//! `conflict`（期间被改过）、`too_large`、`write_failed`。

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use serde_json::{json, Value};

use cordis::{plugin, Context, Disposable, Inject, Plugin};
use dock_memory::graph::{
    build_graph, note_links, search_notes, GraphQuery, LinkedNote, ScopeSelection,
};
use dock_memory::notes::{self, LinkChange, LinkTarget, NoteContent, NoteError, Relocated};
use dock_memory::similarity::SimilarConfig;
use dock_memory::vault::{
    scope_label, workspace_scope_id, LoadedNote, MemoryVault, NoteEntry, NoteKind, VaultError,
    GLOBAL_SCOPE_ID,
};
use dock_memory::{AccessError, MemoryChangeWatcher, MemoryScope};
use dock_spine::{session_cwd, Memory, MEMORY};

use crate::handle::GatewayHandle;
use crate::methods::{method, register_methods, GatewayMethods, MethodPolicy, GATEWAY_METHODS};
use crate::protocol::{self, RpcError};
use crate::threads;

/// 文件变动合并成一次推送的间隔：一次保存会连着触发好几个文件事件
/// （临时文件换上去、`MEMORY.md` 重新生成、改名时被改写的反链）。
const CHANGE_DEBOUNCE: Duration = Duration::from_millis(250);
/// 记忆目录还没建时，多久看一次它出来了没有。
const DIR_POLL: Duration = Duration::from_secs(2);

const SEARCH_DEFAULT: usize = 50;
const SEARCH_MAX: usize = 200;

/// 记忆这一块：把 `memory/*` 登记进网关的方法表。都读盘（`memory/graph` 还可能跑一次
/// git 算工作区 slug），放到连接锁外跑。
pub fn gateway_memory() -> Plugin {
    plugin(
        "gateway.memory",
        Inject::from([GATEWAY_METHODS]),
        |ctx, _: &()| {
            let policy = MethodPolicy {
                detached: true,
                trusted_only: true,
                opens_thread: false,
            };
            let feed = Arc::new(ChangeFeed::default());
            let graph_feed = feed.clone();
            register_methods(
                ctx,
                vec![
                    (
                        protocol::MEMORY_GRAPH,
                        policy,
                        method(move |gw, params| {
                            let feed = graph_feed.clone();
                            async move { graph(&gw, params, &feed).await }
                        }),
                    ),
                    (
                        protocol::MEMORY_SEARCH,
                        policy,
                        method(|gw, params| async move { search(&gw, params).await }),
                    ),
                    (
                        protocol::MEMORY_NOTE_GET,
                        policy,
                        method(|gw, params| async move { note_get(&gw, params).await }),
                    ),
                    (
                        protocol::MEMORY_NOTE_SAVE,
                        policy,
                        method(
                            |_, params| async move { blocking(move || note_save(&params)).await },
                        ),
                    ),
                    (
                        protocol::MEMORY_NOTE_CREATE,
                        policy,
                        method(
                            |_, params| async move { blocking(move || note_create(&params)).await },
                        ),
                    ),
                    (
                        protocol::MEMORY_NOTE_RENAME,
                        policy,
                        method(
                            |_, params| async move { blocking(move || note_rename(&params)).await },
                        ),
                    ),
                    (
                        protocol::MEMORY_NOTE_MOVE,
                        policy,
                        method(
                            |_, params| async move { blocking(move || note_move(&params)).await },
                        ),
                    ),
                    (
                        protocol::MEMORY_NOTE_FORGET,
                        policy,
                        method(
                            |_, params| async move { blocking(move || note_forget(&params)).await },
                        ),
                    ),
                    (
                        protocol::MEMORY_LINK,
                        policy,
                        method(|_, params| async move { blocking(move || link(&params)).await }),
                    ),
                    (
                        protocol::MEMORY_UNLINK,
                        policy,
                        method(|_, params| async move { blocking(move || unlink(&params)).await }),
                    ),
                ],
            )?;
            ctx.effect("gateway.memory.changes", move |scope| {
                scope.own(Disposable::from_fn(move || feed.stop()));
                Ok(())
            })?;
            Ok(None)
        },
    )
}

/// 笔记变动 → `memory/changed`。监听和转发任务都是第一次有人看图时才起：只用 TUI 的
/// 进程不为它开文件监听。
struct ChangeFeed {
    running: Mutex<Option<Running>>,
    start: StartWatcher,
    /// 第几次起监听：停了又起时，上一次还没收尾的启动认得出自己过时了，不覆盖新的。
    generation: AtomicU64,
}

/// 推一次 `memory/changed`。
type Notify = Arc<dyn Fn() + Send + Sync>;

/// 开始监听一个目录，有变动就调回调；起不来是 `None`。返回的东西活着就一直监听。
/// 会阻塞：macOS 上要等 `fseventsd` 登记好监听流，平时约半秒，机器忙时能到好几秒。
type StartWatcher =
    Arc<dyn Fn(&Path, Box<dyn Fn() + Send + 'static>) -> Option<Box<dyn Send>> + Send + Sync>;

impl Default for ChangeFeed {
    fn default() -> Self {
        Self::with_starter(Arc::new(|home, on_change| {
            MemoryChangeWatcher::start(home, on_change).map(|w| Box::new(w) as Box<dyn Send>)
        }))
    }
}

enum Running {
    /// 正在起监听：记忆目录还没建（还没用过记忆）就先等它出现，然后在阻塞线程上起。
    /// `generation` 是这次启动的代次（[`ChangeFeed::generation`]）。
    Starting {
        generation: u64,
        task: tokio::task::JoinHandle<()>,
    },
    Watching {
        _watcher: Box<dyn Send>,
        pump: tokio::task::JoinHandle<()>,
    },
}

impl ChangeFeed {
    fn with_starter(start: StartWatcher) -> Self {
        Self {
            running: Mutex::default(),
            start,
            generation: AtomicU64::new(0),
        }
    }

    /// 开始监听 `home`（记忆目录），马上返回：起监听在后台跑，看图的这次请求不等它
    /// （macOS 上起监听要等 `fseventsd`，机器忙时好几秒，以前会把 `memory/graph` 拖到超时）。
    ///
    /// 目录还不存在就在后台等它出现：空的记忆页一直开着、agent 随后写出第一批笔记，
    /// 界面也要能就地更新，不能等下一次看图。监听起好之后推一次：这次看图读完笔记到
    /// 监听生效之间改的，界面靠这一次重拉补上；目录是等出来的也推一次（里面可能已经有
    /// 笔记了）。起不来（比如监听数到了上限）就作罢，下一次看图再试。
    fn ensure_running(self: &Arc<Self>, home: &Path, notify: Notify) {
        let mut running = self.running.lock().unwrap();
        if running.is_some() {
            return;
        }
        let feed: Weak<Self> = Arc::downgrade(self);
        let start = self.start.clone();
        let home = home.to_path_buf();
        let generation = self.generation.fetch_add(1, Ordering::SeqCst) + 1;
        let task = tokio::spawn(async move {
            let waited = !home.is_dir();
            while !home.is_dir() {
                tokio::time::sleep(DIR_POLL).await;
            }
            let signal = Arc::new(tokio::sync::Notify::new());
            let wake = signal.clone();
            let watcher = tokio::task::spawn_blocking(move || {
                start(&home, Box::new(move || wake.notify_one()))
            })
            .await
            .ok()
            .flatten();
            let Some(feed) = feed.upgrade() else {
                return;
            };
            let mut running = feed.running.lock().unwrap();
            // 期间被停了（插件卸载），或停了之后又起了一次：这次启动过时了，不装上，
            // 监听随 `watcher` 一起丢掉。
            let current = matches!(
                *running,
                Some(Running::Starting { generation: g, .. }) if g == generation
            );
            if !current {
                return;
            }
            let started = watcher.is_some();
            *running = watcher.map(|watcher| Running::Watching {
                _watcher: watcher,
                pump: tokio::spawn(pump(signal, notify.clone())),
            });
            drop(running);
            if started || waited {
                notify();
            }
        });
        *running = Some(Running::Starting { generation, task });
    }

    fn stop(&self) {
        match self.running.lock().unwrap().take() {
            Some(Running::Watching { pump, .. }) => pump.abort(),
            Some(Running::Starting { task, .. }) => task.abort(),
            None => {}
        }
    }
}

/// 有笔记变了就（合并一阵后）`notify`。
async fn pump(signal: Arc<tokio::sync::Notify>, notify: Notify) {
    loop {
        signal.notified().await;
        // 等这一阵写完再推：期间再来的事件并进下一次。
        tokio::time::sleep(CHANGE_DEBOUNCE).await;
        notify();
    }
}

/// 推给受信连接。方法表在推送时现取，不把它关进任务里。
fn push_changed(ctx: &Context) -> Notify {
    let live = ctx.clone();
    Arc::new(move || {
        if let Some(table) = live.get::<GatewayMethods>(GATEWAY_METHODS) {
            table.notify_trusted(protocol::MEMORY_CHANGED, json!({}));
        }
    })
}

async fn blocking(
    work: impl FnOnce() -> Result<Value, RpcError> + Send + 'static,
) -> Result<Value, RpcError> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|e| RpcError::app("internal", format!("记忆操作没跑完：{e}")))?
}

fn text<'a>(params: &'a Value, key: &str) -> Option<&'a str> {
    params
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

fn required<'a>(params: &'a Value, key: &str) -> Result<&'a str, RpcError> {
    text(params, key).ok_or_else(|| RpcError::invalid_params(format!("{key} is required")))
}

/// 「当前项目」的目录：`threadId` 取那一页的 cwd，否则用 `cwd`（绝对路径）。都没有就是
/// 没有当前项目（只看全局）。
///
/// `cwd` 不要求是有会话的项目：侧栏里刚加、还没开过会话的项目也该能看它的记忆。它只
/// 用来算工作区 slug，而且这些方法只给受信连接。
fn project_dir(gateway: &GatewayHandle, params: &Value) -> Result<Option<PathBuf>, RpcError> {
    if let Some(thread) = text(params, "threadId") {
        return Ok(Some(session_cwd(&threads::resolve(gateway, thread)?.ctx)));
    }
    match text(params, "cwd") {
        None => Ok(None),
        Some(raw) => {
            let path = PathBuf::from(raw);
            if !path.is_absolute() {
                return Err(RpcError::invalid_params("cwd 必须是绝对路径"));
            }
            Ok(Some(path))
        }
    }
}

fn selection(params: &Value) -> Result<ScopeSelection, RpcError> {
    match params.get("scopes") {
        None | Some(Value::Null) => Ok(ScopeSelection::Current),
        Some(Value::String(s)) if s == "current" => Ok(ScopeSelection::Current),
        Some(Value::String(s)) if s == "all" => Ok(ScopeSelection::All),
        Some(Value::Array(ids)) => ids
            .iter()
            .map(|id| id.as_str().map(str::to_string))
            .collect::<Option<Vec<_>>>()
            .map(ScopeSelection::Only)
            .ok_or_else(|| RpcError::invalid_params("scopes 数组里只能是 scope id")),
        Some(_) => Err(RpcError::invalid_params(
            "scopes 是 \"current\"、\"all\" 或 scope id 数组",
        )),
    }
}

/// 图上放哪些笔记：解析 `scopes` 与当前项目。算 slug 要跑 git，调用方放在阻塞线程里。
fn query_of(project: Option<PathBuf>, selection: ScopeSelection, similar: bool) -> GraphQuery {
    GraphQuery {
        current_workspace: project
            .map(|dir| workspace_scope_id(&dock_memory::workspace_slug(&dir))),
        selection,
        similar: SimilarConfig {
            per_note: if similar {
                SimilarConfig::default().per_note
            } else {
                0
            },
            ..SimilarConfig::default()
        },
    }
}

async fn graph(
    gateway: &GatewayHandle,
    params: Value,
    feed: &Arc<ChangeFeed>,
) -> Result<Value, RpcError> {
    let project = project_dir(gateway, &params)?;
    let selection = selection(&params)?;
    let similar = params
        .get("similar")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    // 开关状态看记忆服务（含会话里临时切的）；没挂就看配置。
    let (enabled, forced_off) = match gateway.ctx().get::<Memory>(MEMORY) {
        Some(memory) => (memory.enabled(), memory.config().force_disabled),
        None => {
            let config = dock_base::config::load_memory_config();
            (
                config.enabled && !config.force_disabled,
                config.force_disabled,
            )
        }
    };
    let vault = MemoryVault::open_default();
    feed.ensure_running(vault.home(), push_changed(gateway.ctx()));
    blocking(move || {
        let query = query_of(project, selection, similar);
        let graph = build_graph(&vault, &query);
        Ok(json!({
            "enabled": enabled,
            "forcedOff": forced_off,
            "home": vault.home().display().to_string(),
            "currentScope": query.current_workspace,
            "scopes": graph.scopes.iter().map(|scope| json!({
                "id": scope.id,
                "kind": scope_kind(scope.scope),
                "label": scope_label(&scope.id),
                "current": scope.current,
                "selected": scope.selected,
                "topics": scope.topics,
                "observations": scope.observations,
            })).collect::<Vec<_>>(),
            "notes": graph.notes.iter().map(loaded_json).collect::<Vec<_>>(),
            "edges": graph.edges.iter().map(|edge| json!({
                "source": edge.source,
                "target": edge.target,
                "kind": edge.kind.as_str(),
                "score": edge.score,
            })).collect::<Vec<_>>(),
            "unresolved": graph.unresolved.iter().map(|link| json!({
                "source": link.source,
                "target": link.target,
            })).collect::<Vec<_>>(),
            "similarSkipped": graph.similar_skipped,
        }))
    })
    .await
}

/// `scopes` 选中的那几个 scope 的笔记（连正文）。
fn load_selected(vault: &MemoryVault, query: &GraphQuery) -> Vec<LoadedNote> {
    let on_disk = vault.scope_ids();
    let selected: Vec<String> = match &query.selection {
        ScopeSelection::All => on_disk,
        ScopeSelection::Only(ids) => on_disk.into_iter().filter(|id| ids.contains(id)).collect(),
        ScopeSelection::Current => on_disk
            .into_iter()
            .filter(|id| {
                id == GLOBAL_SCOPE_ID || Some(id.as_str()) == query.current_workspace.as_deref()
            })
            .collect(),
    };
    vault.load(&selected)
}

async fn search(gateway: &GatewayHandle, params: Value) -> Result<Value, RpcError> {
    let project = project_dir(gateway, &params)?;
    let selection = selection(&params)?;
    let query_text = required(&params, "query")?.to_string();
    let limit = params
        .get("limit")
        .and_then(Value::as_u64)
        .map(|n| n as usize)
        .unwrap_or(SEARCH_DEFAULT)
        .clamp(1, SEARCH_MAX);
    blocking(move || {
        let vault = MemoryVault::open_default();
        let notes = load_selected(&vault, &query_of(project, selection, false));
        let hits: Vec<Value> = search_notes(&notes, &query_text, limit)
            .into_iter()
            .map(|hit| json!({ "id": hit.id, "line": hit.line, "snippet": hit.snippet }))
            .collect();
        Ok(json!({ "hits": hits }))
    })
    .await
}

async fn note_get(gateway: &GatewayHandle, params: Value) -> Result<Value, RpcError> {
    let project = project_dir(gateway, &params)?;
    // 反链默认在所有项目里找：别的项目引用了它也该看得到。
    let selection = match params.get("scopes") {
        None | Some(Value::Null) => ScopeSelection::All,
        Some(_) => selection(&params)?,
    };
    let id = required(&params, "id")?.to_string();
    blocking(move || {
        let vault = MemoryVault::open_default();
        let note = notes::read_note(&vault, &id).map_err(note_error)?;
        let loaded = load_selected(&vault, &query_of(project, selection, false));
        let links = note_links(&loaded, &id);
        Ok(json!({
            "note": content_json(&note),
            "sources": sources_json(&note.text),
            "links": {
                "outgoing": links.outgoing.iter().map(linked_json).collect::<Vec<_>>(),
                "backlinks": links.backlinks.iter().map(linked_json).collect::<Vec<_>>(),
                "unresolved": links.unresolved,
                "targets": links.targets.iter().map(|t| json!({
                    "target": t.target,
                    "id": t.id,
                })).collect::<Vec<_>>(),
            },
        }))
    })
    .await
}

fn note_save(params: &Value) -> Result<Value, RpcError> {
    let id = required(params, "id")?;
    // 正文原样收：空串是合法的（清空一篇笔记），不能像别的参数那样 trim 掉。
    let body = params
        .get("text")
        .and_then(Value::as_str)
        .ok_or_else(|| RpcError::invalid_params("text is required"))?;
    let note = notes::save_note(
        &MemoryVault::open_default(),
        id,
        body,
        text(params, "baseHash"),
    )
    .map_err(note_error)?;
    Ok(json!({ "note": content_json(&note) }))
}

fn kind_param(params: &Value) -> Result<Option<NoteKind>, RpcError> {
    match text(params, "kind") {
        None => Ok(None),
        Some(raw) => NoteKind::parse(raw)
            .map(Some)
            .ok_or_else(|| RpcError::invalid_params("kind 是 topic 或 observation")),
    }
}

fn note_create(params: &Value) -> Result<Value, RpcError> {
    let scope = required(params, "scope")?;
    let kind = kind_param(params)?.unwrap_or(NoteKind::Topic);
    let title = required(params, "title")?;
    let body = params.get("text").and_then(Value::as_str).unwrap_or("");
    let note = notes::create_note(&MemoryVault::open_default(), scope, kind, title, body)
        .map_err(note_error)?;
    Ok(json!({ "note": content_json(&note) }))
}

fn note_rename(params: &Value) -> Result<Value, RpcError> {
    let id = required(params, "id")?;
    let (title, name) = (text(params, "title"), text(params, "name"));
    if title.is_none() && name.is_none() {
        return Err(RpcError::invalid_params("title / name 至少给一个"));
    }
    notes::rename_note(&MemoryVault::open_default(), id, title, name)
        .map(|moved| relocated_json(&moved))
        .map_err(note_error)
}

fn note_move(params: &Value) -> Result<Value, RpcError> {
    let id = required(params, "id")?;
    let (scope, kind) = (text(params, "scope"), kind_param(params)?);
    if scope.is_none() && kind.is_none() {
        return Err(RpcError::invalid_params("scope / kind 至少给一个"));
    }
    notes::move_note(&MemoryVault::open_default(), id, scope, kind)
        .map(|moved| relocated_json(&moved))
        .map_err(note_error)
}

fn note_forget(params: &Value) -> Result<Value, RpcError> {
    let id = required(params, "id")?;
    let hash = required(params, "hash")?;
    let forgotten =
        notes::forget_note(&MemoryVault::open_default(), id, hash).map_err(note_error)?;
    Ok(json!({
        "archivedTo": forgotten.archived_to.map(|p| p.display().to_string()),
    }))
}

fn link(params: &Value) -> Result<Value, RpcError> {
    let from = required(params, "from")?;
    let to = required(params, "to")?;
    notes::link_notes(&MemoryVault::open_default(), from, to)
        .map(|change| link_json(&change))
        .map_err(note_error)
}

fn unlink(params: &Value) -> Result<Value, RpcError> {
    let from = required(params, "from")?;
    let target = match (text(params, "to"), text(params, "target")) {
        (Some(to), None) => LinkTarget::Note(to),
        (None, Some(name)) => LinkTarget::Dangling(name),
        _ => return Err(RpcError::invalid_params("to 和 target 给且只给一个")),
    };
    notes::unlink_notes(&MemoryVault::open_default(), from, target)
        .map(|change| link_json(&change))
        .map_err(note_error)
}

fn scope_kind(scope: MemoryScope) -> &'static str {
    match scope {
        MemoryScope::Global => "global",
        MemoryScope::Workspace => "workspace",
    }
}

fn entry_json(entry: &NoteEntry, title: &str, summary: &str) -> Value {
    json!({
        "id": entry.id,
        "scope": entry.scope_id,
        "kind": entry.kind.as_str(),
        "origin": entry.origin.as_str(),
        "name": entry.stem,
        "title": title,
        "summary": summary,
        "path": entry.path.display().to_string(),
        "bytes": entry.bytes,
        "modifiedMs": entry.modified_ms,
        "writable": entry.writable,
    })
}

/// 笔记 frontmatter 里 Dock 认的字段（`dock_memory::record::parse_note` 解析的，GUI 不再自己猜）：
/// 类型、状态、锚点、一句话说明、替代了谁、标签、来源会话、最后写盘时间。
fn meta_json(text: &str) -> Value {
    let meta = dock_memory::record::parse_note(text).meta;
    json!({
        "kind": meta.kind.as_str(),
        "status": meta.status.as_str(),
        "anchor": meta.anchor,
        "description": meta.description,
        "supersedes": meta.supersedes,
        "tags": meta.tags,
        "sessions": meta.sessions,
        "modified": meta.modified,
    })
}

/// 笔记记的来源会话各是哪个会话：标题、会话 id、子代理 id；会话不在了 `exists: false`。
fn sources_json(text: &str) -> Value {
    let refs = dock_memory::record::parse_note(text).meta.sessions;
    Value::Array(
        refs.into_iter()
            .map(|reference| match dock_spine::find_session(&reference) {
                Some((entry, agent)) => json!({
                    "ref": reference,
                    "exists": true,
                    "sessionId": entry.id,
                    "agentId": agent,
                    "title": entry.title,
                }),
                None => json!({ "ref": reference, "exists": false }),
            })
            .collect(),
    )
}

/// 图上的一个点（不带正文）。
fn loaded_json(note: &LoadedNote) -> Value {
    let mut value = entry_json(&note.entry, &note.title, &note.summary);
    value["meta"] = meta_json(&note.text);
    if note.truncated {
        value["truncated"] = json!(true);
    }
    value
}

/// 一篇笔记的全文：点的那些字段 + `text` + `hash`。
fn content_json(note: &NoteContent) -> Value {
    let mut value = entry_json(&note.entry, &note.title, &note.summary);
    value["meta"] = meta_json(&note.text);
    value["text"] = json!(note.text);
    value["hash"] = json!(note.hash);
    value
}

fn linked_json(link: &LinkedNote) -> Value {
    json!({
        "id": link.id,
        "title": link.title,
        "context": link.context,
        "line": link.line,
    })
}

fn relocated_json(moved: &Relocated) -> Value {
    json!({
        "note": content_json(&moved.note),
        "oldId": moved.old_id,
        "relinked": moved.relinked,
    })
}

fn link_json(change: &LinkChange) -> Value {
    json!({ "note": content_json(&change.note), "changed": change.changed })
}

fn note_error(error: NoteError) -> RpcError {
    let message = error.to_string();
    match error {
        NoteError::Vault(VaultError::InvalidId(_) | VaultError::InvalidScope(_))
        | NoteError::Invalid(_) => RpcError::invalid_params(message),
        NoteError::Vault(VaultError::NotFound(_)) => RpcError::app("not_found", message),
        NoteError::Vault(VaultError::TooLarge { .. })
        | NoteError::TooLarge { .. }
        | NoteError::Access(AccessError::TooLarge { .. }) => RpcError::app("too_large", message),
        NoteError::ReadOnly(_)
        | NoteError::Access(
            AccessError::Protected(_) | AccessError::NestedPath(_) | AccessError::Outside(_),
        ) => RpcError::app("read_only", message),
        NoteError::Conflict { .. } => RpcError::app("conflict", message),
        // 遗忘时指纹对不上（界面看到的不是盘上现在这一版）。
        NoteError::Access(AccessError::Io(ref io))
            if io.kind() == std::io::ErrorKind::InvalidInput =>
        {
            RpcError::app("conflict", message)
        }
        NoteError::Vault(VaultError::Io(_))
        | NoteError::Access(_)
        | NoteError::Io(_)
        | NoteError::Index(_) => RpcError::app("write_failed", message),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    async fn wait_for(fired: &AtomicUsize, at_least: usize) -> bool {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
        while fired.load(Ordering::SeqCst) < at_least {
            if tokio::time::Instant::now() > deadline {
                return false;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        true
    }

    /// 测试控制的闸：起监听卡在这里，直到测试放行（最多等 10 秒，防止改坏时挂死）。
    #[derive(Default)]
    struct Gate {
        open: Mutex<bool>,
        cv: std::sync::Condvar,
    }

    impl Gate {
        fn wait(&self) {
            let open = self.open.lock().unwrap();
            let _ = self
                .cv
                .wait_timeout_while(open, Duration::from_secs(10), |open| !*open)
                .unwrap();
        }

        fn release(&self) {
            *self.open.lock().unwrap() = true;
            self.cv.notify_all();
        }
    }

    fn counter() -> (Arc<AtomicUsize>, Notify) {
        let fired = Arc::new(AtomicUsize::new(0));
        let count = fired.clone();
        (
            fired,
            Arc::new(move || {
                count.fetch_add(1, Ordering::SeqCst);
            }),
        )
    }

    /// 起监听很慢（macOS 上等 `fseventsd`，机器忙时好几秒）也不拖看图：起监听还卡着，
    /// `ensure_running` 就已经返回；放行后监听装上、推一次（补上看图到监听生效之间的改动）。
    /// 以前它在请求里同步起监听，`memory/graph` 跟着慢，网关测试在机器忙时 5 秒超时。
    #[tokio::test]
    async fn a_slow_watcher_start_does_not_hold_up_the_graph() {
        let tmp = tempfile::tempdir().unwrap();
        let gate = Arc::new(Gate::default());
        let finished = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let feed = {
            let (gate, finished) = (gate.clone(), finished.clone());
            Arc::new(ChangeFeed::with_starter(Arc::new(move |_, _| {
                gate.wait();
                finished.store(true, Ordering::SeqCst);
                Some(Box::new(()) as Box<dyn Send>)
            })))
        };
        let (fired, notify) = counter();
        feed.ensure_running(tmp.path(), notify);
        assert!(
            !finished.load(Ordering::SeqCst),
            "看图等了起监听（起监听卡着时 ensure_running 没返回）"
        );
        gate.release();
        assert!(wait_for(&fired, 1).await, "监听起好之后没推那一次");
        assert!(matches!(
            *feed.running.lock().unwrap(),
            Some(Running::Watching { .. })
        ));
        feed.stop();
    }

    /// 目录本来就在、监听起不来：不推（没有监听，也没有新目录可看）。
    #[tokio::test]
    async fn a_failed_watcher_start_pushes_nothing() {
        let tmp = tempfile::tempdir().unwrap();
        let attempts = Arc::new(AtomicUsize::new(0));
        let counted = attempts.clone();
        let feed = Arc::new(ChangeFeed::with_starter(Arc::new(move |_, _| {
            counted.fetch_add(1, Ordering::SeqCst);
            None
        })));
        let (fired, notify) = counter();
        feed.ensure_running(tmp.path(), notify);
        assert!(wait_for(&attempts, 1).await);
        let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
        while feed.running.lock().unwrap().is_some() {
            assert!(tokio::time::Instant::now() < deadline, "起不来还占着状态");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(fired.load(Ordering::SeqCst), 0, "起不来也推了");
    }

    /// 停了又起：上一次的启动已经越过了中止点（这里直接把它的状态拿走、不中止来模拟），
    /// 它收尾时认得出自己过时了，不覆盖新的那次；装上的是新的，推的也是新的。
    #[tokio::test]
    async fn a_stale_start_does_not_replace_a_newer_one() {
        let tmp = tempfile::tempdir().unwrap();
        let gates = [Arc::new(Gate::default()), Arc::new(Gate::default())];
        let calls = Arc::new(AtomicUsize::new(0));
        let feed = {
            let (gates, calls) = (gates.clone(), calls.clone());
            Arc::new(ChangeFeed::with_starter(Arc::new(move |_, _| {
                let n = calls.fetch_add(1, Ordering::SeqCst).min(1);
                gates[n].wait();
                Some(Box::new(()) as Box<dyn Send>)
            })))
        };
        let (old_fired, old_notify) = counter();
        let (new_fired, new_notify) = counter();
        feed.ensure_running(tmp.path(), old_notify);
        let stale = feed.running.lock().unwrap().take();
        feed.ensure_running(tmp.path(), new_notify);

        gates[0].release();
        if let Some(Running::Starting { task, .. }) = stale {
            task.await.unwrap();
        }
        gates[1].release();
        assert!(wait_for(&new_fired, 1).await, "新的那次没装上 / 没推");
        assert_eq!(old_fired.load(Ordering::SeqCst), 0, "过时的启动装上了自己");
        assert!(matches!(
            *feed.running.lock().unwrap(),
            Some(Running::Watching { .. })
        ));
        feed.stop();
    }

    /// 监听起不来：不留在「起着」的状态，下一次看图再试。
    #[tokio::test]
    async fn a_failed_watcher_start_is_retried_on_the_next_graph() {
        let tmp = tempfile::tempdir().unwrap();
        let attempts = Arc::new(AtomicUsize::new(0));
        let counted = attempts.clone();
        let feed = Arc::new(ChangeFeed::with_starter(Arc::new(move |_, _| {
            counted.fetch_add(1, Ordering::SeqCst);
            None
        })));
        let quiet: Notify = Arc::new(|| {});
        feed.ensure_running(tmp.path(), quiet.clone());
        assert!(wait_for(&attempts, 1).await);
        let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
        while feed.running.lock().unwrap().is_some() {
            assert!(tokio::time::Instant::now() < deadline, "起不来还占着状态");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        feed.ensure_running(tmp.path(), quiet);
        assert!(wait_for(&attempts, 2).await, "下一次看图没再试");
    }

    /// 空的记忆页开着（记忆目录还没建），agent 随后写出第一批笔记：要推 `memory/changed`，
    /// 之后再改笔记也照常推。原来目录不在就不监听，要等下一次 `memory/graph`。
    #[tokio::test]
    async fn change_feed_waits_for_the_memory_dir_to_appear() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("memory");
        let fired = Arc::new(AtomicUsize::new(0));
        let counter = fired.clone();
        let feed = Arc::new(ChangeFeed::default());
        feed.ensure_running(
            &home,
            Arc::new(move || {
                counter.fetch_add(1, Ordering::SeqCst);
            }),
        );

        let topics = home.join("global/topics");
        std::fs::create_dir_all(&topics).unwrap();
        std::fs::write(topics.join("first.md"), "# 第一篇\n").unwrap();
        assert!(
            wait_for(&fired, 1).await,
            "记忆目录后来才建出来：第一批笔记没推送"
        );

        if !matches!(
            *feed.running.lock().unwrap(),
            Some(Running::Watching { .. })
        ) {
            eprintln!("skipping: could not create file watcher (resource limit?)");
            return;
        }
        let before = fired.load(Ordering::SeqCst);
        std::fs::write(topics.join("second.md"), "# 第二篇\n").unwrap();
        assert!(
            wait_for(&fired, before + 1).await,
            "开始监听之后改笔记没推送"
        );
        feed.stop();
    }
}
