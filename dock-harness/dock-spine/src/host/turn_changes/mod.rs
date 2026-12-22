//! 每一轮改了哪些文件、是哪次调用改的：这一轮的改动是「第一次碰之前」和「现在」之差
//! （增删行数、统一 diff），也能撤销回原文。
//!
//! 两条来路（[`Via`]）：
//!
//! - **编辑工具**（`search_replace` / `write_file`）：跑之前存下目标文件的原文，跑完再看一眼。
//!   改的是哪个文件写在参数里，准。
//! - **别的会动文件的调用**（命令、MCP / 插件工具……，见
//!   [`may_touch_files`](crate::agent::capability::may_touch_files)）：看不出它要
//!   改什么，就看盘上到底变了什么——跑之前、跑完各看一遍工作区的账本（[`ledger`]），两次之间
//!   变了的算它的。后台任务自己跑完时再看一遍，算起它的那一轮。怎么分清是谁的见 [`watch`]。
//!
//! 其余：
//!
//! - 轮次按这一页日志里第几条用户消息算（`ordinal`，从 0 起；和网关投影的 `user_turns` 同序）。
//!   记录里另存那条消息的时刻：撤回（rewind）之后同一个序号换了人，旧记录作废、删掉。
//!   从盘上读回来的会话时刻只到秒，按秒认（[`same_user`]）。
//! - 子代理（含 workflow 派的）改的算进派它那一页当前这一轮。
//! - 落盘在会话目录 `turn_changes/<ordinal>.json`（原文和改后全文都在里面，撤销要用）；
//!   会话还没落盘就只在内存里。单个文件超过 [`MAX_FILE_BYTES`] 或不是 UTF-8 只记「改过」，
//!   不存原文，也撤销不了。
//! - 撤销：文件现在还是这一轮改完的样子才恢复；之后又被改过的（用户、后面的轮次），或者这一轮
//!   中间夹着别人的改动，都不动，报冲突。
//!
//! 有变化发 [`crate::TURN_CHANGES_CHANGED`]（[`TurnChangesChanged`]），网关推成
//! `turn/changes/updated`。

pub mod diff;
mod ledger;
mod watch;

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use cordis::{plugin, Context, Inject, Plugin};
use dock_base::types::{is_main_identity, LogEvent, ToolResult};
use serde::{Deserialize, Serialize};

use crate::host::tabs::Tabs;
use crate::names::{
    JOB_CHANGED, JOB_FINISHED, SESSIONS, SESSION_TURN_END, SUBAGENTS, TABS, TOOLS_EXECUTE,
    TOOLS_START, TURN_CHANGES, TURN_CHANGES_CHANGED,
};
use crate::session::log::{PageTurnEnd, Sessions};
use crate::tools::jobs::{JobChanged, JobFinished};
use crate::tools::registry::ToolStart;
use crate::tools::task::Subagents;
use ledger::{Delta, Moved};
use watch::Watch;

pub use diff::{diff_stat, unified_diff, DiffStat};

/// 参数里写明了要改哪个文件的工具。
const EDIT_TOOLS: &[&str] = &["search_replace", "write_file"];
/// 单个文件超过这么大不存原文（只记「改过」）。
pub const MAX_FILE_BYTES: u64 = 1024 * 1024;
/// 一轮最多记这么多个文件，再多的只数个数。
const MAX_FILES: usize = 200;
/// 一轮存的原文和改后全文加起来最多这么大，再多的只记「改过」。
const MAX_TURN_BYTES: usize = 32 * 1024 * 1024;
const RECORD_VERSION: u32 = 1;
const DIR: &str = "turn_changes";

/// 文件某一刻的样子。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Snapshot {
    /// 文件不存在。
    Missing,
    Text {
        text: String,
    },
    /// 太大 / 不是文本：只知道它在，不存内容。`len` / `modified_ms` 用来判断它变没变。
    Skipped {
        reason: String,
        len: u64,
        modified_ms: u64,
    },
}

impl Snapshot {
    pub fn read(path: &Path) -> Self {
        let Ok(meta) = std::fs::metadata(path) else {
            return Self::Missing;
        };
        let skipped = |reason: &str| Self::Skipped {
            reason: reason.into(),
            len: meta.len(),
            modified_ms: meta.modified().map(unix_ms).unwrap_or(0),
        };
        if meta.is_dir() {
            return skipped("是目录");
        }
        if meta.len() > MAX_FILE_BYTES {
            return skipped("文件太大");
        }
        match std::fs::read(path).map(String::from_utf8) {
            Ok(Ok(text)) => Self::Text { text },
            Ok(Err(_)) => skipped("不是文本文件"),
            Err(e) => skipped(&format!("读不了：{e}")),
        }
    }

