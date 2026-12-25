//! Named `"dynamicCordisRunner"` service: immutable packages, one active run
//! per Plugin, host halves hung under `cordis-dynamic` via `ctx.plugin` /
//! `fiber.dispose`.
//!
//! 模型侧只有一条生命周期：插件就是 `.dock/plugins/<id>/` 目录，`cordis_plugin
//! reload` 把目录读成一个新 Package 跑起来（[`DynamicRunner::reload_disk`]）。
//! 这里的 `define` / `run` / `stop` 是程序侧 API（测试、磁盘装载、设置页），
//! 不再有模型工具直接调它们——和 DSH 退役 define/run 模型工具的理由一样：
//! 两套生命周期让模型在「会话插件」和「磁盘插件」之间来回搬，id 也跟着分裂。

pub mod extend;
mod factories;
mod lifecycle;
mod path_bytes;
mod persist;
mod registry;
mod rhai_codec;
mod rhai_host;
mod rhai_http;
mod rhai_packages;
mod rhai_regex;
mod rhai_secret;
mod rhai_time;
pub(crate) mod wait;

use std::sync::{Arc, Mutex};

use cordis::{plugin, Context, Disposable, Fiber, FiberState, Inject, Plugin};
use tokio::sync::watch;

use crate::host::slash::{Slash, SlashEntry};
use crate::host::tui_slots::TuiSlots;
use crate::names::{DYNAMIC_CORDIS_RUNNER, RHAI_BAGS, SLASH, TOOLS, TUI_SLOTS};
use crate::tools::registry::Tools;

/// One line of a session event, for a Rhai hook: whitespace flattened, cut to
/// `max` characters. `session/event` hands hooks a **preview**, not the whole
/// text — the accounting reminder has to survive that cut, so its first line
/// carries the sentinel.
pub(crate) fn preview(text: &str, max: usize) -> String {
    let flat: String = text
        .chars()
        .map(|c| if c.is_whitespace() { ' ' } else { c })
        .collect();
    let flat = flat.trim();
    if flat.chars().count() <= max {
        return flat.to_string();
    }
    let mut out = String::new();
    for (i, c) in flat.chars().enumerate() {
        if i >= max {
            break;
        }
        out.push(c);
    }
    out.push('…');
    out
}

use factories::{list_factories, lookup_factory, DYN_HOLD_GATE};
use lifecycle::{host_status, missing_services, start_host_half};
use registry::{
    fiber_label, package_from_factory, package_from_rhai, wait_start, PluginRec, Registry, Run,
    StartJoin,
};

pub use factories::{
    DynEcho, DynNote, FactoryInfo, DYN_ECHO, DYN_ECHO_TOOL, DYN_NOTE, RHAI_FACTORY,
};
pub use persist::{
    bundled_root, find_disk, is_bundled_dir, is_bundled_id, persist_root, plugin_roots,
    project_root, DisableReceipt, DiskGrants, DiskPluginView, DiskSpec, ReloadReceipt,
    ReloadStatus, PERSIST_SESSION,
};
pub(crate) use persist::{load_dir, valid_disk_id};

/// 模型能看到的「源码太大」提示（`every_cordis_name_in_model_text_is_a_live_tool` 查它）。
#[cfg(test)]
pub(crate) fn rhai_host_inline_too_large() -> &'static str {
    rhai_host::INLINE_TOO_LARGE
}
pub use registry::{
    Attempt, AttemptStatus, Fault, Package, PersistScope, PluginOrigin, RunMode, Surface,
};
pub use rhai_host::{builtins_lines, RhaiBag, RhaiBags};
pub use rhai_secret::{delete_secret, secret_names, set_secret};

use registry::{FaultCell, SurfaceCell};
use rhai_host::{MAX_FILE_SOURCE, MAX_INLINE_SOURCE};

/// Rhai 源码从哪来。
#[derive(Clone, Debug)]
pub enum SourceInput {
    /// 程序侧 define 传进来的原文（≤128KiB）。
    Inline(String),
    /// 磁盘插件 reload / 装载时读到的快照（≤1MiB）。之后改文件不影响这个包。
    Snapshot {
        text: String,
        dir: std::path::PathBuf,
        http_allow: Vec<String>,
    },
}

#[derive(Clone, Debug)]
pub struct DefineReceipt {
    pub plugin_id: String,
    pub package_id: String,
    pub name: String,
    pub purpose: String,
    pub factory: String,
}

#[derive(Clone, Debug)]
pub struct RunReceipt {
    pub plugin_id: String,
    pub package_id: String,
    pub plugin_run_id: String,
    pub mode: RunMode,
    pub status: &'static str,
    pub current_package_id: Option<String>,
    pub next_package_id: Option<String>,
    pub waiting_for: Vec<String>,
    pub provides: Vec<String>,
    pub fiber_state: Option<String>,
}

