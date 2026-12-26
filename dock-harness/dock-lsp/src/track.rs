//! 盯着改动：改完一个文件，回答「多出了哪些错」。
//!
//! 每台服务器一条队，改动按先后处理：
//!
//! 1. 服务器没起就起；文件它还没见过，先把**改之前**的内容给它看（有的服务器见到第一个文件
//!    才开始加载项目）；
//! 2. 等它把项目看完（没看完时的回答不能当真），记下原来就有的错；
//! 3. 再送盘上最新的内容。
//!
//! [`Tracker::news`] 来取结果。它不傻等：服务器还在起、还在建索引就直接回空，改动留着，下次
//! 取的时候再说；能问的问到为止；只会推送的（TypeScript）按它平时多久开口来等——没有错误
//! 时它一声不吭，等满也等不来。

use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, Weak};
use std::time::{Duration, Instant};

use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver, UnboundedSender};
use tokio::sync::Mutex as TokioMutex;

use super::client::LspClient;
use super::config;
use super::file_uri;
use super::manager::{LspManager, MAX_DOCUMENT};
use super::start;
use super::watch::{EditWatch, Errors, Problem};

/// 服务器最后一次开口之后，安静这么久才算说完（有的分几批说）。
const QUIET: Duration = Duration::from_millis(100);
/// 只会推送的服务器不开口多久就当没有变化：它平时开口用时的两倍，夹在这两个数之间；
/// 还不知道它平时多快就用后一个。
const PATIENCE: (Duration, Duration) = (Duration::from_millis(500), Duration::from_secs(5));
/// 第一次打开文件要现分析，给底多一点时间。
const BASE_LIMIT: Duration = Duration::from_secs(10);
/// 会说到没打开的文件的服务器（看整个项目）刚起来时要陆续说一遍：安静这么久才算说完，不然
/// 本来就有的错会被当成这次改出来的。
const FIRST_QUIET: Duration = Duration::from_secs(2);
/// 建索引最多等多久；还没完就先干活，结果可能不准但不会更糟。
const LOAD_LIMIT: Duration = Duration::from_secs(300);
const TICK: Duration = Duration::from_millis(25);
/// 记住最近读过的几个文件：它们最可能被这次改动牵连。
const MAX_SEEN: usize = 20;
/// 记账的会话数（子代理各算各的），多了丢最久没动的。
const MAX_WATCHES: usize = 64;

type Manager = Arc<TokioMutex<LspManager>>;

/// 一次改动。`who` 是哪段会话；`before` 是改之前的内容，新文件没有。
struct Edit {
    who: String,
    path: PathBuf,
    before: Option<String>,
}

#[derive(Default)]
struct State {
    /// 还没分到队里的改动，按会话数。
    unrouted: HashMap<String, usize>,
    /// 分到队里、还没处理完的：服务器 → 会话 → 几个。
    queued: HashMap<String, HashMap<String, usize>>,
    /// 按（会话，服务器）记账。
    watches: HashMap<(String, String), EditWatch>,
    /// 会话按最近用过排，最近的在后。
    recent: Vec<String>,
    seen: VecDeque<PathBuf>,
    /// 服务器 → 已经等它说完开场那一通的是哪一次启动（停了再起要重新等）。
    settled_in: HashMap<String, u64>,
}

impl State {
    fn use_session(&mut self, who: &str) {
        self.recent.retain(|w| w != who);
        self.recent.push(who.to_string());
        if self.recent.len() > MAX_WATCHES {
            let old = self.recent.remove(0);
            self.watches.retain(|(w, _), _| *w != old);
        }
    }

    fn due(&self, who: &str, server: &str) -> bool {
        self.watches
            .get(&(who.to_string(), server.to_string()))
            .is_some_and(|w| !w.due().is_empty())
    }

    fn watched_by(&self, who: &str) -> Vec<String> {
        let mut servers: Vec<String> = self
            .watches
            .keys()
            .filter(|(w, _)| w == who)
            .map(|(_, s)| s.clone())
            .collect();
        servers.sort();
        servers
    }
}