    fn text(&self) -> Option<&str> {
        match self {
            Self::Text { text } => Some(text),
            _ => None,
        }
    }

    fn skipped(&self) -> Option<&str> {
        match self {
            Self::Skipped { reason, .. } => Some(reason),
            _ => None,
        }
    }

    fn bytes(&self) -> usize {
        self.text().map_or(0, str::len)
    }

    /// 只留「改过」，不留内容。
    fn without_text(self) -> Self {
        match self {
            Self::Text { text } => Self::Skipped {
                reason: "这一轮改得太多，没存内容".into(),
                len: text.len() as u64,
                modified_ms: 0,
            },
            other => other,
        }
    }
}

/// 怎么知道这个文件被改了。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Via {
    /// 编辑工具，改哪个文件写在参数里。
    Edit,
    /// 别的调用（命令、MCP / 插件工具）跑的时候变的。
    Command,
    /// 后台任务跑的时候变的。
    Background,
}

impl Via {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Edit => "edit",
            Self::Command => "command",
            Self::Background => "background",
        }
    }
}

/// 一次调用对一个文件的改动。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Touch {
    /// `ToolCall::id`，和对话流里那次调用是同一个。
    pub call: String,
    pub tool: String,
    /// 子代理改的：它的 id。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    pub via: Via,
    pub added: usize,
    pub removed: usize,
}

/// 整批进出的文件（切分支、拉取、克隆、删掉整个仓库）：只数个数，不当成改了文件。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitMove {
    pub call: String,
    /// `checkout` / `pull` / `merge` / `rebase` / `reset`；`clone` / `worktree`（新检出的）、
    /// `add`（现成的仓库挪了进来）、`remove`（整个仓库删了）。
    pub op: String,
    pub files: usize,
    /// 哪个仓库（显示用）；`None` = 会话所在的那个。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dir: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct FileRecord {
    path: PathBuf,
    /// 规范写法（[`place_of`]）：同一个文件从不同写法来的改动记在一条上。不落盘。
    #[serde(skip)]
    place: PathBuf,
    before: Snapshot,
    after: Snapshot,
    /// 原来是可执行文件：撤销删除时要还回去。
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    exec: bool,
    /// 这一轮改它的中间夹着别人的改动（用户、别的程序）：撤销会把那些也冲掉，所以不撤。
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    mixed: bool,
    /// 说不准是不是这一轮改的：别的会话那时也在同一个地方跑着命令。不撤。
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    unsure: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    touches: Vec<Touch>,
}

impl FileRecord {
    fn changed(&self) -> bool {
        self.before != self.after
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct TurnRecord {
    version: u32,
    ordinal: usize,
    /// 开这一轮的那条用户消息的时刻（微秒）。
    user_us: u64,
    files: Vec<FileRecord>,
    #[serde(default)]
    reverted: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    git: Vec<GitMove>,
    /// 超过 [`MAX_FILES`] 没记下来的文件数。
    #[serde(default)]
    omitted: usize,
}

/// 一轮里改过的一个文件。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileChange {
    /// 显示用：在这一页工作目录里的是相对路径。
    pub path: String,
    pub abs: PathBuf,
    /// `added` / `modified` / `deleted`。
    pub status: &'static str,
    pub added: usize,
    pub removed: usize,
    /// 没存原文的原因（太大、不是文本）：行数不算、撤销不了。
    pub skipped: Option<String>,
    /// 改了名 / 挪了地方：原来的路径（显示用）。行数是和原来那个文件比的。
    pub renamed_from: Option<String>,
    /// 说不准是不是这一轮改的（别的会话那时也在这里跑着命令），撤销不动它。
    pub unsure: bool,
    /// 哪几次调用改的它，先发生的在前。
    pub touches: Vec<Touch>,
}

/// 一轮的改动。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TurnSummary {
    pub ordinal: usize,
    pub files: Vec<FileChange>,
    pub added: usize,
    pub removed: usize,
    pub reverted: bool,
    pub git: Vec<GitMove>,
    /// 改得太多、没列出来的文件数。
    pub omitted: usize,
}

/// 撤销的结果。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RevertOutcome {
    /// 恢复了的文件（显示路径）。
    pub restored: Vec<String>,
    /// 没动的文件和原因。
    pub conflicts: Vec<(String, String)>,
}

/// [`crate::TURN_CHANGES_CHANGED`] 的载荷：`page` 那一页第 `ordinal` 轮的改动变了。
#[derive(Clone, Debug)]
pub struct TurnChangesChanged {
    pub page: Arc<str>,
    pub ordinal: usize,
}