#[derive(Clone, Debug)]
pub struct StopReceipt {
    pub plugin_id: String,
    pub was_running: bool,
}

#[derive(Clone, Debug)]
pub struct UndefineReceipt {
    pub plugin_id: String,
    pub was_running: bool,
}

#[derive(Clone, Debug)]
pub struct PluginReference {
    pub plugin_id: String,
    pub package_id: String,
    pub name: String,
    pub purpose: String,
    pub running: bool,
}

#[derive(Clone, Debug)]
pub struct FiberRow {
    pub name: String,
    pub state: String,
    pub plugin_id: Option<String>,
    pub package_id: Option<String>,
    pub plugin_run_id: Option<String>,
    pub provides: Vec<String>,
    pub waiting_for: Vec<String>,
}

#[derive(Clone, Debug)]
pub struct SnapshotRow {
    pub plugin_id: String,
    pub origin: PluginOrigin,
    pub current_package_id: Option<String>,
    pub next_package_id: Option<String>,
    pub packages: Vec<Package>,
    pub active_run: Option<RunView>,
    pub latest: Option<Attempt>,
    pub reload_error: Option<String>,
}

#[derive(Clone, Debug)]
pub struct RunView {
    pub plugin_run_id: String,
    pub package_id: String,
    pub fiber_name: Option<String>,
    pub fiber_state: Option<String>,
    pub provides: Vec<String>,
    pub waiting_for: Vec<String>,
    /// 这次运行实际登记的工具 / 斜杠 / 面板 / 钩子。
    pub surface: Surface,
    /// 跑起来以后回调出的错。
    pub fault: Option<Fault>,
}

pub(crate) struct Inner {
    pub(crate) registry: Registry,
    group: Option<Fiber>,
    /// When set, Lead waits here after recording in-flight and before start_fresh
    /// so tests can overlap a second `run` on the same triple.
    start_hold: Option<watch::Sender<bool>>,
}

/// Process-local dynamic Plugin registry and Host-half lifecycle.
#[derive(Clone)]
pub struct DynamicRunner {
    ctx: Context,
    pub(crate) inner: Arc<Mutex<Inner>>,
    /// 脚本 `http_request` 的出网策略（SSRF / 代理）。`None` = 加载插件时现读
    /// `[toolset.web_fetch]`；测试用 [`Self::set_http_params`] 换掉。
    http_params: Arc<Mutex<Option<dock_web::WebFetchParams>>>,
    /// 这个进程里已经问过「要不要加载」的项目插件（目录 + 内容指纹）：问着的时候别的页
    /// 再开同一个项目不重复弹，拒绝过的不再问（见 `persist::boot_disk_on`）。
    pub(crate) trust_asked: Arc<Mutex<std::collections::HashSet<(std::path::PathBuf, String)>>>,
    /// 项目插件的信任记录放哪（`None` = `$DOCK_HOME/plugins-trust.json`）。和 `http_params`
    /// 一样存一份好让测试换掉：测试不碰本机的 `$DOCK_HOME`，又不用抢进程级的 env 锁。
    trust_store: Arc<Mutex<Option<std::path::PathBuf>>>,
}

impl DynamicRunner {
    pub fn new(ctx: Context) -> Self {
        Self {
            ctx,
            inner: Arc::new(Mutex::new(Inner {
                registry: Registry::new(),
                group: None,
                start_hold: None,
            })),
            http_params: Arc::default(),
            trust_asked: Arc::default(),
            trust_store: Arc::default(),
        }
    }

    /// 把项目插件的信任记录换到 `path`（测试用；默认 `$DOCK_HOME/plugins-trust.json`）。
    pub fn set_trust_store(&self, path: impl Into<std::path::PathBuf>) {
        *self.trust_store.lock().unwrap() = Some(path.into());
    }

    pub(crate) fn trust_store(&self) -> std::path::PathBuf {
        self.trust_store.lock().unwrap().clone().unwrap_or_else(|| {
            crate::host::hooks_bridge::trust::store_path(
                crate::host::hooks_bridge::trust::PLUGINS_FILE,
            )
        })
    }

    /// 脚本 HTTP 的出网策略。组合根想换（或测试要开 `allow_local` 打本地服务端）
    /// 就调 [`Self::set_http_params`]。
    pub fn http_params(&self) -> dock_web::WebFetchParams {
        self.http_params
            .lock()
            .unwrap()
            .clone()
            .unwrap_or_else(crate::tools::web::web_fetch_params)
    }

    pub fn set_http_params(&self, params: dock_web::WebFetchParams) {
        *self.http_params.lock().unwrap() = Some(params);
    }

