//! 盘上的变化算谁的。
//!
//! 每个工作区一本账（[`Ledger`]），谁看都翻同一页：看一眼就说出上次到现在变了什么，说过的不再说。
//! 于是一次调用跑之前看一眼、跑完再看一眼，后一眼说的就是它改的。前一眼说出来的是调用之外变的：
//!
//! - 这时有别的调用正跑着（并行的子代理）→ 算那一个的；
//! - 没有，但有后台任务跑着 → 先替它留着。它自己跑完了就算它的；被停掉的（开发服务器这类一直
//!   不退的）不算——那段时间里用户多半也在改，分不清就不赖给 agent；
//! - 都没有 → 用户或别的程序改的，不记。等用户批准的时间也在这里面：`tools/start` 在批准之后才发。
//!
//! 好几个调用（并行的子代理、同一个项目里的几个会话）同时在跑：每个文件给说得最准的那一个——
//! 参数里点了它的名、`cd` 进了它所在的目录。一样准的给刚跑完的那个；别的会话也一样说得通时
//! 标上「说不准」，撤销不动它。
//!
//! 看哪些地方（[`Scope`]）：调用所在的工作区和它里面嵌套的仓库（子模块、克隆进来的），加上
//! 参数里提到的别的仓库（`cd ../other && …`、`workdir`、MCP 工具的绝对路径）。工作区看不到的——`.gitignore` 挡住的、仓库外面的单个文件——
//! 参数里点了名的也比一比。
//!
//! git 起不来、项目太大、看一遍太慢：那个工作区就不看了，只剩编辑工具那一路。

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, Weak};
use std::time::SystemTime;

use cordis::Context;
use serde_json::Value;

use super::ledger::{ignored_by_repo, Delta, Ledger, Moved, Scan};
use super::{
    edit_target, identity_of, page_key, place_of, Caller, Snapshot, TurnChanges, Via, EDIT_TOOLS,
};
use crate::agent::capability::may_touch_files;
use crate::names::JOBS;
use crate::tools::jobs::{JobEnd, JobFinished, Jobs};
use crate::tools::registry::{current_call_id, exec_ctx, ToolStart};

/// 除了自己的工作区，一次调用最多再看这么多个仓库。
const EXTRA_ROOTS: usize = 3;
/// 工作区里嵌套的仓库最多跟着看这么多个，最近动过的优先。
const NESTED_MAX: usize = 8;
/// 参数里最多认这么多个路径、比这么多个点了名的文件。
const MENTIONS_MAX: usize = 200;
const NAMED_MAX: usize = 32;
/// 看不了这么多次就不再看这个工作区。
const STRIKES: u8 = 2;
/// 替后台任务最多留这么多个文件。
const HELD_MAX: usize = 500;
/// 这些目录里的文件点了名也不算（编译产物、依赖）。
const BUILD_DIRS: &[&str] = &[
    ".git",
    "target",
    "node_modules",
    "dist",
    "build",
    ".venv",
    "venv",
    "__pycache__",
];

/// 正在跑的一次调用。
struct Running {
    id: Arc<()>,
    caller: Caller,
    /// 它自己的调用 id 和工具名（`caller` 里的可能是包着它的那一次）。
    call: String,
    tool: String,
    scope: Scope,
    alive: Weak<()>,
    /// 跑完了，正在看它改了什么：几乎同时跑完的别的调用要知道还有它。
    ending: bool,
}

/// 跑完了的一次调用。
struct Done {
    id: Arc<()>,
    caller: Caller,
    scope: Scope,
}

impl Running {
    fn end(&mut self) -> Done {
        self.ending = true;
        Done {
            id: self.id.clone(),
            caller: self.caller.clone(),
            scope: Scope {
                roots: self.scope.roots.clone(),
                named: std::mem::take(&mut self.scope.named),
                hints: self.scope.hints.clone(),
            },
        }
    }
}

/// 还没退出的后台任务。
struct JobWatch {
    id: String,
    caller: Caller,
    roots: Vec<Root>,
    hints: Hints,
    held: Vec<Seen>,
}

/// 一次调用说到了哪些地方（规范路径）：工作目录、`cd` 过去的、点了名的文件和目录。
#[derive(Clone, Debug, Default)]
struct Hints {
    places: Vec<PathBuf>,
    /// `cd` / `workdir` 去了别的目录：最后在哪。
    went: Option<PathBuf>,
    git: bool,
}