#[derive(Default)]
struct Store {
    loaded: bool,
    turns: BTreeMap<usize, TurnRecord>,
}

/// 是谁的改动：哪一页的哪一轮、哪次调用。跑之前就定下，跑完不重算：中间用户又发了一条消息，
/// 改动也还归跑之前那一轮。
#[derive(Clone)]
struct Caller {
    /// 发起调用的那个会话（主会话、分页，或者子代理的 id）。
    identity: String,
    /// 改动记在哪一页上（子代理的记在派它的那一页）。
    page: Context,
    ordinal: usize,
    user_us: u64,
    call: String,
    tool: String,
    agent: Option<String>,
}

impl Caller {
    fn same_call(&self, other: &Self) -> bool {
        self.identity == other.identity && self.call == other.call
    }
}

/// 编辑工具跑到一半：等 `after_edit` 认领。
struct Pending {
    caller: Caller,
    path: PathBuf,
    before: Snapshot,
}

/// 各会话的每轮改动。挂在根上一份，按会话（会话目录 / 页身份）分开。
pub struct TurnChanges {
    ctx: Context,
    stores: Mutex<HashMap<String, Store>>,
    /// 跑到一半的编辑，按（调用方身份，调用 id）排队。
    pending: Mutex<HashMap<(String, String), VecDeque<Pending>>>,
    watch: Watch,
}

impl TurnChanges {
    pub fn new(ctx: Context) -> Self {
        Self {
            ctx,
            stores: Mutex::new(HashMap::new()),
            pending: Mutex::new(HashMap::new()),
            watch: Watch::default(),
        }
    }

    /// 一颗编辑工具要跑了（`exec` 是调用方，可能是子代理）：存下目标文件的原文。跑完由
    /// [`Self::after_edit`] 按同一个 `tool` 认领。
    pub fn before_edit(&self, exec: &Context, tool: &str, arguments: &str) {
        self.begin_edit(exec, tool, tool, arguments);
    }

    fn begin_edit(&self, exec: &Context, call: &str, tool: &str, arguments: &str) {
        let Some(path) = edit_target(arguments) else {
            return;
        };
        let Some(caller) = self.caller(exec, call, tool) else {
            return;
        };
        self.pending
            .lock()
            .unwrap()
            .entry((caller.identity.clone(), call.to_string()))
            .or_default()
            .push_back(Pending {
                before: Snapshot::read(&path),
                caller,
                path,
            });
    }

    /// 一颗编辑工具跑完了：只重新看它跑之前登记的那一个文件，记进那时定下的那一轮。
    pub fn after_edit(&self, exec: &Context, call: &str) {
        let pending = {
            let mut all = self.pending.lock().unwrap();
            let key = (identity_of(exec), call.to_string());
            let next = all.get_mut(&key).and_then(VecDeque::pop_front);
            if all.get(&key).is_some_and(VecDeque::is_empty) {
                all.remove(&key);
            }
            next
        };
        let Some(Pending {
            caller,
            path,
            before,
        }) = pending
        else {
            return;
        };
        let after = Snapshot::read(&path);
        if before == after {
            return;
        }
        self.know(&path, &after);
        let delta = Delta {
            path,
            before,
            after,
            exec: false,
            unsure: false,
        };
        self.note(&caller, Via::Edit, vec![delta], None, 0);
    }

    /// `exec` 发起的这次调用该记在哪一页、哪一轮。还没有用户消息的不记。
    fn caller(&self, exec: &Context, call: &str, tool: &str) -> Option<Caller> {
        let page = self.page_of(exec)?;
        let users = user_times(&page);
        let identity = identity_of(exec);
        let (call, tool) = self
            .enclosing(&identity)
            .unwrap_or_else(|| (call.to_string(), tool.to_string()));
        Some(Caller {
            agent: (!is_main_identity(&identity)).then(|| identity.clone()),
            identity,
            ordinal: users.len().checked_sub(1)?,
            user_us: *users.last()?,
            page,
            call,
            tool,
        })
    }