    pub fn factories(&self) -> &'static [FactoryInfo] {
        list_factories()
    }

    #[allow(clippy::too_many_arguments)] // 绘制 / 布局 / 注册参数天然多，抽结构体只是把参数搬个家，留给需要时再拆
    pub fn define(
        &self,
        session_id: &str,
        plugin: PluginSel,
        name: &str,
        purpose: &str,
        factory: &str,
        contrib: Option<SlashEntry>,
        source: Option<SourceInput>,
    ) -> Result<DefineReceipt, String> {
        let target = match plugin {
            PluginSel::New { id_prefix } => DefineTarget::New { id_prefix },
            PluginSel::Existing { plugin_id } => DefineTarget::Existing { plugin_id },
        };
        self.define_at(session_id, target, name, purpose, factory, contrib, source)
    }

    #[allow(clippy::too_many_arguments)] // 绘制 / 布局 / 注册参数天然多，抽结构体只是把参数搬个家，留给需要时再拆
    pub(crate) fn define_at(
        &self,
        session_id: &str,
        target: DefineTarget,
        name: &str,
        purpose: &str,
        factory: &str,
        contrib: Option<SlashEntry>,
        source: Option<SourceInput>,
    ) -> Result<DefineReceipt, String> {
        let name = name.trim();
        let purpose = purpose.trim();
        if name.is_empty() {
            return Err("define needs a non-empty `name`".into());
        }
        let info = lookup_factory(factory.trim()).ok_or_else(|| {
            let known = list_factories()
                .iter()
                .map(|f| f.id)
                .collect::<Vec<_>>()
                .join(", ");
            format!("unknown factory {factory:?}; preset factories: {known}")
        })?;
        if info.id == "slash" && contrib.is_none() {
            return Err(
                "factory \"slash\" needs `command`, `kind` (\"prompt\", \"overlay\", \"slot\", or \"tool\"), and `text`"
                    .into(),
            );
        }
        if info.id != "slash" && contrib.is_some() {
            return Err("command/kind/text are only for factory \"slash\"".into());
        }

        let prepared_rhai = if info.id == RHAI_FACTORY {
            Some(prepare_rhai_source(source)?)
        } else if source.is_some() {
            return Err("source is only for factory \"rhai\"".into());
        } else {
            None
        };

        let mut inner = self.inner.lock().unwrap();
        let plugin_id = match target {
            DefineTarget::New { id_prefix } => {
                let prefix = id_prefix.trim();
                if !valid_prefix(prefix) {
                    return Err("`idPrefix` must contain 3–6 lowercase English letters".into());
                }
                let plugin_id = inner.registry.mint_plugin_id(prefix);
                inner.registry.add(PluginRec {
                    plugin_id: plugin_id.clone(),
                    session_id: session_id.into(),
                    origin: PluginOrigin::Session,
                    packages: indexmap::IndexMap::new(),
                    current_package_id: None,
                    next_package_id: None,
                    run: None,
                    latest: None,
                    reload_error: None,
                });
                plugin_id
            }
            DefineTarget::Existing { plugin_id } => {
                owned(&inner.registry, session_id, &plugin_id)?;
                plugin_id
            }
            DefineTarget::Exact { plugin_id, origin } => {
                if !persist::valid_disk_id(&plugin_id) {
                    return Err(format!(
                        "disk plugin id {plugin_id:?} must be 2–32 chars, start with a-z, then a-z0-9-"
                    ));
                }
                if inner.registry.get(&plugin_id).is_some() {
                    return Err(format!("plugin \"{plugin_id}\" is already defined"));
                }
                inner.registry.add(PluginRec {
                    plugin_id: plugin_id.clone(),
                    session_id: session_id.into(),
                    origin,
                    packages: indexmap::IndexMap::new(),
                    current_package_id: None,
                    next_package_id: None,
                    run: None,
                    latest: None,
                    reload_error: None,
                });
                plugin_id
            }
        };
        let package_id = inner.registry.mint_package_id();
        let rec = inner
            .registry
            .get_mut(&plugin_id)
            .expect("just inserted or looked up");
        let pkg = if let Some(prepared) = prepared_rhai {
            package_from_rhai(
                package_id.clone(),
                name.into(),
                purpose.into(),
                prepared.inject,
                prepared.source,
                prepared.dir,
                prepared.http_allow,
            )
        } else {
            package_from_factory(
                package_id.clone(),
                name.into(),
                purpose.into(),
                info,
                contrib,
            )
        };
        rec.packages.insert(package_id.clone(), pkg);
        Ok(DefineReceipt {
            plugin_id,
            package_id,
            name: name.into(),
            purpose: purpose.into(),
            factory: info.id.into(),
        })
    }

    pub async fn run(
        &self,
        session_id: &str,
        plugin_id: &str,
        package_id: &str,
        mode: RunMode,
    ) -> Result<RunReceipt, String> {
        #[allow(clippy::large_enum_variant)] // 局部枚举，box 会牵动匹配点，先保留
        enum Prepared {
            Wait(tokio::sync::watch::Receiver<Option<registry::StartOutcome>>),
            Lead {
                tx: tokio::sync::watch::Sender<Option<registry::StartOutcome>>,
                plugin_run_id: String,
                plan: Plan,
                hold: Option<watch::Sender<bool>>,
            },
        }

        let prepared = {
            let mut inner = self.inner.lock().unwrap();
            owned(&inner.registry, session_id, plugin_id)?;
            let plan = resolve_plan(&inner.registry, plugin_id, package_id, mode)?;
            let _ = lookup_factory(&plan.factory)
                .ok_or_else(|| format!("factory {} is no longer registered", plan.factory))?;
            match inner.registry.join_or_begin(plugin_id, package_id, mode)? {
                StartJoin::Wait(rx) => Prepared::Wait(rx),
                StartJoin::Lead(tx) => {
                    let plugin_run_id = inner.registry.mint_run_id();
                    if let Some(rec) = inner.registry.get_mut(plugin_id) {
                        rec.next_package_id = Some(package_id.to_string());
                        rec.latest = Some(Attempt {
                            plugin_run_id: plugin_run_id.clone(),
                            package_id: package_id.to_string(),
                            mode,
                            status: AttemptStatus::StartingHost,
                            host_error: None,
                        });
                    }
                    Prepared::Lead {
                        tx,
                        plugin_run_id,
                        plan,
                        hold: inner.start_hold.clone(),
                    }
                }
            }
        };

        match prepared {
            Prepared::Wait(rx) => wait_start(rx).await,
            Prepared::Lead {
                tx,
                plugin_run_id,
                plan,
                hold,
            } => {
                if let Some(tx) = hold {
                    let mut rx = tx.subscribe();
                    loop {
                        if *rx.borrow() {
                            break;
                        }
                        if rx.changed().await.is_err() {
                            break;
                        }
                    }
                }
                let outcome = self
                    .lead_start(plugin_id, package_id, plugin_run_id, mode, plan)
                    .await;
                if let Err(message) = &outcome {
                    let mut inner = self.inner.lock().unwrap();
                    if let Some(rec) = inner.registry.get_mut(plugin_id) {
                        if let Some(latest) = rec.latest.as_mut() {
                            if latest.status == AttemptStatus::StartingHost {
                                latest.status = AttemptStatus::Failed;
                                latest.host_error = Some(message.clone());
                            }
                        }
                    }
                }
                let _ = tx.send(Some(outcome.clone()));
                self.inner.lock().unwrap().registry.end_start(plugin_id);
                outcome
            }
        }
    }

    async fn lead_start(
        &self,
        plugin_id: &str,
        package_id: &str,
        plugin_run_id: String,
        mode: RunMode,
        plan: Plan,
    ) -> Result<RunReceipt, String> {
        let info = lookup_factory(&plan.factory)
            .ok_or_else(|| format!("factory {} is no longer registered", plan.factory))?;
        // 每次启动一本新账：失败的那次登记了一半的东西已经随 fiber 回滚，不该留在账上。
        let surface: SurfaceCell = Default::default();
        let fault: FaultCell = Default::default();
        let built = if plan.factory == RHAI_FACTORY {
            let source = plan
                .source
                .as_deref()
                .ok_or("rhai package is missing source")?;
            let limit = if plan.dir.is_some() {
                MAX_FILE_SOURCE
            } else {
                MAX_INLINE_SOURCE
            };
            // 插件目录：web 面板的 HTML 只能放在这里面。
            let plugin_dir = plan.dir.as_ref().and_then(|p| p.canonicalize().ok());
            rhai_host::build_rhai_limited(
                plugin_id,
                source,
                limit,
                rhai_host::RunScope {
                    plugin_dir,
                    disk_backed: plan.disk_backed,
                    http_allow: plan.http_allow.clone(),
                    title: plan.name.clone(),
                    surface: surface.clone(),
                    fault: fault.clone(),
                },
            )?
        } else {
            {
                let mut s = surface.lock().unwrap();
                for tool in info.tools {
                    Surface::push(&mut s.tools, tool);
                }
                if let Some(c) = plan.contrib.as_ref() {
                    Surface::push(&mut s.slash, &c.command);
                }
            }
            info.build(plugin_id, plan.contrib.as_ref())
        };
        self.start_fresh(
            plugin_id,
            package_id,
            plugin_run_id,
            mode,
            built,
            plan.inject,
            plan.provides,
            surface,
            fault,
        )
        .await
    }

    #[doc(hidden)]
    pub fn test_set_start_hold(&self, hold: Option<watch::Sender<bool>>) {
        self.inner.lock().unwrap().start_hold = hold;
    }

    #[doc(hidden)]
    pub fn test_is_starting(&self, plugin_id: &str) -> bool {
        self.inner.lock().unwrap().registry.is_starting(plugin_id)
    }

    #[doc(hidden)]
    pub fn test_in_flight_waiters(&self, plugin_id: &str) -> usize {
        self.inner
            .lock()
            .unwrap()
            .registry
            .in_flight_waiters(plugin_id)
    }

    pub async fn stop(&self, session_id: &str, plugin_id: &str) -> Result<StopReceipt, String> {
        let run = {
            let mut inner = self.inner.lock().unwrap();
            owned(&inner.registry, session_id, plugin_id)?;
            let rec = inner
                .registry
                .get_mut(plugin_id)
                .ok_or_else(|| missing_plugin_message(plugin_id))?;
            rec.run.take()
        };
        let was_running = run.is_some();
        if let Some(run) = run {
            if let Some(fiber) = run.fiber {
                let _ = fiber.dispose().await;
            }
        }
        let mut inner = self.inner.lock().unwrap();
        if let Some(rec) = inner.registry.get_mut(plugin_id) {
            if let Some(latest) = rec.latest.as_mut() {
                latest.status = AttemptStatus::Stopped;
            }
        }
        Ok(StopReceipt {
            plugin_id: plugin_id.into(),
            was_running,
        })
    }

    async fn stop_any(&self, plugin_id: &str) -> Result<StopReceipt, String> {
        let run = {
            let mut inner = self.inner.lock().unwrap();
            inner
                .registry
                .get_mut(plugin_id)
                .ok_or_else(|| missing_plugin_message(plugin_id))?
                .run
                .take()
        };
        let was_running = run.is_some();
        if let Some(run) = run {
            if let Some(fiber) = run.fiber {
                let _ = fiber.dispose().await;
            }
        }
        Ok(StopReceipt {
            plugin_id: plugin_id.into(),
            was_running,
        })
    }

    pub async fn undefine(
        &self,
        session_id: &str,
        plugin_id: &str,
    ) -> Result<UndefineReceipt, String> {
        owned(&self.inner.lock().unwrap().registry, session_id, plugin_id)?;
        let stopped = self.stop(session_id, plugin_id).await?;
        self.inner.lock().unwrap().registry.delete(plugin_id);
        Ok(UndefineReceipt {
            plugin_id: plugin_id.into(),
            was_running: stopped.was_running,
        })
    }

    pub fn snapshot(&self, session_id: &str) -> Vec<SnapshotRow> {
        let inner = self.inner.lock().unwrap();
        inner
            .registry
            .all()
            .filter(|rec| visible_to(rec, session_id))
            .map(|rec| snapshot_row(&self.ctx, rec))
            .collect()
    }

    pub fn inspect_plugin(&self, session_id: &str, plugin_id: &str) -> Result<SnapshotRow, String> {
        let inner = self.inner.lock().unwrap();
        let rec = owned(&inner.registry, session_id, plugin_id)?;
        Ok(snapshot_row(&self.ctx, rec))
    }

    pub fn inspect_package(
        &self,
        session_id: &str,
        plugin_id: &str,
        package_id: &str,
    ) -> Result<(SnapshotRow, Package), String> {
        let inner = self.inner.lock().unwrap();
        let rec = owned(&inner.registry, session_id, plugin_id)?;
        let pkg = rec.packages.get(package_id).cloned().ok_or_else(|| {
            format!("dynamic package \"{package_id}\" does not exist on plugin \"{plugin_id}\"")
        })?;
        Ok((snapshot_row(&self.ctx, rec), pkg))
    }

    pub fn reference(&self, session_id: &str, plugin_id: &str) -> Result<PluginReference, String> {
        let inner = self.inner.lock().unwrap();
        let rec = owned(&inner.registry, session_id, plugin_id)?;
        let package_id = rec
            .next_package_id
            .clone()
            .or_else(|| rec.current_package_id.clone())
            .or_else(|| rec.packages.last().map(|(id, _)| id.clone()))
            .ok_or_else(|| missing_plugin_message(plugin_id))?;
        let pkg = rec
            .packages
            .get(&package_id)
            .ok_or_else(|| missing_plugin_message(plugin_id))?;
        Ok(PluginReference {
            plugin_id: rec.plugin_id.clone(),
            package_id,
            name: pkg.name.clone(),
            purpose: pkg.purpose.clone(),
            running: rec.run.is_some(),
        })
    }

    pub fn live_fibers(&self, session_id: &str) -> Vec<FiberRow> {
        let inner = self.inner.lock().unwrap();
        let mut rows = Vec::new();
        if let Some(group) = &inner.group {
            if group.state() != FiberState::Disposed {
                rows.push(FiberRow {
                    name: group.name(),
                    state: fiber_label(group.state()).into(),
                    plugin_id: None,
                    package_id: None,
                    plugin_run_id: None,
                    provides: Vec::new(),
                    waiting_for: Vec::new(),
                });
            }
        }
        for rec in inner.registry.all().filter(|r| visible_to(r, session_id)) {
            let Some(run) = &rec.run else { continue };
            let Some(fiber) = &run.fiber else { continue };
            let waiting = waiting_names(&self.ctx, Some(fiber), &run.inject);
            rows.push(FiberRow {
                name: fiber.name(),
                state: fiber_label(fiber.state()).into(),
                plugin_id: Some(rec.plugin_id.clone()),
                package_id: Some(run.package_id.clone()),
                plugin_run_id: Some(run.plugin_run_id.clone()),
                provides: run.provides.clone(),
                waiting_for: waiting,
            });
        }
        rows
    }

    pub fn live_dynamic_services(&self) -> Vec<(String, String)> {
        let mut out = Vec::new();
        if self.ctx.get::<DynEcho>(DYN_ECHO).is_some() {
            out.push((DYN_ECHO.into(), "echo factory".into()));
        }
        if self.ctx.get::<DynNote>(DYN_NOTE).is_some() {
            out.push((DYN_NOTE.into(), "note factory".into()));
        }
        if let Some(bags) = self.ctx.get::<RhaiBags>(RHAI_BAGS) {
            out.extend(bags.list());
        }
        out
    }

    pub async fn shutdown(&self) {
        let ids: Vec<String> = {
            let inner = self.inner.lock().unwrap();
            inner.registry.all().map(|p| p.plugin_id.clone()).collect()
        };
        for id in ids {
            let _ = self.stop_any(&id).await;
        }
        let group = self.inner.lock().unwrap().group.take();
        if let Some(group) = group {
            let _ = group.dispose().await;
        }
    }

    #[allow(clippy::too_many_arguments)] // 绘制 / 布局 / 注册参数天然多，抽结构体只是把参数搬个家，留给需要时再拆
    async fn start_fresh(
        &self,
        plugin_id: &str,
        package_id: &str,
        plugin_run_id: String,
        mode: RunMode,
        built: Plugin,
        inject: Vec<String>,
        provides: Vec<String>,
        surface: SurfaceCell,
        fault: FaultCell,
    ) -> Result<RunReceipt, String> {
        let previous = {
            let mut inner = self.inner.lock().unwrap();
            inner
                .registry
                .get_mut(plugin_id)
                .and_then(|rec| rec.run.take())
        };
        if let Some(prev) = previous {
            if let Some(fiber) = prev.fiber {
                let _ = fiber.dispose().await;
            }
        }

        let group = self.require_group().await?;
        let started = start_host_half(&group, built).await;
        match started {
            Ok(fiber) => {
                let waiting = waiting_names(&self.ctx, Some(&fiber), &inject);
                let status = host_status(Some(&fiber));
                let fiber_state = fiber_label(fiber.state()).to_string();
                let mut provides_live: Vec<String> = provides
                    .iter()
                    .filter(|name| service_present(&self.ctx, name))
                    .cloned()
                    .collect();
                if let Some(bags) = self.ctx.get::<RhaiBags>(RHAI_BAGS) {
                    for (name, owner) in bags.list() {
                        if owner == plugin_id && !provides_live.contains(&name) {
                            provides_live.push(name);
                        }
                    }
                }
                {
                    let mut inner = self.inner.lock().unwrap();
                    if let Some(rec) = inner.registry.get_mut(plugin_id) {
                        rec.run = Some(Run {
                            plugin_run_id: plugin_run_id.clone(),
                            package_id: package_id.to_string(),
                            fiber: Some(fiber),
                            inject: inject.clone(),
                            provides: provides_live.clone(),
                            surface,
                            fault,
                        });
                        rec.current_package_id = Some(package_id.to_string());
                        rec.next_package_id = None;
                        if let Some(latest) = rec.latest.as_mut() {
                            latest.status = if waiting.is_empty() {
                                AttemptStatus::Running
                            } else {
                                AttemptStatus::Waiting
                            };
                            latest.host_error = None;
                        }
                    }
                }
                Ok(RunReceipt {
                    plugin_id: plugin_id.into(),
                    package_id: package_id.into(),
                    plugin_run_id,
                    mode,
                    status,
                    current_package_id: Some(package_id.into()),
                    next_package_id: None,
                    waiting_for: waiting,
                    provides: provides_live,
                    fiber_state: Some(fiber_state),
                })
            }
            Err(message) => {
                {
                    let mut inner = self.inner.lock().unwrap();
                    if let Some(rec) = inner.registry.get_mut(plugin_id) {
                        if let Some(latest) = rec.latest.as_mut() {
                            latest.status = AttemptStatus::Failed;
                            latest.host_error = Some(message.clone());
                        }
                    }
                }
                Err(message)
            }
        }
    }

    async fn require_group(&self) -> Result<Fiber, String> {
        {
            let inner = self.inner.lock().unwrap();
            if let Some(group) = &inner.group {
                if group.state() != FiberState::Disposed {
                    return Ok(group.clone());
                }
            }
        }
        let fiber = self
            .ctx
            .plugin(
                plugin("cordis-dynamic", Inject::new(), |_, _: &()| Ok(None)),
                (),
            )
            .map_err(|e| e.to_string())?;
        fiber.wait().await.map_err(|e| e.to_string())?;
        self.inner.lock().unwrap().group = Some(fiber.clone());
        Ok(fiber)
    }
}