impl Hints {
    /// 说到 `place` 有多准：点到的那一级越深越准，没说到是 0。
    fn aim(&self, place: &Path) -> usize {
        let hit = self.places.iter().filter(|p| place.starts_with(p));
        hit.map(|p| p.components().count()).max().unwrap_or(0)
    }

    /// 它是在别处跑的，和 `place` 不沾边。
    fn elsewhere(&self, place: &Path) -> bool {
        self.went.as_ref().is_some_and(|d| !place.starts_with(d))
    }
}

/// 可能改了这些文件的一个调用或后台任务。
struct Party {
    caller: Caller,
    hints: Hints,
    /// 后台任务的 id：改动先替它留着。
    job: Option<String>,
}

/// 看一眼看到的。
struct Seen {
    /// 为了看哪个工作区看到的（[`Root::place`]，认归属用）。
    root: PathBuf,
    /// 变化在哪个仓库里：就是 `root`，或者它里面刚冒出来的一个。
    dir: PathBuf,
    scan: Scan,
}

/// 一个工作区的账本，第一次要看的时候才建。
#[derive(Default)]
struct Book {
    ledger: Option<Ledger>,
    strikes: u8,
}

#[derive(Default)]
pub(super) struct Watch {
    running: Mutex<Vec<Running>>,
    jobs: Mutex<Vec<JobWatch>>,
    /// 按规范路径。
    books: Mutex<HashMap<PathBuf, Arc<Mutex<Book>>>>,
    /// 会话的工作目录 → 它的工作区（问过 git 的结果）。
    homes: Mutex<HashMap<PathBuf, Option<Root>>>,
}

/// 一次调用要看的地方。
#[derive(Default)]
struct Scope {
    /// 工作区的根（调用方的写法），第一个是调用所在的那个。
    roots: Vec<Root>,
    /// 参数里点了名的文件和它们跑之前的样子。
    named: Vec<(PathBuf, Snapshot)>,
    hints: Hints,
}

#[derive(Clone, Debug)]
struct Root {
    /// 调用方的写法，记录里的路径照它写。
    path: PathBuf,
    /// 跟过符号链接的真地方：同一个地方有几种写法（`/tmp` 和 `/private/tmp`），认它。
    place: PathBuf,
    /// 是 git 仓库的根。
    repo: bool,
}

impl Root {
    fn new(path: PathBuf, repo: bool) -> Self {
        Self {
            place: real(&path),
            path,
            repo,
        }
    }
}

fn real(path: &Path) -> PathBuf {
    path.canonicalize().unwrap_or_else(|_| place_of(path))
}

impl TurnChanges {
    /// 一次调用过了所有关卡，马上要跑。
    pub(super) fn call_started(&self, exec: &Context, start: &ToolStart) {
        if EDIT_TOOLS.contains(&start.name.as_str()) {
            // 有命令正跑着：先把它到此刻为止的改动认下来，编辑工具读到的原文才说得清来历。
            if let Some(path) = edit_target(&start.arguments) {
                blocking(|| self.look_while_busy(&path));
            }
            self.begin_edit(exec, &start.call_id, &start.name, &start.arguments);
            return;
        }
        if !may_touch_files(&start.name, &start.arguments) {
            return;
        }
        blocking(|| {
            self.reap();
            let Some(caller) = self.caller(exec, &start.call_id, &start.name) else {
                return;
            };
            let cwd = crate::session::cwd::session_cwd(exec);
            let mut scope = scope_of(&cwd, self.home_of(&cwd), &start.name, &start.arguments);
            self.look_before(&mut scope);
            for (path, before) in &mut scope.named {
                *before = Snapshot::read(path);
            }
            self.watch.running.lock().unwrap().push(Running {
                id: Arc::new(()),
                caller,
                call: start.call_id.clone(),
                tool: start.name.clone(),
                scope,
                alive: start.alive.clone(),
                ending: false,
            });
        });
    }

    /// 一次调用跑完了（被关卡拦下、没真跑的也走到这里）。
    pub(super) fn call_finished(&self, exec: &Context, call: &str, tool: &str) {
        if EDIT_TOOLS.contains(&tool) {
            self.after_edit(exec, call);
            return;
        }
        let identity = identity_of(exec);
        let done = {
            let mut running = self.watch.running.lock().unwrap();
            running
                .iter_mut()
                .rfind(|r| {
                    !r.ending && r.caller.identity == identity && r.call == call && r.tool == tool
                })
                .map(Running::end)
        };
        if let Some(done) = done {
            blocking(|| self.settle_call(done));
        }
    }