    /// 把一批变化记进 `caller` 那一轮。撤回过的（那一轮作废或换了人）不记。
    fn note(
        &self,
        caller: &Caller,
        via: Via,
        deltas: Vec<Delta>,
        moved: Option<(Moved, PathBuf)>,
        omitted: usize,
    ) {
        let deltas: Vec<Delta> = deltas.into_iter().filter(|d| d.before != d.after).collect();
        if deltas.is_empty() && moved.is_none() && omitted == 0 {
            return;
        }
        let users = user_times(&caller.page);
        let current = |us: u64| users.get(caller.ordinal).is_some_and(|&t| same_user(t, us));
        if !current(caller.user_us) {
            return;
        }
        let git = moved.map(|(Moved { op, files }, dir)| {
            let cwd = crate::session::cwd::session_cwd(&caller.page);
            let own = place_of(&cwd).starts_with(place_of(&dir));
            GitMove {
                call: caller.call.clone(),
                op,
                files,
                dir: (!own).then(|| display_path(&dir, &cwd)),
            }
        });
        self.with_store(&caller.page, &users, |store, dir| {
            let record = store
                .turns
                .entry(caller.ordinal)
                .or_insert_with(|| TurnRecord {
                    version: RECORD_VERSION,
                    ordinal: caller.ordinal,
                    user_us: caller.user_us,
                    files: Vec::new(),
                    reverted: false,
                    git: Vec::new(),
                    omitted: 0,
                });
            for delta in deltas {
                record.apply(delta, caller, via);
            }
            record.omitted += omitted;
            record.git.extend(git);
            record.reverted = false;
            persist(dir, record);
        });
        self.notify(&caller.page, caller.ordinal);
    }

    /// `page` 这一页每轮的改动（有改动的轮次，先发生的在前）。
    pub fn list(&self, page: &Context) -> Vec<TurnSummary> {
        let users = user_times(page);
        let cwd = crate::session::cwd::session_cwd(page);
        self.with_store(page, &users, |store, _| {
            store
                .turns
                .values()
                .filter_map(|r| summarize(r, &cwd))
                .collect()
        })
    }

    /// `page` 这一页各轮真改了的文件（绝对路径，去重，按记下的先后）。网关的 `fs/read` 拿它
    /// 放行工作区外的文件：只给看 agent 自己改过的。
    pub fn edited_paths(&self, page: &Context) -> Vec<PathBuf> {
        let users = user_times(page);
        self.with_store(page, &users, |store, _| {
            let mut out: Vec<PathBuf> = Vec::new();
            for file in store.turns.values().flat_map(|r| &r.files) {
                if file.changed() && !out.contains(&file.path) {
                    out.push(file.path.clone());
                }
            }
            out
        })
    }

    /// 第 `ordinal` 轮的改动；没有改动是 `None`。
    pub fn summary(&self, page: &Context, ordinal: usize) -> Option<TurnSummary> {
        let users = user_times(page);
        let cwd = crate::session::cwd::session_cwd(page);
        self.with_store(page, &users, |store, _| {
            store.turns.get(&ordinal).and_then(|r| summarize(r, &cwd))
        })
    }

    /// 第 `ordinal` 轮的统一 diff（文件按记下的先后）。没存原文的文件只有文件头和一句说明。
    pub fn diff(&self, page: &Context, ordinal: usize) -> Option<String> {
        let users = user_times(page);
        let cwd = crate::session::cwd::session_cwd(page);
        self.with_store(page, &users, |store, _| {
            let record = store.turns.get(&ordinal)?;
            let mut out = String::new();
            for (file, from) in record.changes() {
                let label = display_path(&file.path, &cwd);
                if let Some(from) = from {
                    let old = display_path(&from.path, &cwd);
                    let (a, b) = (from.before.text(), file.after.text());
                    out.push_str(&diff::renamed_diff(&old, &label, a, b));
                    continue;
                }
                match (file.before.skipped(), file.after.skipped()) {
                    (None, None) => {
                        out.push_str(&unified_diff(&label, file.before.text(), file.after.text()).0)
                    }
                    _ => out.push_str(&format!(
                        "diff --git a/{label} b/{label}\nBinary files a/{label} and b/{label} differ\n"
                    )),
                }
            }
            Some(out)
        })
    }