fn less(counts: &mut HashMap<String, usize>, who: &str) {
    if let Some(n) = counts.get_mut(who) {
        *n -= 1;
        if *n == 0 {
            counts.remove(who);
        }
    }
}

pub struct Tracker {
    state: Arc<Mutex<State>>,
    manager: Manager,
    /// 第一次有改动时才起分拣的任务（[`route`]）：建它的时候不一定在运行时里。
    inbox: OnceLock<UnboundedSender<Edit>>,
}

fn lock(state: &Mutex<State>) -> MutexGuard<'_, State> {
    state.lock().unwrap_or_else(|e| e.into_inner())
}

impl Tracker {
    pub fn new(manager: Manager) -> Self {
        Self {
            state: Arc::default(),
            manager,
            inbox: OnceLock::new(),
        }
    }

    /// `who` 刚改了 `path`。立刻返回；`path` 是绝对路径。
    pub fn edited(&self, who: &str, path: &Path, before: Option<String>) {
        {
            let mut state = lock(&self.state);
            state.use_session(who);
            *state.unrouted.entry(who.to_string()).or_default() += 1;
        }
        let inbox = self.inbox.get_or_init(|| {
            let (tx, rx) = unbounded_channel();
            tokio::spawn(route(rx, self.state.clone(), Arc::downgrade(&self.manager)));
            tx
        });
        let _ = inbox.send(Edit {
            who: who.to_string(),
            path: path.to_path_buf(),
            before,
        });
    }

    /// 读过 `path`。只记下来，不起服务器。
    pub fn seen(&self, path: &Path) {
        let mut state = lock(&self.state);
        state.seen.retain(|p| p != path);
        state.seen.push_back(path.to_path_buf());
        if state.seen.len() > MAX_SEEN {
            state.seen.pop_front();
        }
    }

    /// `who` 还不知道的新错误，按文件排。`all` 连没改的文件一起看；最多等 `limit`。
    pub async fn news(
        &self,
        who: &str,
        all: bool,
        limit: Duration,
    ) -> Vec<(PathBuf, Vec<Problem>)> {
        let servers = {
            let state = lock(&self.state);
            let servers = state.watched_by(who);
            let coming = state.unrouted.contains_key(who)
                || state.queued.values().any(|q| q.contains_key(who))
                || servers.iter().any(|s| state.due(who, s));
            if !coming && (!all || servers.is_empty()) {
                return Vec::new();
            }
            servers
        };
        {
            let mut mgr = self.manager.lock().await;
            for server in &servers {
                // 没有在等结果的改动时，只在收尾那次看盘上变没变。
                if all || lock(&self.state).due(who, server) {
                    mgr.resync(server);
                }
            }
        }
        let deadline = Instant::now() + limit;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() || !self.worth_waiting(who, all, left).await {
                break;
            }
            tokio::time::sleep(TICK).await;
        }
        let mut out = Vec::new();
        let servers = lock(&self.state).watched_by(who);
        for server in servers {
            out.extend(self.collect(who, &server, all).await);
        }
        out.sort_by(|a, b| a.0.cmp(&b.0));
        out
    }

    /// 再等一会儿（最多 `left`）有没有用。
    async fn worth_waiting(&self, who: &str, all: bool, left: Duration) -> bool {
        let servers: BTreeSet<String> = {
            let state = lock(&self.state);
            if state.unrouted.contains_key(who) {
                return true;
            }
            let queued = state.queued.iter().filter(|(_, q)| q.contains_key(who));
            queued
                .map(|(s, _)| s.clone())
                .chain(state.watched_by(who))
                .collect()
        };
        let mgr = self.manager.lock().await;
        servers.iter().any(|server| {
            // 没起来、还在看项目：等不起，下次再说。
            let Some(client) = mgr.clients.get(server).filter(|c| ready(c)) else {
                return false;
            };
            let state = lock(&self.state);
            if state
                .queued
                .get(server)
                .is_some_and(|q| q.contains_key(who))
            {
                return true;
            }
            let Some(watch) = state.watches.get(&(who.to_string(), server.clone())) else {
                return false;
            };
            let open = mgr.open.get(server).filter(|_| all);
            let open = open.into_iter().flatten().map(|(path, _)| path);
            match pending(client, watch.due().iter().chain(open)) {
                Pending::No => false,
                Pending::Soon => true,
                Pending::In(expected) => expected <= left,
            }
        })
    }

    async fn collect(&self, who: &str, server: &str, all: bool) -> Vec<(PathBuf, Vec<Problem>)> {
        let mut mgr = self.manager.lock().await;
        let Some(client) = mgr.clients.get(server).filter(|c| ready(c)) else {
            return Vec::new();
        };
        let now = errors(client);
        let open = mgr.open.get(server).cloned().unwrap_or_default();
        let mut state = lock(&self.state);
        let Some(watch) = state
            .watches
            .get_mut(&(who.to_string(), server.to_string()))
        else {
            return Vec::new();
        };
        // 改过东西之后才打开的（查询时顺手开的）没记过底。
        for (path, _) in &open {
            if let Some(items) = now.get(path).filter(|_| !watch.due().contains(path)) {
                watch.adopt(path, items, line_of);
            }
        }
        let news = watch.take(&now, all);
        // 它不开口也往下走，但没正式回过话的文件留着：晚到的错误下次照样说。
        let quiet = pending(client, watch.due()) == Pending::No;
        let done: Vec<PathBuf> = watch
            .due()
            .iter()
            .filter(|path| quiet && answered(client, path))
            .cloned()
            .collect();
        for path in &done {
            watch.answered(path);
        }
        drop(state);
        mgr.touch(server);
        news
    }
}