#[derive(Clone, Debug)]
pub enum PluginSel {
    New { id_prefix: String },
    Existing { plugin_id: String },
}

#[derive(Clone, Debug)]
pub(crate) enum DefineTarget {
    New {
        id_prefix: String,
    },
    Existing {
        plugin_id: String,
    },
    Exact {
        plugin_id: String,
        origin: PluginOrigin,
    },
}

#[derive(Clone)]
struct Plan {
    /// 给人看的名字（`plugin.toml` 的 `name`）。
    name: String,
    factory: String,
    contrib: Option<SlashEntry>,
    source: Option<String>,
    /// 磁盘插件的目录（web 面板文件的边界）。
    dir: Option<std::path::PathBuf>,
    http_allow: Vec<String>,
    /// 这个包是不是**从磁盘来的**（启动 / 开项目时装载、设置里启用、批准过的
    /// `cordis_plugin reload`）。只有这样的包能挂那五个能否决流程的钩子 ——
    /// 程序侧 define 的会话包打不开。
    disk_backed: bool,
    inject: Vec<String>,
    provides: Vec<String>,
}

fn visible_to(rec: &PluginRec, session_id: &str) -> bool {
    rec.session_id == session_id || rec.session_id == persist::PERSIST_SESSION
}

fn owned<'a>(
    registry: &'a Registry,
    session_id: &str,
    plugin_id: &str,
) -> Result<&'a PluginRec, String> {
    match registry.get(plugin_id) {
        Some(rec) if visible_to(rec, session_id) => Ok(rec),
        _ => Err(missing_plugin_message(plugin_id)),
    }
}