    /// 撤销第 `ordinal` 轮：文件现在还是这一轮改完的样子才恢复成原文。
    pub fn revert(&self, page: &Context, ordinal: usize) -> Result<RevertOutcome, String> {
        let users = user_times(page);
        let cwd = crate::session::cwd::session_cwd(page);
        let mut written = Vec::new();
        let outcome = self.with_store(page, &users, |store, dir| {
            let record = store
                .turns
                .get_mut(&ordinal)
                .ok_or_else(|| "这一轮没有记下的文件改动".to_string())?;
            if record.reverted {
                return Err("这一轮已经撤销过了".to_string());
            }
            let mut outcome = RevertOutcome::default();
            for file in record.files.iter().filter(|f| f.changed()) {
                let label = display_path(&file.path, &cwd);
                if let Some(reason) = file.before.skipped() {
                    outcome
                        .conflicts
                        .push((label, format!("没存原文（{reason}）")));
                    continue;
                }
                if Snapshot::read(&file.path) != file.after {
                    outcome
                        .conflicts
                        .push((label, "之后又被改过，没动它".into()));
                    continue;
                }
                if file.mixed {
                    outcome.conflicts.push((
                        label,
                        "这一轮中间还夹着别人的改动，撤销会一起冲掉，没动它".into(),
                    ));
                    continue;
                }
                if file.unsure {
                    outcome.conflicts.push((
                        label,
                        "别的会话那时也在这里跑着命令，说不准是谁改的，没动它".into(),
                    ));
                    continue;
                }
                match restore(file) {
                    Ok(()) => {
                        written.push((file.path.clone(), file.before.clone()));
                        outcome.restored.push(label)
                    }
                    Err(e) => outcome.conflicts.push((label, format!("写不回去：{e}"))),
                }
            }
            if !outcome.restored.is_empty() {
                record.reverted = true;
                persist(dir, record);
            }
            Ok(outcome)
        })?;
        for (path, before) in &written {
            self.know(path, before);
        }
        if !outcome.restored.is_empty() {
            self.notify(page, ordinal);
        }
        Ok(outcome)
    }

    fn notify(&self, page: &Context, ordinal: usize) {
        let Some(sessions) = page.get::<Sessions>(SESSIONS) else {
            return;
        };
        self.ctx.emit(
            TURN_CHANGES_CHANGED,
            TurnChangesChanged {
                page: sessions.identity().into(),
                ordinal,
            },
        );
    }

    /// 调用方所在的那一页：主会话 / 分页就是它自己；子代理顺着派它的那一级往上找。
    fn page_of(&self, exec: &Context) -> Option<Context> {
        let sessions = exec.get::<Sessions>(SESSIONS)?;
        if sessions.is_main() {
            return Some(exec.clone());
        }
        let subagents = self.ctx.get::<Subagents>(SUBAGENTS)?;
        let mut id = sessions.identity().to_string();
        for _ in 0..8 {
            let parent = subagents.snapshot(&id)?.parent;
            if is_main_identity(&parent) {
                let mut pages = self
                    .ctx
                    .get::<Tabs>(TABS)
                    .map(|t| t.contexts())
                    .unwrap_or_default();
                pages.push(self.ctx.clone());
                return pages.into_iter().find(|p| {
                    p.get::<Sessions>(SESSIONS)
                        .is_some_and(|s| s.identity() == parent)
                });
            }
            id = parent;
        }
        None
    }

    /// 拿这一页当前会话的记录（第一次用时读盘），先清掉撤回作废的。
    fn with_store<R>(
        &self,
        page: &Context,
        users: &[u64],
        f: impl FnOnce(&mut Store, Option<&Path>) -> R,
    ) -> R {
        let dir = record_dir(page);
        let key = page_key(page);
        let mut stores = self.stores.lock().unwrap();
        let store = stores.entry(key).or_default();
        if !store.loaded {
            store.loaded = true;
            if let Some(dir) = &dir {
                store.turns = load(dir);
            }
        }
        let stale: Vec<usize> = store
            .turns
            .values()
            .filter(|r| {
                !users
                    .get(r.ordinal)
                    .is_some_and(|&t| same_user(t, r.user_us))
            })
            .map(|r| r.ordinal)
            .collect();
        for ordinal in stale {
            store.turns.remove(&ordinal);
            if let Some(dir) = &dir {
                let _ = std::fs::remove_file(dir.join(format!("{ordinal}.json")));
            }
        }
        f(store, dir.as_deref())
    }
}

fn identity_of(exec: &Context) -> String {
    exec.get::<Sessions>(SESSIONS)
        .map(|s| s.identity().to_string())
        .unwrap_or_default()
}