    /// 同一个会话里的调用一颗一颗跑，还有一颗没完就是包着这一颗的（插件工具里调 `bash`）：
    /// 对话流里看得见的是外面那一颗。
    pub(super) fn enclosing(&self, identity: &str) -> Option<(String, String)> {
        self.watch
            .running
            .lock()
            .unwrap()
            .iter()
            .find(|r| r.caller.identity == identity && !r.ending && r.alive.strong_count() > 0)
            .map(|r| (r.caller.call.clone(), r.caller.tool.clone()))
    }

    /// 这次调用正在起 / 转出一个后台任务：接着替那一轮看着，直到它结束。
    pub(super) fn job_changed(&self, id: &str) {
        let (Some(exec), Some(call)) = (exec_ctx(), current_call_id()) else {
            return;
        };
        let Some(info) = exec.get::<Jobs>(JOBS).and_then(|jobs| jobs.info(id)) else {
            return;
        };
        if info.done || info.foreground {
            return;
        }
        let identity = identity_of(&exec);
        let watch = {
            let running = self.watch.running.lock().unwrap();
            let Some(run) = running
                .iter()
                .rfind(|r| r.caller.identity == identity && r.call == call)
            else {
                return;
            };
            JobWatch {
                id: id.to_string(),
                caller: run.caller.clone(),
                roots: run.scope.roots.clone(),
                hints: run.scope.hints.clone(),
                held: Vec::new(),
            }
        };
        let mut jobs = self.watch.jobs.lock().unwrap();
        if !jobs.iter().any(|j| j.id == id) {
            jobs.push(watch);
        }
    }

    pub(super) fn job_finished(&self, done: &JobFinished) {
        let job = {
            let mut jobs = self.watch.jobs.lock().unwrap();
            jobs.iter()
                .position(|j| j.id == done.id)
                .map(|i| jobs.remove(i))
        };
        let Some(job) = job else { return };
        if !matches!(done.end, JobEnd::Exited(_) | JobEnd::Signaled) {
            return;
        }
        blocking(|| {
            for seen in job.held {
                self.credit(&job.caller, Via::Background, seen);
            }
            for seen in self.look_all(job.roots.iter().map(|r| (r, false))) {
                self.share(seen, Some((&job.caller, &job.hints, Via::Background)));
            }
        });
    }

    /// 没走到「跑完」就没了的调用（停止时等不及它收尾）：改到哪算哪，记下来。
    pub(super) fn reap(&self) {
        let dead: Vec<Done> = {
            let mut running = self.watch.running.lock().unwrap();
            running
                .iter_mut()
                .filter(|r| !r.ending && r.alive.strong_count() == 0)
                .map(Running::end)
                .collect()
        };
        for run in dead {
            blocking(|| self.settle_call(run));
        }
    }

    /// `path` 现在的内容已经知道是谁写的了：下次看账本不算新变化。
    pub(super) fn know(&self, path: &Path, snapshot: &Snapshot) {
        let books: Vec<_> = self.watch.books.lock().unwrap().values().cloned().collect();
        for book in books {
            let mut book = book.lock().unwrap();
            if let Some(ledger) = book.ledger.as_mut().filter(|l| l.covers(path)) {
                ledger.know(path, snapshot.clone());
            }
        }
    }

    /// 用户经 Dock 改了 `paths`（文件面板、审查里的撤销）：正跑着的命令别把它认成自己的。
    pub fn user_wrote(&self, paths: &[PathBuf]) {
        for path in paths {
            self.know(path, &Snapshot::read(path));
        }
    }

    /// 会话的工作目录归哪个工作区：所在的 git 仓库；它在那个仓库里是被忽略的（仓库里放着的
    /// 草稿目录），仓库的账本看不见它，就自己单独算一个。
    fn home_of(&self, cwd: &Path) -> Option<Root> {
        if let Some(root) = self.watch.homes.lock().unwrap().get(cwd) {
            return root.clone();
        }
        let root = match root_of(cwd, true) {
            Some(root) if root.repo && root.path != cwd && ignored_by_repo(cwd) => {
                fits(cwd).then(|| Root::new(tidy(cwd), false))
            }
            root => root,
        };
        let mut homes = self.watch.homes.lock().unwrap();
        homes.insert(cwd.to_path_buf(), root.clone());
        root
    }