fn resolve_plan(
    registry: &Registry,
    plugin_id: &str,
    package_id: &str,
    mode: RunMode,
) -> Result<Plan, String> {
    let rec = registry
        .get(plugin_id)
        .ok_or_else(|| missing_plugin_message(plugin_id))?;
    let pkg = rec
        .packages
        .get(package_id)
        .ok_or_else(|| format!("plugin \"{plugin_id}\" has no package \"{package_id}\""))?;
    let current = rec.current_package_id.as_deref();
    match mode {
        RunMode::Update if current.is_none() => {
            return Err(format!(
                "plugin \"{plugin_id}\" has no successful version yet; start \"{package_id}\" with mode \"run\""
            ));
        }
        RunMode::Update if current == Some(package_id) => {
            return Err(format!(
                "package \"{package_id}\" is already current; use mode \"run\""
            ));
        }
        RunMode::Run if current.is_some() && current != Some(package_id) => {
            return Err(format!(
                "package \"{package_id}\" differs from current \"{}\"; use mode \"update\"",
                current.unwrap()
            ));
        }
        _ => {}
    }
    Ok(Plan {
        name: pkg.name.clone(),
        factory: pkg.factory.clone(),
        contrib: pkg.contrib.clone(),
        source: pkg.source.clone(),
        dir: pkg.dir.clone(),
        http_allow: pkg.http_allow.clone(),
        disk_backed: matches!(rec.origin, PluginOrigin::Disk { .. }),
        inject: pkg.inject.clone(),
        provides: pkg.provides.clone(),
    })
}

