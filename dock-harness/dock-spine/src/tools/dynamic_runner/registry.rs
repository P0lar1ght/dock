//! Process-local dynamic Plugin registry and identity mints.
//! Copied contract from DSH `cordis-host-runner/registry.ts`: define never
//! mounts; packages are immutable; ids are `{prefix}-{n}` / `pkg-{n}` / `run-{n}`.
//!
//! 磁盘插件的每次 reload 都是一个新 Package：源码在那一刻拍成快照存进来，之后
//! 改文件不影响它——回滚到上一版才真的是上一版。

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use cordis::{Fiber, FiberState};
use indexmap::IndexMap;
use tokio::sync::watch;

use super::factories::FactoryInfo;
use super::RunReceipt;
use crate::host::slash::SlashEntry;

pub type StartOutcome = Result<RunReceipt, String>;

pub enum StartJoin {
    Lead(watch::Sender<Option<StartOutcome>>),
    Wait(watch::Receiver<Option<StartOutcome>>),
}

pub(crate) async fn wait_start(mut rx: watch::Receiver<Option<StartOutcome>>) -> StartOutcome {
    loop {
        if let Some(result) = rx.borrow().clone() {
            return result;
        }
        if rx.changed().await.is_err() {
            return match rx.borrow().clone() {
                Some(result) => result,
                None => Err("plugin start was cancelled".into()),
            };
        }
    }
}

struct InFlight {
    package_id: String,
    mode: RunMode,
    tx: watch::Sender<Option<StartOutcome>>,
    waiters: usize,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RunMode {
    Run,
    Update,
}

impl RunMode {
    pub fn parse(raw: &str) -> Result<Self, String> {
        match raw {
            "run" => Ok(Self::Run),
            "update" => Ok(Self::Update),
            other => Err(format!(
                "run mode must be \"run\" or \"update\", got {other:?}"
            )),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Run => "run",
            Self::Update => "update",
        }
    }
}

#[derive(Clone, Debug)]
pub struct Package {
    pub package_id: String,
    pub name: String,
    pub purpose: String,
    pub factory: String,
    pub provides: Vec<String>,
    pub inject: Vec<String>,
    pub tools: Vec<String>,
    pub contrib: Option<SlashEntry>,
    /// Rhai 源码。磁盘插件是 reload 那一刻读到的快照（≤1MiB），程序侧 define
    /// 的是传进来的原文（≤128KiB）。
    pub source: Option<String>,
    /// 磁盘插件的目录：`register_slot` 的 `web` 文件只能在这里面，inspect 也报它。
    pub dir: Option<PathBuf>,
    /// `plugin.toml` 的 `[permissions] http`：这些 host 的请求不再逐次确认
    /// （批准加载插件时已经列给用户看过）。
    pub http_allow: Vec<String>,
}

/// 一次运行实际登记了什么。Rhai `host.*` 每登记一样就记一笔，reload 回执和
/// `cordis_inspect` 都从这里读——模型不用猜「刚才那版到底挂上了哪些工具」。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Surface {
    pub tools: Vec<String>,
    pub slash: Vec<String>,
    pub slots: Vec<String>,
    pub hooks: Vec<String>,
    pub provides: Vec<String>,
    pub settings: bool,
}

impl Surface {
    pub fn is_empty(&self) -> bool {
        self.tools.is_empty()
            && self.slash.is_empty()
            && self.slots.is_empty()
            && self.hooks.is_empty()
            && self.provides.is_empty()
            && !self.settings
    }

    pub(crate) fn push(list: &mut Vec<String>, name: &str) {
        if !list.iter().any(|n| n == name) {
            list.push(name.to_string());
        }
    }
}

pub type SurfaceCell = Arc<Mutex<Surface>>;

/// 跑起来以后回调（钩子、定时器、会话事件）出的错。停掉或换版就清零。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Fault {
    /// 哪个钩子 / 回调。
    pub hook: String,
    pub message: String,
    /// 这次运行一共错了几次。
    pub count: u64,
    /// 出错的是拦截钩子（`tools/pre-execute`）：它坏着的时候，会改东西的调用都要问用户。
    pub guard: bool,
}

pub type FaultCell = Arc<Mutex<Option<Fault>>>;