/// 盘上这个文件的第 `line` 行（从 1 起）。
fn line_of(path: &Path, line: u32) -> Option<String> {
    let text = std::fs::read_to_string(path).ok()?;
    let line = text.lines().nth(line.checked_sub(1)? as usize)?;
    Some(line.to_string())
}

fn ready(client: &LspClient) -> bool {
    !client.main_loop.is_finished() && client.loading.busy().is_none()
}

/// 服务器对几个文件的最新内容还欠不欠话。
#[derive(Debug, PartialEq)]
enum Pending {
    /// 都说完了（或者早该说了还没说：没有变化）。
    No,
    Soon,
    /// 照它平时的速度还要这么久。
    In(Duration),
}

/// 对这个文件的最新内容正式回过话；没开着的没什么可回的。
fn answered(client: &LspClient, path: &Path) -> bool {
    file_uri(path)
        .ok()
        .and_then(|uri| Some((client.documents.sent(uri.as_str())?.version, uri)))
        .is_none_or(|(version, uri)| client.diagnostics.answered_for(uri.as_str(), version))
}

fn pending<'a>(client: &LspClient, paths: impl IntoIterator<Item = &'a PathBuf>) -> Pending {
    // 有的服务器问了一定答；别的只有错误变了才开口。
    let answers = client.policy.advertises_pull && !client.diagnostics.server_publishes();
    let usual = client.diagnostics.latency();
    let patience = usual.map_or(PATIENCE.1, |l| (l * 2).clamp(PATIENCE.0, PATIENCE.1));
    let mut longest: Option<Duration> = None;
    for path in paths {
        let Ok(uri) = file_uri(path) else { continue };
        // 没开着（删了、让位了）：没什么可等的。
        let Some(sent) = client.documents.sent(uri.as_str()) else {
            continue;
        };
        if client.diagnostics.answered_for(uri.as_str(), sent.version) {
            continue;
        }
        if answers {
            return Pending::Soon;
        }
        let waited = sent.at.elapsed();
        if waited < patience {
            let expected = usual.unwrap_or_default().saturating_sub(waited);
            longest = longest.max(Some(expected));
        }
    }
    match longest {
        Some(expected) => Pending::In(expected),
        None if client.diagnostics.quiet_for().is_some_and(|q| q < QUIET) => Pending::Soon,
        None => Pending::No,
    }
}