    fn settle_call(&self, run: Done) {
        let mut told: HashSet<PathBuf> = HashSet::new();
        for seen in self.look_all(run.scope.roots.iter().map(|r| (r, false))) {
            told.extend(seen.scan.deltas.iter().map(|d| place_of(&d.path)));
            self.share(seen, Some((&run.caller, &run.scope.hints, Via::Command)));
        }
        let gone = |r: &Running| Arc::ptr_eq(&r.id, &run.id);
        self.watch.running.lock().unwrap().retain(|r| !gone(r));
        let named: Vec<Delta> = run
            .scope
            .named
            .into_iter()
            .filter(|(path, _)| !told.contains(&place_of(path)))
            .filter_map(|(path, before)| {
                let after = Snapshot::read(&path);
                (before != after && self.out_of_sight(&path)).then_some(Delta {
                    path,
                    before,
                    after,
                    exec: false,
                    unsure: false,
                })
            })
            .collect();
        self.note(&run.caller, Via::Command, named, None, 0);
    }

    /// 账本看不到的文件：在工作区里但被忽略，或者哪个工作区都不管它。看得到的已经在上面说过了
    /// （或者早被别的调用认走了）。
    fn out_of_sight(&self, path: &Path) -> bool {
        let books: Vec<_> = self.watch.books.lock().unwrap().values().cloned().collect();
        books.iter().all(|book| {
            let book = book.lock().unwrap();
            match book.ledger.as_ref() {
                Some(ledger) if ledger.covers(path) => ledger.ignores(path),
                _ => true,
            }
        })
    }

    fn credit(&self, caller: &Caller, via: Via, seen: Seen) {
        let Seen { dir, scan, .. } = seen;
        self.note(
            caller,
            via,
            scan.deltas,
            scan.moved.map(|m| (m, dir)),
            scan.omitted,
        );
    }

    /// 一次调用跑之前，要看的地方都看一眼：说出来的都不是它的。工作区里嵌套着的仓库这时补进
    /// 要看的地方。
    fn look_before(&self, scope: &mut Scope) {
        let mut level = scope.roots.clone();
        let mut room = NESTED_MAX;
        while !level.is_empty() {
            let seen = self.look_all(level.iter().map(|r| (r, true)));
            for seen in seen {
                self.share(seen, None);
            }
            level = level
                .iter()
                .flat_map(|root| self.nested_in(root))
                .map(|path| Root::new(path, true))
                .filter(|root| !scope.roots.iter().any(|r| r.place == root.place))
                .take(room)
                .collect();
            room -= level.len();
            scope.roots.extend(level.iter().cloned());
        }
    }

    fn nested_in(&self, root: &Root) -> Vec<PathBuf> {
        let book = self.book(&root.place);
        let book = book.lock().unwrap();
        book.ledger.as_ref().map(Ledger::nested).unwrap_or_default()
    }

    /// 编辑工具要碰 `path` 了：它所在的工作区里有别的调用正跑着才看。
    fn look_while_busy(&self, path: &Path) {
        let place = place_of(path);
        let busy = self
            .watch
            .running
            .lock()
            .unwrap()
            .iter()
            .flat_map(|r| &r.scope.roots)
            .filter(|root| place.starts_with(&root.place))
            .max_by_key(|root| root.place.components().count())
            .cloned();
        if let Some(root) = busy {
            for seen in self.look(&root, false) {
                self.share(seen, None);
            }
        }
    }