impl TurnRecord {
    fn apply(&mut self, delta: Delta, caller: &Caller, via: Via) {
        let place = place_of(&delta.path);
        let stat = match (delta.before.skipped(), delta.after.skipped()) {
            (None, None) => diff_stat(delta.before.text(), delta.after.text()),
            _ => DiffStat::default(),
        };
        let room = {
            let used: usize = self
                .files
                .iter()
                .filter(|f| f.place != place)
                .map(|f| f.before.bytes() + f.after.bytes())
                .sum();
            used + delta.before.bytes() + delta.after.bytes() <= MAX_TURN_BYTES
        };
        let after = if room {
            delta.after
        } else {
            delta.after.without_text()
        };
        let at = self.files.iter().position(|f| f.place == place);
        let file = match at {
            Some(i) => {
                let file = &mut self.files[i];
                // 上次记完之后、这次改之前，内容又变过：那一段不是这一轮改的。
                let known = file.after.skipped().is_none() && delta.before.skipped().is_none();
                file.mixed |= known && file.after != delta.before;
                file.after = after;
                file
            }
            None if self.files.len() >= MAX_FILES => {
                self.omitted += 1;
                return;
            }
            None => {
                self.files.push(FileRecord {
                    path: delta.path,
                    place,
                    before: if room {
                        delta.before
                    } else {
                        delta.before.without_text()
                    },
                    after,
                    exec: delta.exec,
                    mixed: false,
                    unsure: false,
                    touches: Vec::new(),
                });
                self.files.last_mut().expect("刚放进去")
            }
        };
        file.unsure |= delta.unsure;
        let same =
            |t: &&mut Touch| t.call == caller.call && t.agent == caller.agent && t.via == via;
        match file.touches.iter_mut().find(same) {
            Some(touch) => {
                touch.added += stat.added;
                touch.removed += stat.removed;
            }
            None => file.touches.push(Touch {
                call: caller.call.clone(),
                tool: caller.tool.clone(),
                agent: caller.agent.clone(),
                via,
                added: stat.added,
                removed: stat.removed,
            }),
        }
    }

    /// 真改了的文件；第二项是它改名之前的那个文件（那一个就不再单独列）。
    fn changes(&self) -> Vec<(&FileRecord, Option<&FileRecord>)> {
        let changed: Vec<&FileRecord> = self.files.iter().filter(|f| f.changed()).collect();
        let renames = renames(&changed);
        changed
            .iter()
            .enumerate()
            .filter(|(i, _)| !renames.values().any(|from| from == i))
            .map(|(i, file)| (*file, renames.get(&i).map(|from| changed[*from])))
            .collect()
    }
}

/// 删了一个、又多了一个差不多的，就是改名 / 挪地方：新文件的下标 → 原来那个的下标。内容一样
/// 最先认；改过一点的要文件名或扩展名相同、一半以上的行没变。
fn renames(files: &[&FileRecord]) -> HashMap<usize, usize> {
    /// 配对要两两比，删建都这么多就不配了。
    const MAX: usize = 50;
    let text = |s: &Snapshot| {
        s.text()
            .filter(|t| !t.trim().is_empty())
            .map(str::to_string)
    };
    let pick = |f: &dyn Fn(&FileRecord) -> Option<String>| -> Vec<(usize, String)> {
        files
            .iter()
            .enumerate()
            .filter_map(|(i, file)| Some((i, f(file)?)))
            .collect()
    };
    let gone = pick(&|f| (f.after == Snapshot::Missing).then(|| text(&f.before))?);
    let new = pick(&|f| (f.before == Snapshot::Missing).then(|| text(&f.after))?);
    let mut out: HashMap<usize, usize> = HashMap::new();
    if gone.is_empty() || new.is_empty() || gone.len() > MAX || new.len() > MAX {
        return out;
    }
    let mut pairs: Vec<(usize, usize, usize)> = Vec::new();
    for (from, a) in &gone {
        for (to, b) in &new {
            let (old, now) = (&files[*from].path, &files[*to].path);
            if a == b {
                // 几份一样的文件：文件名相同的那个优先。
                pairs.push((usize::from(old.file_name() != now.file_name()), *from, *to));
                continue;
            }
            if old.file_name() != now.file_name() && old.extension() != now.extension() {
                continue;
            }
            let stat = diff_stat(Some(a), Some(b));
            let lines = a.lines().count() + b.lines().count();
            if (stat.added + stat.removed) * 2 <= lines {
                pairs.push((2 + stat.added + stat.removed, *from, *to));
            }
        }
    }
    pairs.sort_unstable();
    for (_, from, to) in pairs {
        if !out.contains_key(&to) && !out.values().any(|f| *f == from) {
            out.insert(to, from);
        }
    }
    out
}

/// 把一个文件恢复成这一轮之前的样子。
fn restore(file: &FileRecord) -> std::io::Result<()> {
    let text = match &file.before {
        Snapshot::Missing => return std::fs::remove_file(&file.path),
        Snapshot::Text { text } => text,
        Snapshot::Skipped { .. } => unreachable!("没存原文的上面已经跳过"),
    };
    // 整个目录一起删掉的，目录也要建回来。
    if let Some(parent) = file.path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(&file.path, text)?;
    #[cfg(unix)]
    if file.exec && file.after == Snapshot::Missing {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&file.path, std::fs::Permissions::from_mode(0o755))?;
    }
    Ok(())
}

/// 编辑工具参数里的目标文件（相对路径按调用方的工作目录展开）。
fn edit_target(arguments: &str) -> Option<PathBuf> {
    let v = crate::tools::fs_common::parse_args(arguments);
    let raw = crate::tools::fs_common::str_field(&v, &["file_path", "target_file", "path"])?;
    Some(crate::tools::fs_common::resolve(&raw))
}