fn snapshot_row(ctx: &Context, rec: &PluginRec) -> SnapshotRow {
    let active_run = rec.run.as_ref().map(|run| {
        let waiting = waiting_names(ctx, run.fiber.as_ref(), &run.inject);
        RunView {
            plugin_run_id: run.plugin_run_id.clone(),
            package_id: run.package_id.clone(),
            fiber_name: run.fiber.as_ref().map(|f| f.name()),
            fiber_state: run
                .fiber
                .as_ref()
                .map(|f| fiber_label(f.state()).to_string()),
            provides: run
                .provides
                .iter()
                .filter(|name| service_present(ctx, name))
                .cloned()
                .collect(),
            waiting_for: waiting,
            surface: run.surface.lock().unwrap().clone(),
            fault: run.fault.lock().unwrap().clone(),
        }
    });
    SnapshotRow {
        plugin_id: rec.plugin_id.clone(),
        origin: rec.origin.clone(),
        current_package_id: rec.current_package_id.clone(),
        next_package_id: rec.next_package_id.clone(),
        packages: rec.packages.values().cloned().collect(),
        active_run,
        latest: rec.latest.clone(),
        reload_error: rec.reload_error.clone(),
    }
}

/// 这颗 fiber 在等谁，**以内核的 fiber 状态为准**。
///
/// `inject` 原样进了内核的 `Inject`，内核按名字查 store（类型擦除），所以任何真的
/// 挂着的名字都会被满足——包括脚本够不着的 spine 服务（`inject: ["settings"]` 照样
/// 起得来）。[`service_present`] 只认得 Rhai 够得着的那几个，拿它单独判「等谁」会
/// 把跑起来的包报成 waiting，模型就会去修一个没坏的插件。
///
/// 所以只有内核说「还没起来」时才去猜名字：猜不出来（我们这张表认不出的名字全被
/// 当成活的）就把整份 `inject` 报出去，宁可说"等这几个里的某个"，不说"没在等"。
fn waiting_names(ctx: &Context, fiber: Option<&Fiber>, inject: &[String]) -> Vec<String> {
    let Some(fiber) = fiber else {
        return Vec::new();
    };
    match fiber.state() {
        FiberState::Pending | FiberState::Loading => {
            let missing = missing_services(inject, |n| service_present(ctx, n));
            if missing.is_empty() {
                inject.to_vec()
            } else {
                missing
            }
        }
        _ => Vec::new(),
    }
}