    /// 看到的变化分给各自的主人。`done` 是刚跑完的那一个（一样说得通时归它）；还在跑的、
    /// 后台的都可能是主人。一个都没有就是用户或别的程序改的，不记。
    fn share(&self, seen: Seen, done: Option<(&Caller, &Hints, Via)>) {
        if seen.scan.is_empty() {
            return;
        }
        let mut via = Via::Command;
        let mut parties: Vec<Party> = Vec::new();
        if let Some((caller, hints, how)) = done {
            via = how;
            parties.push(Party {
                caller: caller.clone(),
                hints: hints.clone(),
                job: None,
            });
        }
        {
            let running = self.watch.running.lock().unwrap();
            let own = |r: &Running| done.is_some_and(|(c, ..)| c.same_call(&r.caller));
            let here = |r: &&Running| !own(r) && r.scope.roots.iter().any(|x| x.place == seen.root);
            parties.extend(running.iter().rev().filter(here).map(|r| Party {
                caller: r.caller.clone(),
                hints: r.scope.hints.clone(),
                job: None,
            }));
            let jobs = self.watch.jobs.lock().unwrap();
            let here = |j: &&JobWatch| j.roots.iter().any(|x| x.place == seen.root);
            parties.extend(jobs.iter().rev().filter(here).map(|j| Party {
                caller: j.caller.clone(),
                hints: j.hints.clone(),
                job: Some(j.id.clone()),
            }));
        }
        if parties.is_empty() {
            return;
        }
        let mut shares: Vec<Seen> = parties
            .iter()
            .map(|_| Seen {
                root: seen.root.clone(),
                dir: seen.dir.clone(),
                scan: Scan::default(),
            })
            .collect();
        // `place` 归谁：说得最准的那个，一样准的认排在前面的。后台任务多半是开发服务器这类一直
        // 挂着的，有命令正跑着就先算命令的，除非那条命令明摆着在别处。
        let owner = |place: &Path, git: bool| {
            let aim = |p: &Party| (p.hints.aim(place), git && p.hints.git);
            let best = |job: bool| {
                let of = |p: &&Party| p.job.is_some() == job;
                let top = parties.iter().filter(of).map(aim).max()?;
                parties
                    .iter()
                    .position(|p| of(&p) && aim(p) == top)
                    .map(|i| (i, top))
            };
            match (best(false), best(true)) {
                (Some((i, call)), Some((j, job))) => {
                    if job > call && parties[i].hints.elsewhere(place) {
                        j
                    } else {
                        i
                    }
                }
                (Some((i, _)), None) | (None, Some((i, _))) => i,
                (None, None) => 0,
            }
        };
        let pages: Vec<String> = parties.iter().map(|p| page_key(&p.caller.page)).collect();
        for mut delta in seen.scan.deltas {
            let place = place_of(&delta.path);
            let i = owner(&place, false);
            let aim = parties[i].hints.aim(&place);
            delta.unsure = parties.iter().zip(&pages).any(|(p, page)| {
                p.job.is_none() && p.hints.aim(&place) == aim && *page != pages[i]
            });
            shares[i].scan.deltas.push(delta);
        }
        if seen.scan.moved.is_some() || seen.scan.omitted > 0 {
            let i = owner(&place_of(&seen.dir), true);
            shares[i].scan.moved = seen.scan.moved;
            shares[i].scan.omitted = seen.scan.omitted;
        }
        for (i, (party, share)) in parties.iter().zip(shares).enumerate() {
            match &party.job {
                _ if share.scan.is_empty() => {}
                Some(job) => self.hold(job, share),
                None if i == 0 => self.credit(&party.caller, via, share),
                None => self.credit(&party.caller, Via::Command, share),
            }
        }
    }

    /// 先替还在跑的后台任务留着。
    fn hold(&self, job: &str, mut seen: Seen) {
        let mut jobs = self.watch.jobs.lock().unwrap();
        let Some(job) = jobs.iter_mut().find(|j| j.id == job) else {
            return;
        };
        let held: usize = job.held.iter().map(|s| s.scan.deltas.len()).sum();
        let room = HELD_MAX.saturating_sub(held);
        if seen.scan.deltas.len() > room {
            seen.scan.omitted += seen.scan.deltas.len() - room;
            seen.scan.deltas.truncate(room);
        }
        job.held.push(seen);
    }