/// 这一页日志里每条用户消息的时刻（微秒，撤回后再发一条也分得开），按先后。
fn user_times(page: &Context) -> Vec<u64> {
    let Some(sessions) = page.get::<Sessions>(SESSIONS) else {
        return Vec::new();
    };
    sessions.with_log(|events, times| {
        events
            .iter()
            .zip(times)
            .filter(|(e, _)| matches!(e, LogEvent::User(_)))
            .map(|(_, t)| unix_us(*t))
            .collect()
    })
}

/// 日志里第 N 条用户消息（时刻 `log_us`）是不是记录里那一条（`recorded_us`）。
/// 会话从盘上读回来时，时刻只精确到秒（`chat_history.jsonl` 的 `ts`），没有零头；活会话是微秒。
/// 读回来的按秒比，否则重开一次会话，每一轮都被当成撤回作废删掉。活会话照旧精确比：
/// 撤回后同一秒里又发了一条，也分得出是新的一轮。
fn same_user(log_us: u64, recorded_us: u64) -> bool {
    const SEC: u64 = 1_000_000;
    log_us == recorded_us || (log_us.is_multiple_of(SEC) && log_us / SEC == recorded_us / SEC)
}

/// 这一页的改动落盘在哪（还没落盘的会话没有）。
fn record_dir(page: &Context) -> Option<PathBuf> {
    let sessions = page.get::<Sessions>(SESSIONS)?;
    sessions.existing_session_dir().map(|d| d.join(DIR))
}

/// 一页认自己用的名字：会话目录，没落盘的用身份。
fn page_key(page: &Context) -> String {
    match record_dir(page) {
        Some(dir) => dir.display().to_string(),
        None => page
            .get::<Sessions>(SESSIONS)
            .map_or_else(|| "mem:".into(), |s| format!("mem:{}", s.identity())),
    }
}

fn summarize(record: &TurnRecord, cwd: &Path) -> Option<TurnSummary> {
    let files: Vec<FileChange> = record
        .changes()
        .into_iter()
        .map(|(f, from)| {
            let status = match (&f.before, &f.after) {
                _ if from.is_some() => "modified",
                (Snapshot::Missing, _) => "added",
                (_, Snapshot::Missing) => "deleted",
                _ => "modified",
            };
            let before = from.map_or(&f.before, |from| &from.before);
            let skipped = before.skipped().or(f.after.skipped()).map(str::to_string);
            let stat = if skipped.is_some() {
                DiffStat::default()
            } else {
                diff_stat(before.text(), f.after.text())
            };
            FileChange {
                path: display_path(&f.path, cwd),
                abs: f.path.clone(),
                status,
                added: stat.added,
                removed: stat.removed,
                skipped,
                renamed_from: from.map(|from| display_path(&from.path, cwd)),
                unsure: f.unsure,
                touches: match from {
                    Some(_) => moved_touches(&f.touches, stat),
                    None => f.touches.clone(),
                },
            }
        })
        .collect();
    if files.is_empty() && record.git.is_empty() && record.omitted == 0 {
        return None;
    }
    Some(TurnSummary {
        ordinal: record.ordinal,
        added: files.iter().map(|f| f.added).sum(),
        removed: files.iter().map(|f| f.removed).sum(),
        files,
        reverted: record.reverted,
        git: record.git.clone(),
        omitted: record.omitted,
    })
}

/// 挪了地方的文件，新地方那一条是从「没有」变成整个文件的：挪它的那次调用要扣掉原来就有的行，
/// 几次加起来才对得上这个文件的 `stat`。
fn moved_touches(touches: &[Touch], stat: DiffStat) -> Vec<Touch> {
    let mut out = touches.to_vec();
    if let Some((first, rest)) = out.split_first_mut() {
        first.added = stat
            .added
            .saturating_sub(rest.iter().map(|t| t.added).sum());
        first.removed = stat
            .removed
            .saturating_sub(rest.iter().map(|t| t.removed).sum());
    }
    out
}

/// 在工作目录里的用相对路径。两边可能一个走了软链接一个没走（macOS 的 `/var` →
/// `/private/var`），对不上时都规范化了再比（文件可能已经删了：规范化它的目录）。
fn display_path(path: &Path, cwd: &Path) -> String {
    if let Ok(rel) = path.strip_prefix(cwd) {
        return rel.display().to_string();
    }
    let canonical = |p: &Path| {
        p.canonicalize().ok().or_else(|| {
            let parent = p.parent()?.canonicalize().ok()?;
            Some(parent.join(p.file_name()?))
        })
    };
    match (canonical(path), cwd.canonicalize().ok()) {
        (Some(p), Some(c)) => match p.strip_prefix(&c) {
            Ok(rel) => rel.display().to_string(),
            Err(_) => path.display().to_string(),
        },
        _ => path.display().to_string(),
    }
}