/// 服务器眼下说过的错误，只留 error 一级。
fn errors(client: &LspClient) -> Errors {
    use async_lsp::lsp_types::{DiagnosticSeverity, Url};
    let mut out = Errors::new();
    for (uri, items) in client.diagnostics.all() {
        let Some(path) = Url::parse(&uri).ok().and_then(|u| u.to_file_path().ok()) else {
            continue;
        };
        let mut problems: Vec<Problem> = items
            .into_iter()
            .filter(|d| d.severity == Some(DiagnosticSeverity::ERROR))
            .map(|d| Problem {
                line: d.range.start.line + 1,
                column: d.range.start.character + 1,
                message: d.message,
                source: d.source,
            })
            .collect();
        problems.sort_by_key(|p| (p.line, p.column));
        // 同一处同一句说两遍（rust-analyzer 对 trait 不满足就这样）算一条。
        problems.dedup();
        out.insert(path, problems);
    }
    out
}

/// 把改动分到各台服务器的队里。没有服务器管的直接放掉。
async fn route(
    mut inbox: UnboundedReceiver<Edit>,
    state: Arc<Mutex<State>>,
    manager: Weak<TokioMutex<LspManager>>,
) {
    let mut lanes: HashMap<String, UnboundedSender<Edit>> = HashMap::new();
    while let Some(edit) = inbox.recv().await {
        let Some(mgr) = manager.upgrade() else { return };
        let server = wanted(&mgr, &edit.path).await;
        drop(mgr);
        let mut now = lock(&state);
        less(&mut now.unrouted, &edit.who);
        let Some(server) = server else { continue };
        let queued = now.queued.entry(server.clone()).or_default();
        *queued.entry(edit.who.clone()).or_default() += 1;
        drop(now);
        let lane = lanes.entry(server.clone()).or_insert_with(|| {
            let (tx, rx) = unbounded_channel();
            tokio::spawn(serve(server, rx, state.clone(), manager.clone()));
            tx
        });
        let _ = lane.send(edit);
    }
}

/// 管这个文件、又没关掉诊断的服务器。项目外面的文件不管：没有工程配置，报的都是假错。
async fn wanted(manager: &Manager, path: &Path) -> Option<String> {
    if !path.starts_with(&manager.lock().await.workspace_root) {
        return None;
    }
    let (server, _) = start::server_for(manager, path).await?;
    let mgr = manager.lock().await;
    mgr.servers.get(&server)?.diagnostics().then_some(server)
}

/// 一台服务器的队。
async fn serve(
    server: String,
    mut lane: UnboundedReceiver<Edit>,
    state: Arc<Mutex<State>>,
    manager: Weak<TokioMutex<LspManager>>,
) {
    while let Some(first) = lane.recv().await {
        let up = match manager.upgrade() {
            Some(manager) => start::ensure(&manager, &server).await,
            None => return,
        };
        // 等的时候又来了几个，一起处理。
        let mut edits = vec![first];
        while let Ok(edit) = lane.try_recv() {
            edits.push(edit);
        }
        let who: Vec<String> = edits.iter().map(|e| e.who.clone()).collect();
        match up {
            Ok(()) => _ = process(&server, edits, &state, &manager).await,
            Err(e) => tracing::debug!(server, error = %e, "no diagnostics from this server"),
        }
        let mut now = lock(&state);
        if let Some(queued) = now.queued.get_mut(&server) {
            for who in &who {
                less(queued, who);
            }
        }
    }
}