    /// 几个工作区一起看，各看各的不互相等。
    fn look_all<'a>(&self, roots: impl Iterator<Item = (&'a Root, bool)>) -> Vec<Seen> {
        let roots: Vec<_> = roots.collect();
        if let [(root, open)] = roots[..] {
            return self.look(root, open);
        }
        std::thread::scope(|s| {
            let looks: Vec<_> = roots
                .into_iter()
                .map(|(root, open)| s.spawn(move || self.look(root, open)))
                .collect();
            looks
                .into_iter()
                .flat_map(|look| look.join().unwrap_or_default())
                .collect()
        })
    }

    /// 看一眼 `root` 的账本，里面刚冒出来的仓库也一起看。`open`：没有账本就建一本，刚建的没有
    /// 变化可说；不然只看已经有的。
    fn look(&self, root: &Root, open: bool) -> Vec<Seen> {
        let Some((mut scan, since)) = self.look_one(root, open) else {
            return Vec::new();
        };
        let mut born = std::mem::take(&mut scan.born);
        let seen = |dir: PathBuf, scan| Seen {
            root: root.place.clone(),
            dir,
            scan,
        };
        let mut out = vec![seen(root.path.clone(), scan)];
        while let Some(dir) = born.pop() {
            if out.len() > NESTED_MAX {
                break;
            }
            let book = self.book(&real(&dir));
            let mut book = book.lock().unwrap();
            // 同一个地方以前有过的仓库早没了：旧账作废。
            match Ledger::born(&dir, since) {
                Ok((ledger, mut scan)) => {
                    book.ledger = Some(ledger);
                    born.append(&mut scan.born);
                    out.push(seen(dir, scan));
                }
                Err(why) => {
                    tracing::warn!(root = %dir.display(), "看不了新来的仓库：{why}");
                }
            }
        }
        out
    }

    /// `place`：[`Root::place`]。
    fn book(&self, place: &Path) -> Arc<Mutex<Book>> {
        let mut books = self.watch.books.lock().unwrap();
        books.entry(place.to_path_buf()).or_default().clone()
    }

    /// 只看这一个工作区。带上看之前那一次是什么时候。
    fn look_one(&self, root: &Root, open: bool) -> Option<(Scan, SystemTime)> {
        let book = self.book(&root.place);
        let mut book = book.lock().unwrap();
        if book.strikes >= STRIKES {
            return None;
        }
        let ledger = book.ledger.take();
        if !root.path.is_dir() {
            // 整个删掉了：原文跟着仓库一起没了，只说有几个文件。
            let ledger = ledger?;
            let moved = Some(Moved {
                op: "remove".into(),
                files: ledger.count(),
            });
            let scan = Scan {
                moved,
                ..Scan::default()
            };
            return Some((scan, ledger.looked()));
        }
        let out = match (ledger, open) {
            (Some(mut ledger), _) => {
                let since = ledger.looked();
                ledger.scan().map(|scan| (ledger, Some((scan, since))))
            }
            (None, true) => Ledger::open(&root.path, root.repo).map(|ledger| (ledger, None)),
            (None, false) => return None,
        };
        match out {
            Ok((ledger, scan)) => {
                book.ledger = Some(ledger);
                scan
            }
            Err(why) => {
                // 账本坏了就扔掉重来；老是不行的工作区以后不看。
                book.strikes += 1;
                tracing::warn!(root = %root.path.display(), strikes = book.strikes, "看不了工作区的变化：{why}");
                None
            }
        }
    }
}

/// 看账本要起 git、读盘：别把异步线程占住。
fn blocking<R>(f: impl FnOnce() -> R) -> R {
    use tokio::runtime::{Handle, RuntimeFlavor};
    match Handle::try_current().map(|h| h.runtime_flavor()) {
        Ok(RuntimeFlavor::MultiThread) => tokio::task::block_in_place(f),
        _ => f(),
    }
}