#[derive(Clone, Debug)]
pub struct Run {
    pub plugin_run_id: String,
    pub package_id: String,
    pub fiber: Option<Fiber>,
    pub inject: Vec<String>,
    pub provides: Vec<String>,
    pub surface: SurfaceCell,
    pub fault: FaultCell,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum AttemptStatus {
    StartingHost,
    Running,
    Waiting,
    Failed,
    Stopped,
}

#[derive(Clone, Debug)]
pub struct Attempt {
    pub plugin_run_id: String,
    pub package_id: String,
    pub mode: RunMode,
    pub status: AttemptStatus,
    pub host_error: Option<String>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PersistScope {
    User,
    Project,
}

impl PersistScope {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::User => "user",
            Self::Project => "project",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, String> {
        match raw.trim() {
            "" | "project" => Ok(Self::Project),
            "user" => Ok(Self::User),
            other => Err(format!(
                "scope must be \"project\" or \"user\", got {other:?}"
            )),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum PluginOrigin {
    Session,
    Disk { path: PathBuf, scope: PersistScope },
}

impl PluginOrigin {
    pub fn label(&self) -> String {
        match self {
            Self::Session => "session".into(),
            Self::Disk { scope, .. } => format!("disk/{}", scope.as_str()),
        }
    }
}

pub struct PluginRec {
    pub plugin_id: String,
    pub session_id: String,
    pub origin: PluginOrigin,
    pub packages: IndexMap<String, Package>,
    pub current_package_id: Option<String>,
    pub next_package_id: Option<String>,
    pub run: Option<Run>,
    pub latest: Option<Attempt>,
    /// 最近一次 reload 失败的原因（成功一次就清掉）。失败后自动回到上一版时，
    /// `latest` 记的是回滚那次成功的启动，原因只能留在这里。
    pub reload_error: Option<String>,
}

pub struct Registry {
    plugins: IndexMap<String, PluginRec>,
    next_plugin: u64,
    next_package: u64,
    next_run: u64,
    starting: HashMap<String, InFlight>,
}

impl Registry {
    pub fn new() -> Self {
        Self {
            plugins: IndexMap::new(),
            next_plugin: 1,
            next_package: 1,
            next_run: 1,
            starting: HashMap::new(),
        }
    }

    pub fn mint_plugin_id(&mut self, prefix: &str) -> String {
        loop {
            let id = format!("{prefix}-{}", self.next_plugin);
            self.next_plugin += 1;
            if !self.plugins.contains_key(&id) {
                return id;
            }
        }
    }

    pub fn mint_package_id(&mut self) -> String {
        let id = format!("pkg-{}", self.next_package);
        self.next_package += 1;
        id
    }

    pub fn mint_run_id(&mut self) -> String {
        let id = format!("run-{}", self.next_run);
        self.next_run += 1;
        id
    }

    pub fn add(&mut self, plugin: PluginRec) {
        self.plugins.insert(plugin.plugin_id.clone(), plugin);
    }

    pub fn get(&self, id: &str) -> Option<&PluginRec> {
        self.plugins.get(id)
    }

    pub fn get_mut(&mut self, id: &str) -> Option<&mut PluginRec> {
        self.plugins.get_mut(id)
    }

    pub fn delete(&mut self, id: &str) -> bool {
        self.plugins.shift_remove(id).is_some()
    }

    pub fn all(&self) -> impl Iterator<Item = &PluginRec> {
        self.plugins.values()
    }

    /// Same pluginId+packageId+mode joins the in-flight start; any other
    /// concurrent start on that plugin still fails with already starting.
    pub fn join_or_begin(
        &mut self,
        plugin_id: &str,
        package_id: &str,
        mode: RunMode,
    ) -> Result<StartJoin, String> {
        if let Some(inflight) = self.starting.get_mut(plugin_id) {
            if inflight.package_id == package_id && inflight.mode == mode {
                inflight.waiters += 1;
                return Ok(StartJoin::Wait(inflight.tx.subscribe()));
            }
            return Err(format!("plugin \"{plugin_id}\" is already starting"));
        }
        let (tx, _rx) = watch::channel(None);
        self.starting.insert(
            plugin_id.to_string(),
            InFlight {
                package_id: package_id.to_string(),
                mode,
                tx: tx.clone(),
                waiters: 0,
            },
        );
        Ok(StartJoin::Lead(tx))
    }

    pub fn end_start(&mut self, plugin_id: &str) {
        self.starting.remove(plugin_id);
    }

    pub fn is_starting(&self, plugin_id: &str) -> bool {
        self.starting.contains_key(plugin_id)
    }

    pub fn in_flight_waiters(&self, plugin_id: &str) -> usize {
        self.starting.get(plugin_id).map(|s| s.waiters).unwrap_or(0)
    }
}

impl Default for Registry {
    fn default() -> Self {
        Self::new()
    }
}

pub fn package_from_factory(
    package_id: String,
    name: String,
    purpose: String,
    info: &FactoryInfo,
    contrib: Option<SlashEntry>,
) -> Package {
    Package {
        package_id,
        name,
        purpose,
        factory: info.id.to_string(),
        provides: info.provides.iter().map(|s| s.to_string()).collect(),
        inject: info.inject.iter().map(|s| s.to_string()).collect(),
        tools: info.tools.iter().map(|s| s.to_string()).collect(),
        contrib,
        source: None,
        dir: None,
        http_allow: Vec::new(),
    }
}

pub fn package_from_rhai(
    package_id: String,
    name: String,
    purpose: String,
    inject: Vec<String>,
    source: String,
    dir: Option<PathBuf>,
    http_allow: Vec<String>,
) -> Package {
    Package {
        package_id,
        name,
        purpose,
        factory: super::factories::RHAI_FACTORY.to_string(),
        provides: Vec::new(),
        inject,
        tools: Vec::new(),
        contrib: None,
        source: Some(source),
        dir,
        http_allow,
    }
}

pub fn fiber_label(state: FiberState) -> &'static str {
    match state {
        FiberState::Pending => "pending",
        FiberState::Loading => "loading",
        FiberState::Active => "active",
        FiberState::Failed => "failed",
        FiberState::Disposed => "disposed",
        FiberState::Unloading => "unloading",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::dynamic_runner::RunReceipt;

    fn dummy_ok() -> RunReceipt {
        RunReceipt {
            plugin_id: "p-1".into(),
            package_id: "pkg-1".into(),
            plugin_run_id: "run-1".into(),
            mode: RunMode::Run,
            status: "running",
            current_package_id: Some("pkg-1".into()),
            next_package_id: None,
            waiting_for: Vec::new(),
            provides: Vec::new(),
            fiber_state: Some("active".into()),
        }
    }

    #[test]
    fn same_triple_returns_wait() {
        let mut r = Registry::new();
        let a = r.join_or_begin("p-1", "pkg-1", RunMode::Run).unwrap();
        let b = r.join_or_begin("p-1", "pkg-1", RunMode::Run).unwrap();
        assert!(matches!(a, StartJoin::Lead(_)));
        assert!(matches!(b, StartJoin::Wait(_)));
        assert_eq!(r.in_flight_waiters("p-1"), 1);
    }

    #[test]
    fn different_package_is_already_starting() {
        let mut r = Registry::new();
        let _ = r.join_or_begin("p-1", "pkg-1", RunMode::Run).unwrap();
        let err = match r.join_or_begin("p-1", "pkg-2", RunMode::Run) {
            Err(e) => e,
            Ok(_) => panic!("expected already starting"),
        };
        assert!(err.contains("already starting"), "{err}");
    }

    #[test]
    fn different_mode_is_already_starting() {
        let mut r = Registry::new();
        let _ = r.join_or_begin("p-1", "pkg-1", RunMode::Run).unwrap();
        let err = match r.join_or_begin("p-1", "pkg-1", RunMode::Update) {
            Err(e) => e,
            Ok(_) => panic!("expected already starting"),
        };
        assert!(err.contains("already starting"), "{err}");
    }

    #[tokio::test]
    async fn waiter_receives_lead_result() {
        let mut r = Registry::new();
        let StartJoin::Lead(tx) = r.join_or_begin("p-1", "pkg-1", RunMode::Run).unwrap() else {
            panic!("expected lead");
        };
        let StartJoin::Wait(rx) = r.join_or_begin("p-1", "pkg-1", RunMode::Run).unwrap() else {
            panic!("expected wait");
        };
        let expected = dummy_ok();
        tx.send(Some(Ok(expected.clone()))).unwrap();
        drop(tx);
        r.end_start("p-1");
        let got = wait_start(rx).await.unwrap();
        assert_eq!(got.plugin_run_id, expected.plugin_run_id);
    }
}