/// Rhai 够得着的名字活没活。**只用于 `provides` 与 [`waiting_names`] 的猜测**，
/// 不是「这个名字在不在插件树里」——后者只有内核知道。
fn service_present(ctx: &Context, name: &str) -> bool {
    match name {
        TOOLS => ctx.get::<Tools>(TOOLS).is_some(),
        SLASH => ctx.get::<Slash>(SLASH).is_some(),
        TUI_SLOTS => ctx.get::<TuiSlots>(TUI_SLOTS).is_some(),
        DYN_ECHO => ctx.get::<DynEcho>(DYN_ECHO).is_some(),
        DYN_NOTE => ctx.get::<DynNote>(DYN_NOTE).is_some(),
        DYN_HOLD_GATE => false,
        _ => ctx.get::<RhaiBag>(name).is_some(),
    }
}

fn missing_plugin_message(id: &str) -> String {
    format!(
        "no dynamic plugin \"{id}\" in this process — it may have been removed or lost on restart"
    )
}

fn valid_prefix(prefix: &str) -> bool {
    let bytes = prefix.as_bytes();
    (3..=6).contains(&bytes.len()) && bytes.iter().all(|b| b.is_ascii_lowercase())
}

struct PreparedRhai {
    inject: Vec<String>,
    source: String,
    dir: Option<std::path::PathBuf>,
    http_allow: Vec<String>,
}