/// 一次调用要看哪些地方：它的工作目录，加上参数里提到的别处。
fn scope_of(cwd: &Path, home: Option<Root>, tool: &str, arguments: &str) -> Scope {
    let mut scope = Scope::default();
    let add = |scope: &mut Scope, root: Option<Root>| {
        let Some(root) = root else { return };
        // 同一个地方的两种写法（`/var` 和 `/private/var`）算一个。不是仓库的目录套在另一个里面：
        // 外面那本账已经看着它了。
        let covered = scope.roots.iter().any(|r| {
            root.place == r.place || (!r.repo && !root.repo && root.place.starts_with(&r.place))
        });
        if scope.roots.len() <= EXTRA_ROOTS && !covered {
            scope.roots.push(root);
        }
    };
    // 工作区自己就放在临时目录里的，里面的不算草稿。
    let scratch = |path: &Path| is_scratch(path) && !place_of(path).starts_with(place_of(cwd));
    add(&mut scope, home);

    let args: Value = serde_json::from_str(arguments).unwrap_or(Value::Null);
    // 相对路径可能是对着这些目录说的：工作目录、`workdir`、命令里 `cd` 过去的。
    let mut bases = vec![cwd.to_path_buf()];
    if tool == "bash" || tool == "monitor" {
        if let Some(dir) = args.get("workdir").and_then(Value::as_str) {
            bases.insert(0, cwd.join(expand_home(dir)));
        }
    }
    let mut words = Vec::new();
    collect_words(&args, &mut words);
    for pair in words.windows(2) {
        if pair[0] == "cd" {
            let dir = bases[0].join(expand_home(&pair[1]));
            if dir.is_dir() {
                bases.insert(0, dir);
            }
        }
    }
    // 在哪个目录里跑，那里就要看（不是仓库也看）；只是提到的目录，是仓库才看。
    for dir in bases.iter().take(bases.len() - 1) {
        if !scratch(dir) {
            add(&mut scope, root_of(dir, true));
        }
    }
    scope.hints.git = words.iter().any(|w| w == "git" || w.ends_with("/git"));
    scope.hints.went = (bases.len() > 1).then(|| place_of(&tidy(&bases[0])));
    scope.hints.places = bases.iter().map(|b| place_of(&tidy(b))).collect();
    let mut named: Vec<PathBuf> = Vec::new();
    for word in words.iter().filter(|w| looks_like_path(w)) {
        let word = expand_home(word);
        let hit = bases.iter().map(|b| b.join(&word)).find(|p| p.exists());
        // 还不存在的：可能正要写它。
        let path = match hit {
            Some(path) => path,
            None if word.is_absolute() && word.parent().is_some_and(Path::is_dir) => word,
            None => continue,
        };
        scope.hints.places.push(place_of(&tidy(&path)));
        if scratch(&path) {
            continue;
        }
        let dir = if path.is_dir() {
            path.as_path()
        } else {
            path.parent().unwrap_or(&path)
        };
        add(&mut scope, root_of(dir, false));
        let path = tidy(&path);
        // 工作区自己放在哪不管，只看它里面的那一段。
        let place = place_of(&path);
        let inside = scope
            .roots
            .iter()
            .find_map(|r| place.strip_prefix(&r.place).ok())
            .unwrap_or(&place);
        let built = inside.components().any(|c| {
            c.as_os_str()
                .to_str()
                .is_some_and(|c| BUILD_DIRS.contains(&c))
        });
        if !path.is_dir() && !built && named.len() < NAMED_MAX && !named.contains(&path) {
            named.push(path);
        }
    }
    // 工作区里还没有的文件由账本认；被忽略的新文件是产物，不算。
    let watched = |p: &Path| {
        scope
            .roots
            .iter()
            .any(|r| place_of(p).starts_with(&r.place))
    };
    named.retain(|p| p.exists() || !watched(p));
    scope.named = named.into_iter().map(|p| (p, Snapshot::Missing)).collect();
    scope
}

/// `dir` 所在的工作区：往上找 git 仓库的根；没有的话，`plain` 就用它自己。整个家目录、根目录
/// 这种不看。
fn root_of(dir: &Path, plain: bool) -> Option<Root> {
    let dir = tidy(dir);
    let repo = dir.ancestors().find(|a| a.join(".git").exists());
    match repo {
        Some(path) if fits(path) => Some(Root::new(path.to_path_buf(), true)),
        _ if plain && dir.is_dir() && fits(&dir) => Some(Root::new(dir, false)),
        _ => None,
    }
}

fn fits(dir: &Path) -> bool {
    let Ok(real) = dir.canonicalize() else {
        return false;
    };
    let home = std::env::var_os("HOME").and_then(|h| Path::new(&h).canonicalize().ok());
    real.parent().is_some()
        && !home.is_some_and(|h| h.starts_with(&real))
        && !scratch_dirs().contains(&real)
}

fn scratch_dirs() -> Vec<PathBuf> {
    [
        std::env::temp_dir(),
        "/tmp".into(),
        "/var/tmp".into(),
        "/dev".into(),
    ]
    .iter()
    .filter_map(|d| d.canonicalize().ok())
    .collect()
}

/// 临时目录里的东西：草稿，不是要给人看的改动。
fn is_scratch(path: &Path) -> bool {
    let real = path
        .canonicalize()
        .or_else(|_| path.parent().unwrap_or(path).canonicalize())
        .unwrap_or_else(|_| path.to_path_buf());
    scratch_dirs().iter().any(|d| real.starts_with(d))
}