/// 处理一批改动。项目关了、服务器没了就半路放手，回 `None`。
async fn process(
    server: &str,
    edits: Vec<Edit>,
    state: &Mutex<State>,
    manager: &Weak<TokioMutex<LspManager>>,
) -> Option<()> {
    // 同一个文件连改几次，底是第一次改之前的样子。
    let mut paths: Vec<PathBuf> = Vec::new();
    let mut before: HashMap<PathBuf, String> = HashMap::new();
    let mut created: Vec<PathBuf> = Vec::new();
    for edit in &edits {
        if !paths.contains(&edit.path) {
            paths.push(edit.path.clone());
            match &edit.before {
                Some(text) => _ = before.insert(edit.path.clone(), text.clone()),
                None => created.push(edit.path.clone()),
            }
        }
    }

    // 每次改动动了哪些行：盘上已经是最新的，同一个文件拿第一次改之前的来比。
    let changes: Vec<(String, String)> = before
        .iter()
        .filter_map(|(path, old)| Some((old.clone(), std::fs::read_to_string(path).ok()?)))
        .collect();
    // 还没打开过、要先看旧内容的；和这次新打开的全部文件。
    let cold: Vec<(PathBuf, String)>;
    let mut fresh: Vec<PathBuf> = Vec::new();
    // 这台服务器起来之后头一回干活。
    let first;
    {
        let manager = manager.upgrade()?;
        let mut mgr = manager.lock().await;
        let client = mgr.clients.get(server)?;
        let run = client.lifecycle_id;
        first = lock(state).settled_in.insert(server.to_string(), run) != Some(run);
        let open = |p: &Path| file_uri(p).is_ok_and(|uri| client.documents.contains(uri.as_str()));
        cold = before
            .into_iter()
            .filter(|(path, text)| !open(path) && text.len() as u64 <= MAX_DOCUMENT)
            .collect();
        // 最近读过的也打开：它们最可能被这次改动牵连。
        let ours = |p: &Path| {
            p.starts_with(&mgr.workspace_root)
                && config::resolve_server(&mgr.servers, p).is_some_and(|(name, _)| name == server)
        };
        let seen = lock(state).seen.clone();
        let seen: Vec<PathBuf> = seen
            .into_iter()
            .filter(|p| !paths.contains(p) && !open(p) && ours(p))
            .collect();
        for (path, text) in &cold {
            mgr.show(server, path, text, None);
            fresh.push(path.clone());
        }
        mgr.sync(server, &seen);
        fresh.extend(seen);
    }
    let mut loading = false;
    let mut deadline = Instant::now() + BASE_LIMIT;
    let give_up = Instant::now() + LOAD_LIMIT;
    while first || !fresh.is_empty() {
        // 看大项目要几分钟：每次现拿 manager，项目关了就能放手。
        let manager = manager.upgrade()?;
        let mut mgr = manager.lock().await;
        let client = mgr.clients.get(server)?;
        if client.loading.busy().is_some() && Instant::now() < give_up {
            loading = true;
        } else if std::mem::take(&mut loading) {
            // 没看完时说的话作废：把旧内容再给它看一遍、重新问一遍。有的（csharp-ls）加载时
            // 不管已经打开的文件，按盘上的算，而盘上已经是改过的了。
            let asks = client.policy.advertises_pull;
            for (path, text) in &cold {
                mgr.show(server, path, text, None);
            }
            if asks {
                mgr.clients.get(server)?.pull.refresh_all();
            }
            deadline = Instant::now() + BASE_LIMIT;
        } else {
            let quiet = client.diagnostics.quiet_for();
            let talking = first
                && quiet.is_some_and(|q| q < FIRST_QUIET)
                && errors(client)
                    .keys()
                    .any(|p| !fresh.contains(p) && !paths.contains(p));
            let done = !talking && pending(client, &fresh) == Pending::No;
            if done || Instant::now() >= deadline {
                break;
            }
        }
        drop(mgr);
        drop(manager);
        tokio::time::sleep(TICK).await;
    }

    let manager = manager.upgrade()?;
    let mut mgr = manager.lock().await;
    let now = errors(mgr.clients.get(server)?);
    let open = mgr.open.get(server).into_iter().flatten();
    let open: HashSet<PathBuf> = open.map(|(path, _)| path.clone()).collect();
    let sessions: HashSet<&String> = edits.iter().map(|e| &e.who).collect();
    {
        let mut state = lock(state);
        for who in sessions {
            let key = (who.clone(), server.to_string());
            let watch = state.watches.entry(key).or_default();
            watch.before_edit(&now, &paths, &open, line_of);
            for path in &created {
                watch.created(path);
            }
            for (old, new) in &changes {
                watch.changed(old, new);
            }
        }
    }
    mgr.sync(server, &paths);
    mgr.touch(server);
    let mut state = lock(state);
    for edit in &edits {
        let key = (edit.who.clone(), server.to_string());
        if let Some(watch) = state.watches.get_mut(&key) {
            watch.sent(&edit.path);
        }
    }
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::Fake;
    use crate::{LspBackendAdapter, LspManager};
    use serde_json::{json, Value};
    use std::sync::atomic::Ordering;

    struct Project {
        dir: tempfile::TempDir,
        fake: Arc<Fake>,
        lsp: LspBackendAdapter,
    }

    impl Project {
        async fn new(extra: Value) -> Self {
            let dir = tempfile::tempdir().unwrap();
            let fake = Arc::new(Fake::default());
            fake.delay_ms.store(30, Ordering::Relaxed);
            let mut config = json!({
                "command": fake.serve().await,
                "transport": "socket",
                "extensionToLanguage": { ".x": "x" },
            });
            for (k, v) in extra.as_object().unwrap() {
                config[k] = v.clone();
            }
            let servers = [("fake".to_string(), serde_json::from_value(config).unwrap())];
            let lsp = LspBackendAdapter::new(Arc::new(TokioMutex::new(LspManager::new(
                servers.into(),
                dir.path().to_path_buf(),
                true,
                crate::notify::ToolNotificationHandle::noop(),
            ))));
            Self { dir, fake, lsp }
        }

        fn path(&self, name: &str) -> PathBuf {
            self.dir.path().canonicalize().unwrap().join(name)
        }

        fn write(&self, name: &str, text: &str) {
            std::fs::write(self.path(name), text).unwrap();
        }

        /// 像工具那样改一个文件。
        fn edit(&self, name: &str, text: &str) {
            let before = std::fs::read_to_string(self.path(name)).ok();
            self.write(name, text);
            self.lsp.edited("me", &self.path(name), before);
        }

        async fn news(&self, all: bool) -> Vec<String> {
            self.news_of("me", all).await
        }

        async fn news_of(&self, who: &str, all: bool) -> Vec<String> {
            let news = self.lsp.news(who, all, Duration::from_millis(1500)).await;
            news.into_iter()
                .flat_map(|(path, items)| {
                    let name = path.file_name().unwrap().to_string_lossy().into_owned();
                    items
                        .into_iter()
                        .map(move |p| format!("{name}:{} {}", p.line, p.message))
                })
                .collect()
        }

        /// 服务器起来、看完项目之前取什么都是空手而归：等到它真报得出错来，再把错改掉。
        async fn warm(&self) {
            self.write("warm.x", "DEF warm\n");
            self.edit("warm.x", "DEF warm\nBAD warming\n");
            let from = Instant::now();
            while self.news(false).await.is_empty() {
                assert!(from.elapsed() < Duration::from_secs(20), "服务器没起来");
                tokio::time::sleep(TICK).await;
            }
            self.edit("warm.x", "DEF warm\nDEF up\n");
            assert!(self.news(true).await.is_empty());
        }
    }

    #[tokio::test]
    async fn a_new_error_is_reported_once_and_old_ones_never() {
        let p = Project::new(json!({})).await;
        p.warm().await;
        p.write("a.x", "BAD old\nDEF a\n");
        p.edit("a.x", "DEF first\nBAD old\nDEF a\nUSE gone\n");
        assert_eq!(
            p.news(false).await,
            ["a.x:4 no gone"],
            "旧错挪了行也不算新的"
        );
        assert!(p.news(false).await.is_empty());
        assert!(p.news(true).await.is_empty(), "报过的不再报");
        p.edit("a.x", "DEF gone\nBAD old\nDEF a\nUSE gone\n");
        assert!(p.news(false).await.is_empty());
    }

    /// 正在记底的时候来取：不能把摆着的旧内容提前换成盘上的，那样新错误全成了「本来就有」。
    #[tokio::test]
    async fn asking_while_the_base_is_taken_does_not_spoil_it() {
        let p = Project::new(json!({})).await;
        p.warm().await;
        p.fake.delay_ms.store(200, Ordering::Relaxed);
        p.write("a.x", "BAD old\n");
        p.edit("a.x", "BAD old\nBAD new\n");
        tokio::time::sleep(Duration::from_millis(80)).await;
        let mut got = Vec::new();
        for _ in 0..4 {
            got.extend(p.news(false).await);
        }
        assert_eq!(got, ["a.x:2 BAD new"]);
    }

    /// 改坏了别的文件：下一步不说，收尾时说一次。那个文件要读过（开着才看得见）。
    #[tokio::test]
    async fn breaking_another_file_shows_in_the_full_look() {
        let p = Project::new(json!({})).await;
        p.write("lib.x", "DEF add\n");
        p.write("caller.x", "USE add\n");
        p.lsp.seen(&p.path("lib.x"));
        p.lsp.seen(&p.path("caller.x"));
        p.warm().await;
        p.edit("lib.x", "DEF add2\n");
        assert!(p.news(false).await.is_empty());
        assert_eq!(p.news(true).await, ["caller.x:1 no add"]);
        assert!(p.news(true).await.is_empty());
    }

    /// 改完才打开的文件（查询时顺手开的）：这次改坏的要报，本来就坏的不报。
    #[tokio::test]
    async fn a_file_opened_by_a_query_after_the_edit_is_not_overlooked() {
        let p = Project::new(json!({})).await;
        p.lsp.seen(&p.path("lib.x"));
        p.write("lib.x", "DEF width\n");
        p.warm().await;
        p.write("caller.x", "USE width\nUSE unrelated\n");
        p.edit("lib.x", "DEF height\n");
        assert!(p.news(false).await.is_empty());
        let query = serde_json::from_value(json!({
            "operation": "hover", "file_path": p.path("caller.x"), "line": 0, "character": 0
        }))
        .unwrap();
        crate::LspBackend::dispatch(&p.lsp, &query).await;
        assert_eq!(p.news(true).await, ["caller.x:1 no width"]);
        assert!(p.news(true).await.is_empty());
    }

    /// 没有错的改动不该等满：服务器不会为它开口。
    #[tokio::test]
    async fn a_clean_edit_does_not_wait_for_the_whole_limit() {
        let p = Project::new(json!({})).await;
        p.warm().await;
        p.edit("warm.x", "DEF warm\nDEF up\nDEF more\n");
        let from = Instant::now();
        assert!(p.news(false).await.is_empty());
        assert!(
            from.elapsed() < Duration::from_millis(1000),
            "{:?}",
            from.elapsed()
        );
        // 没改过东西的会话一点不等。
        let from = Instant::now();
        assert!(p.news_of("someone else", true).await.is_empty());
        assert!(from.elapsed() < Duration::from_millis(20));
    }

    /// 平时快、这次慢（PHP 的服务器打开时马上说，改了要攒一秒）：等够了先往下走，晚到的不漏。
    #[tokio::test]
    async fn an_answer_later_than_usual_is_not_lost() {
        let p = Project::new(json!({})).await;
        p.warm().await;
        p.fake.delay_ms.store(1200, Ordering::Relaxed);
        p.edit("warm.x", "BAD slow\n");
        assert!(p.news(false).await.is_empty(), "平时 30 毫秒，等半秒就够了");
        tokio::time::sleep(Duration::from_millis(1000)).await;
        assert_eq!(p.news(false).await, ["warm.x:1 BAD slow"]);
    }

    /// 服务器慢：这一步赶不上，下一步补上，不会漏。
    #[tokio::test]
    async fn a_late_answer_is_picked_up_next_time() {
        let p = Project::new(json!({})).await;
        p.warm().await;
        p.edit("warm.x", "BAD quick\n");
        assert_eq!(p.news(false).await.len(), 1);
        p.fake.delay_ms.store(400, Ordering::Relaxed);
        p.edit("warm.x", "BAD quick\nBAD slow\n");
        let short = p.lsp.news("me", false, Duration::from_millis(150)).await;
        assert!(short.is_empty(), "{short:?}");
        assert_eq!(p.news(false).await, ["warm.x:2 BAD slow"]);
    }

    /// 还在建索引：一点不等，改动也不丢。
    #[tokio::test]
    async fn an_indexing_server_is_not_waited_for() {
        let p = Project::new(json!({})).await;
        p.fake.loading.store(true, Ordering::Relaxed);
        p.write("a.x", "DEF a\n");
        p.edit("a.x", "BAD now\n");
        tokio::time::sleep(Duration::from_millis(300)).await;
        let from = Instant::now();
        assert!(p.news(false).await.is_empty());
        assert!(
            from.elapsed() < Duration::from_millis(300),
            "{:?}",
            from.elapsed()
        );
        p.fake.loading.store(false, Ordering::Relaxed);
        tokio::time::sleep(Duration::from_millis(400)).await;
        assert_eq!(p.news(false).await, ["a.x:1 BAD now"]);
    }

    /// 命令改了开着的文件：收尾时按盘上的新内容看；删掉的不再报。
    #[tokio::test]
    async fn files_changed_behind_our_back_are_read_again() {
        let p = Project::new(json!({})).await;
        p.warm().await;
        p.write("warm.x", "DEF warm\nBAD from sed\n");
        assert_eq!(p.news(true).await, ["warm.x:2 BAD from sed"]);
        std::fs::remove_file(p.path("warm.x")).unwrap();
        assert!(p.news(true).await.is_empty());
    }

    /// 关掉诊断、没有服务器管、项目外面的文件：都不起服务器，也不等。
    #[tokio::test]
    async fn unwanted_files_start_nothing() {
        let off = Project::new(json!({ "diagnostics": false })).await;
        off.edit("a.x", "BAD\n");
        let on = Project::new(json!({})).await;
        on.edit("readme.md", "BAD\n");
        let outside = tempfile::tempdir().unwrap();
        let elsewhere = outside.path().join("b.x");
        std::fs::write(&elsewhere, "BAD\n").unwrap();
        on.lsp.edited("me", &elsewhere, None);
        for p in [&off, &on] {
            assert!(p.news(true).await.is_empty());
            assert_eq!(p.fake.writes.load(Ordering::Relaxed), 0);
        }
    }

    async fn real(command: &str, files: &[(&str, &str)], name: &str, broken: &str) -> Vec<String> {
        assert!(
            crate::config::command_on_path(command),
            "{command} 不在 PATH 上"
        );
        let dir = tempfile::tempdir().unwrap();
        for (path, text) in files {
            let path = dir.path().join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        let hub = crate::LspHub::default();
        let lsp = hub.for_root(dir.path());
        let path = dir.path().canonicalize().unwrap().join(name);
        let before = std::fs::read_to_string(&path).unwrap();
        std::fs::write(&path, broken).unwrap();
        lsp.edited("me", &path, Some(before));
        for _ in 0..60 {
            let news = lsp.news("me", false, Duration::from_millis(1500)).await;
            if !news.is_empty() {
                let items = news.into_iter().flat_map(|(_, items)| items);
                return items
                    .map(|p| format!("{}: {}", p.line, p.message))
                    .collect();
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
        Vec::new()
    }

    #[tokio::test]
    #[ignore = "要本机装了 rust-analyzer"]
    async fn rust_analyzer_reports_what_an_edit_broke() {
        let manifest = "[package]\nname = \"p\"\nversion = \"0.1.0\"\nedition = \"2021\"\n";
        let good = "pub fn add(a: u32, b: u32) -> u32 {\n    a + b\n}\n";
        let broken = format!("{good}pub fn two() -> u32 {{\n    adx(1, 1)\n}}\n");
        let files = [("Cargo.toml", manifest), ("src/lib.rs", good)];
        let news = real("rust-analyzer", &files, "src/lib.rs", &broken).await;
        assert_eq!(news, ["5: no such value in this scope"]);
    }

    #[tokio::test]
    #[ignore = "要本机装了 typescript-language-server"]
    async fn typescript_reports_what_an_edit_broke() {
        let good = "export const n: number = 1;\n";
        let broken = "export const n: number = \"x\";\n";
        let files = [("tsconfig.json", "{}"), ("a.ts", good)];
        let news = real("typescript-language-server", &files, "a.ts", broken).await;
        assert_eq!(
            news,
            ["1: Type 'string' is not assignable to type 'number'."]
        );
    }
}