/// Compile-check Rhai at define time.
fn prepare_rhai_source(source: Option<SourceInput>) -> Result<PreparedRhai, String> {
    let input = source.ok_or_else(|| "factory \"rhai\" needs source".to_string())?;
    match input {
        SourceInput::Inline(src) => {
            let meta = rhai_host::preflight(&src)?;
            Ok(PreparedRhai {
                inject: meta.inject,
                source: src,
                dir: None,
                http_allow: Vec::new(),
            })
        }
        SourceInput::Snapshot {
            text,
            dir,
            http_allow,
        } => {
            let meta = rhai_host::preflight_limited(&text, MAX_FILE_SOURCE)?;
            Ok(PreparedRhai {
                inject: meta.inject,
                source: text,
                dir: Some(dir),
                http_allow,
            })
        }
    }
}

/// Named `"dynamicCordisRunner"` service. Hot-plugged bodies hang under a
/// `cordis-dynamic` group fiber; teardown is ordinary `fiber.dispose()`.
pub fn dynamic_runner() -> Plugin {
    plugin("dynamic-runner", Inject::new(), |ctx, _: &()| {
        ctx.provide(RHAI_BAGS, RhaiBags::new())?;
        let runner = DynamicRunner::new(ctx.clone());
        ctx.provide(DYNAMIC_CORDIS_RUNNER, runner.clone())?;
        Ok(Some(Disposable::from_async(move || async move {
            runner.shutdown().await;
            Ok(())
        })))
    })
}