/// 一个路径的规范写法：它所在的目录跟过符号链接（macOS 的 `/var` 就是 `/private/var`），
/// 文件名原样。文件、上级目录可以已经不在了。
fn place_of(path: &Path) -> PathBuf {
    let mut dir = path;
    let mut tail = Vec::new();
    while let (Some(parent), Some(name)) = (dir.parent(), dir.file_name()) {
        tail.push(name);
        dir = parent;
        if let Ok(real) = dir.canonicalize() {
            return tail.iter().rev().fold(real, |p, name| p.join(name));
        }
    }
    path.to_path_buf()
}

fn load(dir: &Path) -> BTreeMap<usize, TurnRecord> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return BTreeMap::new();
    };
    entries
        .flatten()
        .filter_map(|e| std::fs::read(e.path()).ok())
        .filter_map(|bytes| serde_json::from_slice::<TurnRecord>(&bytes).ok())
        .filter(|r| r.version == RECORD_VERSION)
        .map(|mut r| {
            for file in &mut r.files {
                file.place = place_of(&file.path);
            }
            (r.ordinal, r)
        })
        .collect()
}

/// 写 `<dir>/<ordinal>.json`（先写临时文件再换名，写一半不会留下坏文件）。
fn persist(dir: Option<&Path>, record: &TurnRecord) {
    let Some(dir) = dir else {
        return;
    };
    let Ok(bytes) = serde_json::to_vec(record) else {
        return;
    };
    if std::fs::create_dir_all(dir).is_err() {
        return;
    }
    let path = dir.join(format!("{}.json", record.ordinal));
    let tmp = dir.join(format!(".{}.json.tmp", record.ordinal));
    if std::fs::write(&tmp, bytes).is_ok() {
        let _ = std::fs::rename(&tmp, &path);
    }
}

fn unix_us(t: SystemTime) -> u64 {
    t.duration_since(UNIX_EPOCH).unwrap_or_default().as_micros() as u64
}

fn unix_ms(t: SystemTime) -> u64 {
    t.duration_since(UNIX_EPOCH).unwrap_or_default().as_millis() as u64
}

/// 记每轮改动：挂 [`TURN_CHANGES`]，`tools/start`（过了所有关卡、马上要跑）时记下之前的样子，
/// `tools/execute`（跑完，里层的格式化钩子也跑完了）时看变了什么；后台任务起、停各接一次。
pub fn turn_changes() -> Plugin {
    plugin("turn-changes", Inject::new(), |ctx, _: &()| {
        std::thread::spawn(ledger::sweep_stale);
        let service = ctx.provide(TURN_CHANGES, TurnChanges::new(ctx.clone()))?;
        let live = {
            let ctx = ctx.clone();
            move || ctx.get::<TurnChanges>(TURN_CHANGES)
        };
        let start = {
            let live = live.clone();
            ctx.on(TOOLS_START, move |start: &ToolStart| {
                if let (Some(exec), Some(changes)) = (crate::tools::registry::exec_ctx(), live()) {
                    changes.call_started(&exec, start);
                }
            })?
        };
        let post = {
            let live = live.clone();
            ctx.on_waterfall(TOOLS_EXECUTE, move |result: ToolResult, args| {
                let next = args.next::<ToolResult>().unwrap_or(result);
                if let (Some(exec), Some(changes)) = (crate::tools::registry::exec_ctx(), live()) {
                    changes.call_finished(&exec, &next.call_id, &next.name);
                }
                next
            })?
        };
        let job = {
            let live = live.clone();
            ctx.on(JOB_CHANGED, move |job: &JobChanged| {
                if let Some(changes) = live() {
                    changes.job_changed(&job.id);
                }
            })?
        };
        let done = {
            let live = live.clone();
            ctx.on(JOB_FINISHED, move |job: &JobFinished| {
                if let Some(changes) = live() {
                    changes.job_finished(job);
                }
            })?
        };
        let turn = ctx.on(SESSION_TURN_END, move |_: &PageTurnEnd| {
            if let Some(changes) = live() {
                changes.reap();
            }
        })?;
        let all = ctx.effect("turn-changes", |scope| {
            scope.own(service);
            scope.own(start);
            scope.own(post);
            scope.own(job);
            scope.own(done);
            scope.own(turn);
            Ok(())
        })?;
        Ok(Some(all))
    })
}