/// 去掉路径里的 `.` 和 `..`（只看字面，不跟符号链接）。
fn tidy(path: &Path) -> PathBuf {
    use std::path::Component;
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other),
        }
    }
    out
}

fn expand_home(raw: &str) -> PathBuf {
    match raw.strip_prefix('~') {
        Some(rest) if rest.is_empty() || rest.starts_with('/') => std::env::var_os("HOME")
            .map(|h| Path::new(&h).join(rest.trim_start_matches('/')))
            .unwrap_or_else(|| raw.into()),
        _ => raw.into(),
    }
}

fn looks_like_path(word: &str) -> bool {
    word.len() <= 1024
        && !word.starts_with('-')
        && !word.contains("://")
        && (word.contains('/') || word.contains('.') || word.starts_with('~'))
        && word.chars().any(char::is_alphanumeric)
}

/// 参数里所有的字：每个字符串按空白和 shell 的标点切开；整串本身像路径的（路径里有空格）另加一份。
fn collect_words(value: &Value, out: &mut Vec<String>) {
    match value {
        Value::String(s) => {
            if s.contains(' ') && !s.contains('\n') && looks_like_path(s) {
                out.push(s.clone());
            }
            let cut = |c: char| c.is_whitespace() || "'\"`;|&<>()=,{}[]".contains(c);
            for word in s.split(cut).filter(|w| !w.is_empty()) {
                if out.len() >= MENTIONS_MAX {
                    return;
                }
                out.push(word.to_string());
            }
        }
        Value::Array(items) => items.iter().for_each(|v| collect_words(v, out)),
        Value::Object(map) => map.values().for_each(|v| collect_words(v, out)),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paths(scope: &Scope) -> Vec<String> {
        scope
            .roots
            .iter()
            .map(|r| {
                let name = r.path.file_name().unwrap().to_str().unwrap();
                format!("{name}{}", if r.repo { "" } else { "（不是仓库）" })
            })
            .collect()
    }

    /// 看哪些工作区：自己的一定看；命令里 `cd` 过去的、`workdir`、绝对路径指到的别的仓库也看；
    /// 家目录、临时目录不看。
    #[test]
    fn a_call_is_watched_wherever_it_points() {
        // 系统临时目录算草稿，用仓库自己的 target 放。
        let dir = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR")).unwrap();
        let base = dir.path().canonicalize().unwrap();
        for repo in ["mine", "other", "third"] {
            std::fs::create_dir_all(base.join(repo).join(".git")).unwrap();
            std::fs::create_dir_all(base.join(repo).join("src")).unwrap();
        }
        std::fs::write(base.join("third/src/a.rs"), "a").unwrap();
        std::fs::write(base.join("mine/.env"), "K=1").unwrap();
        let cwd = base.join("mine/src");
        let bash = |command: &str| {
            scope_of(
                &cwd,
                root_of(&cwd, true),
                "bash",
                &serde_json::json!({ "command": command }).to_string(),
            )
        };
        assert_eq!(paths(&bash("cargo fmt")), ["mine"]);
        assert_eq!(
            paths(&bash("cd ../../other && make gen")),
            ["mine", "other"]
        );
        let abs = format!("sed -i '' s/a/b/ {}", base.join("third/src/a.rs").display());
        assert_eq!(paths(&bash(&abs)), ["mine", "third"]);
        assert_eq!(paths(&bash("ls ~ /tmp /")), ["mine"]);
        let mcp = serde_json::json!({ "path": base.join("other/src/new.rs"), "content": "x" });
        assert_eq!(
            paths(&scope_of(
                &cwd,
                root_of(&cwd, true),
                "mcp_fs__write",
                &mcp.to_string()
            )),
            ["mine", "other"]
        );
        let workdir = serde_json::json!({ "command": "make", "workdir": base.join("other") });
        assert_eq!(
            paths(&scope_of(
                &cwd,
                root_of(&cwd, true),
                "bash",
                &workdir.to_string()
            )),
            ["mine", "other"]
        );
        // 点了名的已有文件也比一比（`.env` 多半被忽略）；编译产物不比。
        let named: Vec<PathBuf> = bash("sed -i '' s/1/2/ ../.env && touch target/x")
            .named
            .into_iter()
            .map(|(p, _)| p)
            .collect();
        assert_eq!(named, [base.join("mine/.env")]);
    }
}
