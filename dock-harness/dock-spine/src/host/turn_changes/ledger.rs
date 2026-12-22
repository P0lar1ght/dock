//! 一个工作区的「账本」：记着上次看的时候每个文件是什么内容，[`Ledger::scan`] 说出从那时到
//! 现在磁盘上变了哪些文件、变之前是什么样。不管是谁、用什么改的。
//!
//! 账本就是一份 git 索引：哪些文件变了（时间戳 + 内容）、`.gitignore`、内容去重和存取都是
//! git 现成的，几千个文件看一遍二三十毫秒。
//!
//! - 项目是 git 仓库：从它的索引拷一份出来，新对象写进账本自己的目录，读得到仓库的对象库。
//!   **用户的 `.git` 一个字节都不写**（索引、对象库、引用都不碰）。
//! - 不是 git 仓库：账本自带一个空仓库，工作区指向项目目录。
//! - 只存 1MB 以内的普通文件；更大的、符号链接、读不了的只记样子（大小 + 时刻），知道它变了，
//!   给不出原文。嵌套的仓库 / 子模块不进来（它们各有各的账本），只说有哪些、新冒出来哪些。
//! - 切分支、拉取这类挪动 `HEAD` 的 git 操作带出来的文件变化不算「改了文件」，合成一条
//!   [`Moved`]：看 `HEAD` 的 reflog 新添了什么。

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use super::{place_of, Snapshot, MAX_FILE_BYTES};

/// 第一次建账本最多等这么久；之后每看一遍最多等这么久。
const SEED_LIMIT: Duration = Duration::from_secs(15);
const SCAN_LIMIT: Duration = Duration::from_secs(5);
/// 没进版本库的文件超过这么多个：git 项目里就只看已跟踪的，别的项目不建账本。
const UNTRACKED_MAX: usize = 20_000;
/// 不是 git 仓库的项目，要存原文的文件加起来最多这么大。
const PLAIN_MAX_BYTES: u64 = 256 * 1024 * 1024;
/// 一次最多给出这么多个文件的内容，再多的只数个数。
const DELTAS_MAX: usize = 2000;
/// 一次最多读回多少原文：整批在内存里，超出的只记「改过」。
const BATCH_BYTES_MAX: u64 = 64 * 1024 * 1024;
/// 不是 git 仓库的项目没有 `.gitignore` 可依，这些目录里的一律不看。
const PLAIN_EXCLUDE: &str = "node_modules/\ntarget/\ndist/\nbuild/\n.venv/\nvenv/\n__pycache__/\n.cache/\n.next/\n.gradle/\nPods/\n";
const TEMP_PREFIX: &str = "dock-ledger-";
const STALE: Duration = Duration::from_secs(2 * 24 * 3600);

/// 一个文件从上次看到现在的变化。
#[derive(Clone, Debug)]
pub(super) struct Delta {
    pub path: PathBuf,
    pub before: Snapshot,
    pub after: Snapshot,
    /// 变之前是可执行文件（撤销删除时要还回去）。
    pub exec: bool,
    /// 说不准是谁改的：别的会话那时也在同一个地方跑着命令。账本不管归属，由看的人填。
    pub unsure: bool,
}

/// 整批进出的文件：挪动 `HEAD` 的 git 操作带出来的，或者整个仓库来了、没了。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Moved {
    /// `checkout` / `pull` / `merge` / `rebase` / `reset`；`clone` / `worktree`（新检出的）、
    /// `add`（现成的仓库挪了进来）、`remove`（整个仓库删了）。
    pub op: String,
    pub files: usize,
}

#[derive(Debug, Default)]
pub(super) struct Scan {
    pub deltas: Vec<Delta>,
    pub moved: Option<Moved>,
    /// 太多了没给内容的文件数。
    pub omitted: usize,
    /// 新冒出来的嵌套仓库（`git clone`、`cargo new`）：里面的文件要另建账本看（[`Ledger::born`]）。
    pub born: Vec<PathBuf>,
}

impl Scan {
    pub fn is_empty(&self) -> bool {
        self.deltas.is_empty() && self.moved.is_none() && self.omitted == 0 && self.born.is_empty()
    }
}

/// 不存内容的文件（太大、符号链接、读不了）和刚被编辑工具写过的文件，用它认变没变。
#[derive(Clone, Debug, PartialEq, Eq)]
struct Stamp {
    len: u64,
    modified: Option<SystemTime>,
    link: Option<PathBuf>,
}

/// 一个路径现在是什么。
enum Now {
    Gone,
    File,
    Opaque(&'static str, Stamp),
    /// 目录（嵌套仓库、子模块，或者原来的文件变成了目录）。
    Dir,
    /// 管道、套接字这些，不看。
    Other,
}

struct Entry {
    oid: String,
    mode: String,
}

const GITLINK: &str = "160000";
const SYMLINK: &str = "120000";
const EXECUTABLE: &str = "100755";

pub(super) struct Ledger {
    /// git 眼里的根（规范路径）。
    top: PathBuf,
    /// 记录里用的根：调用方给的写法（macOS 上 `/var` 和 `/private/var` 是同一个地方）。
    base: PathBuf,
    dir: tempfile::TempDir,
    /// 仓库自己的对象库；`None` = 不是 git 仓库，用账本自带的空仓库。
    objects: Option<PathBuf>,
    /// `HEAD` 的 reflog 和上次读到哪。
    head_log: Option<(PathBuf, usize)>,
    untracked: bool,
    /// 里面嵌套的仓库（子模块、没跟踪的仓库）。
    nested: BTreeSet<String>,
    /// 上次看的时候。
    looked: SystemTime,
    opaque: BTreeMap<String, Stamp>,
    /// 已经知道内容的文件（编辑工具刚写的、撤销刚恢复的）：样子没变就不是新变化，
    /// 变了就拿这份内容当原文。
    known: HashMap<String, (Stamp, Snapshot)>,
}

impl Ledger {
    /// 给 `base` 建账本，现在的样子就是起点。`repo`：它是一个 git 仓库的根。
    pub fn open(base: &Path, repo: bool) -> Result<Self, String> {
        let mut ledger = Self::blank(base)?;
        if repo {
            ledger.borrow_repo(true)?;
        } else {
            ledger.own_repo()?;
        }
        ledger.seed()?;
        Ok(ledger)
    }

    /// 给刚冒出来的仓库 `base` 建账本，起点是空的：第一眼就说出里面有什么。`since` 之后才有的
    /// 提交是当场做的，文件照样一个个列；克隆来的、现成挪进来的合成一条。
    pub fn born(base: &Path, since: SystemTime) -> Result<(Self, Scan), String> {
        let mut ledger = Self::blank(base)?;
        ledger.borrow_repo(false)?;
        let scan = ledger.look_over(|ledger| ledger.origin(since))?;
        Ok((ledger, scan))
    }

    fn blank(base: &Path) -> Result<Self, String> {
        let real = base
            .canonicalize()
            .map_err(|e| format!("打不开 {}：{e}", base.display()))?;
        let dir = tempfile::Builder::new()
            .prefix(TEMP_PREFIX)
            .tempdir()
            .map_err(|e| format!("建不了账本目录：{e}"))?;
        Ok(Self {
            top: real,
            base: base.to_path_buf(),
            dir,
            objects: None,
            head_log: None,
            untracked: true,
            nested: BTreeSet::new(),
            looked: SystemTime::now(),
            opaque: BTreeMap::new(),
            known: HashMap::new(),
        })
    }

    /// 不是 git 仓库：账本自带一个空仓库。
    fn own_repo(&self) -> Result<(), String> {
        let git_dir = self.dir.path().join("git");
        run(
            clean_git()
                .args(["init", "-q", "--bare"])
                .arg(&git_dir)
                .current_dir(self.dir.path()),
            None,
            SEED_LIMIT,
        )?;
        let _ = std::fs::create_dir_all(git_dir.join("info"));
        std::fs::write(git_dir.join("info/exclude"), PLAIN_EXCLUDE).map_err(|e| e.to_string())
    }

    /// 借用仓库的对象库。`index`：从仓库的索引起步，时间戳都在里面，不用把每个文件重读一遍。
    fn borrow_repo(&mut self, index: bool) -> Result<(), String> {
        let from_index = index;
        let out = run(
            clean_git().current_dir(&self.top).args([
                "rev-parse",
                "--show-toplevel",
                "--git-path",
                "objects",
                "--git-path",
                "index",
                "--git-path",
                "logs/HEAD",
            ]),
            None,
            SEED_LIMIT,
        )?;
        let text = String::from_utf8(out).map_err(|_| "仓库路径不是 UTF-8".to_string())?;
        let mut lines = text.lines().map(|l| self.top.join(l));
        let (Some(top), Some(objects), Some(index), Some(log)) =
            (lines.next(), lines.next(), lines.next(), lines.next())
        else {
            return Err("git rev-parse 没给全".into());
        };
        if top.canonicalize().ok().as_deref() != Some(&self.top) {
            return Err(format!("{} 不是仓库的根", self.base.display()));
        }
        std::fs::create_dir_all(self.dir.path().join("objects")).map_err(|e| e.to_string())?;
        if from_index && index.exists() {
            let copy = self.index();
            std::fs::copy(&index, &copy).map_err(|e| format!("拷不了索引：{e}"))?;
            // 索引自己的时刻也要一样：git 靠它认「和索引同一刻写的文件要重新比内容」。
            if let (Ok(at), Ok(file)) = (
                std::fs::metadata(&index).and_then(|m| m.modified()),
                std::fs::File::options().append(true).open(&copy),
            ) {
                let _ = file.set_modified(at);
            }
        }
        let seen = std::fs::metadata(&log).map_or(0, |m| m.len() as usize);
        self.head_log = Some((log, seen));
        self.objects = Some(objects);
        Ok(())
    }

    fn seed(&mut self) -> Result<(), String> {
        let (mut listed, mut nested) = self.list(SEED_LIMIT)?;
        if listed.len() > UNTRACKED_MAX {
            if self.objects.is_none() {
                return Err(format!("文件太多（{} 个）", listed.len()));
            }
            self.untracked = false;
            (listed, nested) = self.list(SEED_LIMIT)?;
        }
        nested.extend(self.submodules()?);
        self.nested = nested;
        if self.objects.is_none() {
            let total: u64 = listed
                .iter()
                .filter_map(|rel| std::fs::symlink_metadata(self.top.join(rel)).ok())
                .map(|m| m.len())
                .filter(|len| *len <= MAX_FILE_BYTES)
                .sum();
            if total > PLAIN_MAX_BYTES {
                return Err("文件加起来太大".into());
            }
        }
        let now: Vec<(String, Now)> = listed
            .into_iter()
            .map(|rel| {
                let now = self.look(&rel);
                (rel, now)
            })
            .collect();
        self.settle(now, SEED_LIMIT)
    }

    /// 从上次看到现在变了什么。看过就算数：下一次只说这之后的。
    pub fn scan(&mut self) -> Result<Scan, String> {
        self.look_over(Self::head_move)
    }

    /// `op`：这中间有没有整批换过文件，是哪一种。
    fn look_over(&mut self, op: impl FnOnce(&mut Self) -> Option<String>) -> Result<Scan, String> {
        let (listed, mut nested) = self.list(SCAN_LIMIT)?;
        let op = op(self);
        self.looked = SystemTime::now();
        // 子模块不在「没跟踪的」里，记住的那些还在就还算。
        nested.extend(self.submodules()?);
        let mut scan = Scan {
            born: self.arrivals(&nested)?,
            ..Scan::default()
        };
        self.nested = nested;
        let mut fresh: Vec<(String, Now)> = Vec::new();
        for rel in &listed {
            let now = self.look(rel);
            let same =
                matches!((&now, self.opaque.get(rel)), (Now::Opaque(_, s), Some(old)) if s == old);
            if !same && !matches!(now, Now::Other) {
                fresh.push((rel.clone(), now));
            }
        }
        // 只记了样子的文件不在索引里，删掉了 git 不会说。
        for (rel, old) in &self.opaque {
            if listed.contains(rel) {
                continue;
            }
            let now = self.look(rel);
            if !matches!(&now, Now::Opaque(_, s) if s == old) {
                fresh.push((rel.clone(), now));
            }
        }
        if fresh.is_empty() {
            return Ok(scan);
        }
        let entries = self.entries(&["ls-files", "-s", "-z"], true)?;
        // 子模块、嵌套仓库：不看。原来是文件、现在是目录：那个文件没了。
        fresh.retain_mut(|(rel, now)| match now {
            Now::Dir => {
                let was_file = entries.get(rel).is_some_and(|e| e.mode != GITLINK)
                    || self.opaque.contains_key(rel);
                *now = Now::Gone;
                was_file
            }
            _ => true,
        });

        let mut head = None;
        if let Some(op) = op {
            let dirty = self.dirty()?;
            let (kept, moved): (Vec<_>, Vec<_>) =
                fresh.into_iter().partition(|(rel, _)| dirty.contains(rel));
            if !moved.is_empty() {
                scan.moved = Some(Moved {
                    op,
                    files: moved.len(),
                });
                for (rel, _) in &moved {
                    self.known.remove(rel);
                    self.opaque.remove(rel);
                }
                self.settle(moved, SCAN_LIMIT)?;
            }
            fresh = kept;
            // 还脏着的是切过去之后又改的：原文按新的 `HEAD` 算。
            head = Some(self.entries(&["ls-tree", "-r", "-z", "HEAD"], false)?);
        }
        if fresh.len() > DELTAS_MAX {
            let rest = fresh.split_off(DELTAS_MAX);
            scan.omitted = rest.len();
            self.settle(rest, SCAN_LIMIT)?;
        }

        // 每个文件变之前的内容：刚知道的 → 只记了样子的 → 索引里的 → 原来没有。
        let from = head.as_ref().unwrap_or(&entries);
        let mut before: HashMap<String, Snapshot> = HashMap::new();
        let mut quiet: HashSet<String> = HashSet::new();
        let mut want: Vec<(String, String)> = Vec::new();
        for (rel, _) in &fresh {
            if let Some((stamp, snap)) = self.known.remove(rel) {
                if self.stamp(rel).as_ref() == Some(&stamp) {
                    quiet.insert(rel.clone());
                } else {
                    before.insert(rel.clone(), snap);
                }
            } else if let Some(stamp) = self.opaque.remove(rel) {
                let reason = if stamp.link.is_some() { LINK } else { TOO_BIG };
                before.insert(rel.clone(), skipped(reason, &stamp));
            } else if let Some(entry) = from.get(rel) {
                if entry.mode == SYMLINK {
                    before.insert(rel.clone(), skipped(LINK, &Stamp::none()));
                } else {
                    want.push((rel.clone(), entry.oid.clone()));
                }
            }
        }
        before.extend(self.contents(want)?);

        for (rel, now) in &fresh {
            if quiet.contains(rel) {
                continue;
            }
            let after = match now {
                Now::Gone => Snapshot::Missing,
                Now::Opaque(reason, stamp) => skipped(reason, stamp),
                _ => Snapshot::read(&self.top.join(rel)),
            };
            let before = before.remove(rel).unwrap_or(Snapshot::Missing);
            if before != after {
                scan.deltas.push(Delta {
                    path: self.base.join(rel),
                    before,
                    after,
                    exec: from.get(rel).is_some_and(|e| e.mode == EXECUTABLE),
                    unsure: false,
                });
            }
        }
        self.settle(fresh, SCAN_LIMIT)?;
        Ok(scan)
    }

    /// 里面嵌套的仓库，最近动过的在前。
    pub fn nested(&self) -> Vec<PathBuf> {
        let touched = |dir: &Path| {
            let git = dir.join(".git");
            std::fs::metadata(git.join("index"))
                .or_else(|_| std::fs::metadata(&git))
                .and_then(|m| m.modified())
                .unwrap_or(UNIX_EPOCH)
        };
        let mut dirs: Vec<(SystemTime, PathBuf)> = self
            .nested
            .iter()
            .map(|rel| self.base.join(rel))
            .map(|dir| (touched(&dir), dir))
            .collect();
        dirs.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
        dirs.into_iter().map(|(_, dir)| dir).collect()
    }

    pub fn looked(&self) -> SystemTime {
        self.looked
    }

    /// 账上一共几个文件（索引头里就写着）。
    pub fn count(&self) -> usize {
        let mut head = [0u8; 12];
        let tracked = std::fs::File::open(self.index())
            .and_then(|mut f| f.read_exact(&mut head))
            .map_or(0, |()| {
                u32::from_be_bytes([head[8], head[9], head[10], head[11]])
            });
        tracked as usize + self.opaque.len()
    }

    /// 上次还没有的嵌套仓库。原来就有文件的目录后来 `git init` 了的不算：文件不是新的。
    fn arrivals(&self, now: &BTreeSet<String>) -> Result<Vec<PathBuf>, String> {
        let mut out = Vec::new();
        for rel in now.difference(&self.nested) {
            let mut had = self.git();
            had.args(["ls-files", "-z", "--"]).arg(format!("{rel}/"));
            let old = self.opaque.keys().any(|f| under(f, rel))
                || records(&run(&mut had, None, SCAN_LIMIT)?).any(|f| under(f, rel));
            if !old {
                out.push(self.base.join(rel));
            }
        }
        Ok(out)
    }

    /// 索引里记着的子模块，检出来了的。
    fn submodules(&self) -> Result<Vec<String>, String> {
        if !self.top.join(".gitmodules").exists() {
            return Ok(Vec::new());
        }
        let entries = self.entries(&["ls-files", "-s", "-z"], true)?;
        Ok(entries
            .into_iter()
            .filter(|(rel, e)| e.mode == GITLINK && self.top.join(rel).join(".git").exists())
            .map(|(rel, _)| rel)
            .collect())
    }

    /// 一个刚冒出来的仓库是怎么来的：看它 reflog 的第一行。`None` = 当场建的。
    fn origin(&self, since: SystemTime) -> Option<String> {
        let (log, _) = self.head_log.as_ref()?;
        let log = std::fs::read_to_string(log).ok()?;
        let (meta, message) = {
            let first = log.lines().next()?;
            first.split_once('\t').unwrap_or((first, ""))
        };
        if message.starts_with("clone") {
            return Some("clone".into());
        }
        if message.is_empty() {
            return Some("worktree".into());
        }
        // `… 时刻 时区`：第一个提交比上次看的时候还早，是现成的仓库挪了进来。
        let at: u64 = meta.rsplit(' ').nth(1)?.parse().ok()?;
        let since = since.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
        (at < since).then(|| "add".into())
    }

    /// `path` 现在的内容已经有人记过了（编辑工具写的、撤销恢复的、用户在 Dock 里改的）。
    pub fn know(&mut self, path: &Path, snapshot: Snapshot) {
        let Some(rel) = self.rel(path) else { return };
        match self.stamp(&rel) {
            Some(stamp) => {
                self.known.insert(rel, (stamp, snapshot));
            }
            // 删掉的：没有样子可比，直接从账本里划掉。
            None => {
                self.known.remove(&rel);
                self.opaque.remove(&rel);
                let _ = self.settle(vec![(rel, Now::Gone)], SCAN_LIMIT);
            }
        }
    }

    /// 在账本管的目录里、但被 `.gitignore` 挡住的文件。
    pub fn ignores(&self, path: &Path) -> bool {
        self.rel(path).is_some_and(|rel| {
            run(
                self.git().args(["check-ignore", "-q", "--"]).arg(rel),
                None,
                SCAN_LIMIT,
            )
            .is_ok()
        })
    }

    pub fn covers(&self, path: &Path) -> bool {
        self.rel(path).is_some()
    }

    fn rel(&self, path: &Path) -> Option<String> {
        let place = place_of(path);
        let rel = place.strip_prefix(&self.top).ok()?;
        let rel = rel.to_str()?.replace(std::path::MAIN_SEPARATOR, "/");
        (!rel.is_empty()).then_some(rel)
    }

    fn index(&self) -> PathBuf {
        self.dir.path().join("index")
    }

    /// 对着账本的 git：工作区是项目，索引和新对象在账本里。
    fn git(&self) -> Command {
        let mut cmd = clean_git();
        cmd.current_dir(&self.top)
            .env("GIT_INDEX_FILE", self.index());
        match &self.objects {
            Some(objects) => cmd
                .env("GIT_OBJECT_DIRECTORY", self.dir.path().join("objects"))
                .env("GIT_ALTERNATE_OBJECT_DIRECTORIES", objects),
            None => cmd
                .env("GIT_DIR", self.dir.path().join("git"))
                .env("GIT_WORK_TREE", &self.top),
        };
        cmd
    }

    /// 和账本对不上的路径：改了的、删了的、新出现的（按 `.gitignore`）；和没跟踪的嵌套仓库。
    fn list(&self, limit: Duration) -> Result<(BTreeSet<String>, BTreeSet<String>), String> {
        let mut cmd = self.git();
        cmd.args(["ls-files", "-z", "-m"]);
        if self.untracked {
            cmd.args(["-o", "--exclude-standard"]);
        }
        let out = run(&mut cmd, None, limit)?;
        let (mut files, mut nested) = (BTreeSet::new(), BTreeSet::new());
        for rel in records(&out).filter(|rel| !rel.contains('\n')) {
            match rel.strip_suffix('/') {
                Some(dir) if self.top.join(dir).join(".git").exists() => {
                    nested.insert(dir.to_string());
                }
                Some(_) => {}
                None if rel.ends_with(".DS_Store") => {}
                None => {
                    files.insert(rel.to_string());
                }
            }
        }
        Ok((files, nested))
    }

    /// `ls-files -s`（账本）或 `ls-tree -r HEAD` 的输出 → 路径 → 对象。
    fn entries(&self, args: &[&str], stages: bool) -> Result<HashMap<String, Entry>, String> {
        let out = run(self.git().args(args), None, SCAN_LIMIT)?;
        Ok(records(&out)
            .filter_map(|line| {
                let (meta, rel) = line.split_once('\t')?;
                let mut meta = meta.split(' ');
                let mode = meta.next()?.to_string();
                if !stages {
                    meta.next(); // 对象类型
                }
                let oid = meta.next()?.to_string();
                Some((rel.to_string(), Entry { oid, mode }))
            })
            .collect())
    }

    /// 用户自己的索引眼里还脏着的路径（没提交的、没跟踪的）。
    fn dirty(&self) -> Result<HashSet<String>, String> {
        let out = run(
            clean_git().current_dir(&self.top).args([
                "status",
                "--porcelain",
                "-z",
                "-uall",
                "--no-renames",
                "--ignore-submodules=all",
            ]),
            None,
            SCAN_LIMIT,
        )?;
        Ok(records(&out)
            .filter_map(|line| line.get(3..).map(str::to_string))
            .collect())
    }

    /// 一批对象在工作区里该有的内容（过了换行转换、LFS 这些过滤器）。
    fn contents(&self, want: Vec<(String, String)>) -> Result<Vec<(String, Snapshot)>, String> {
        if want.is_empty() {
            return Ok(Vec::new());
        }
        let ask: String = want.iter().map(|(_, oid)| format!("{oid}\n")).collect();
        let sizes = run(
            self.git().args(["cat-file", "--batch-check=%(objectsize)"]),
            Some(ask.into_bytes()),
            SCAN_LIMIT,
        )?;
        // 对象没了的那行是「<对象> missing」，解析不出大小。
        let sizes: Vec<Option<u64>> = String::from_utf8_lossy(&sizes)
            .lines()
            .map(|l| l.trim().parse().ok())
            .collect();
        let mut out = Vec::with_capacity(want.len());
        let mut read = Vec::new();
        let mut total = 0;
        for (i, (rel, oid)) in want.into_iter().enumerate() {
            match sizes.get(i).copied().flatten() {
                Some(len) if len > MAX_FILE_BYTES => out.push((rel, unread(TOO_BIG, len))),
                Some(len) if total + len > BATCH_BYTES_MAX => {
                    out.push((rel, unread(TOO_MANY, len)))
                }
                Some(len) => {
                    total += len;
                    read.push((rel, oid));
                }
                None => out.push((rel, unread(LOST, 0))),
            }
        }
        out.extend(self.bodies(read)?);
        Ok(out)
    }

    /// 读对象的内容（`(路径, 对象)`）。
    fn bodies(&self, read: Vec<(String, String)>) -> Result<Vec<(String, Snapshot)>, String> {
        if read.is_empty() {
            return Ok(Vec::new());
        }
        let mut out = Vec::with_capacity(read.len());
        // `--filters` 报的长度是过滤前的，不能按它切：每个对象后面问一个不存在的名字，
        // 拿它那句「missing」当分隔。
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let mark = |i: usize| format!("dock-{:x}-{nonce:x}-{i}", std::process::id());
        let ask: String = read
            .iter()
            .enumerate()
            .map(|(i, (rel, oid))| format!("{oid} {rel}\n{}\n", mark(i)))
            .collect();
        let bytes = run(
            self.git().args(["cat-file", "--batch=", "--filters"]),
            Some(ask.into_bytes()),
            SCAN_LIMIT,
        )?;
        let mut rest = &bytes[..];
        for (i, (rel, _)) in read.into_iter().enumerate() {
            let end = format!("\n{} missing\n", mark(i));
            let Some(at) = find(rest, end.as_bytes()) else {
                return Err("git cat-file 的输出对不上".into());
            };
            // 空格式也占一行：内容前面是一个换行。没有这个换行的是 git 说「<对象> missing」
            // （问过大小之后被 gc 掉了），不是内容。
            let was = rest[..at]
                .strip_prefix(b"\n")
                .map_or_else(|| unread(LOST, 0), snapshot_of);
            out.push((rel, was));
            rest = &rest[at + end.len()..];
        }
        Ok(out)
    }

    /// 把这些路径现在的样子记进账本。
    fn settle(&mut self, paths: Vec<(String, Now)>, limit: Duration) -> Result<(), String> {
        let mut stdin = Vec::new();
        for (rel, now) in paths {
            match now {
                Now::File | Now::Gone => {
                    stdin.extend_from_slice(rel.as_bytes());
                    stdin.push(0);
                }
                Now::Opaque(_, stamp) => {
                    self.opaque.insert(rel, stamp);
                }
                Now::Dir | Now::Other => {}
            }
        }
        if stdin.is_empty() {
            return Ok(());
        }
        run(
            self.git().args([
                "update-index",
                "-z",
                "--add",
                "--remove",
                "--replace",
                "--stdin",
            ]),
            Some(stdin),
            limit,
        )
        .map(drop)
    }

    /// 上次看过之后 `HEAD` 被切换 / 拉取 / 合并 / 变基 / 重置挪走了：是哪一种。提交不算：
    /// 它不动文件，文件是提交之前改的。
    fn head_move(&mut self) -> Option<String> {
        let (path, seen) = self.head_log.as_mut()?;
        let bytes = std::fs::read(path).unwrap_or_default();
        let tail = bytes.get(*seen..).unwrap_or(&bytes).to_vec();
        *seen = bytes.len();
        String::from_utf8_lossy(&tail)
            .lines()
            .rev()
            .find_map(moving_op)
    }

    fn look(&self, rel: &str) -> Now {
        let abs = self.top.join(rel);
        let Ok(meta) = std::fs::symlink_metadata(&abs) else {
            return Now::Gone;
        };
        let kind = meta.file_type();
        if kind.is_symlink() {
            Now::Opaque(LINK, Stamp::of(&abs, &meta))
        } else if kind.is_dir() {
            Now::Dir
        } else if !kind.is_file() {
            Now::Other
        } else if meta.len() > MAX_FILE_BYTES {
            Now::Opaque(TOO_BIG, Stamp::of(&abs, &meta))
        } else if std::fs::File::open(&abs).is_err() {
            Now::Opaque(UNREADABLE, Stamp::of(&abs, &meta))
        } else {
            Now::File
        }
    }

    fn stamp(&self, rel: &str) -> Option<Stamp> {
        let abs = self.top.join(rel);
        let meta = std::fs::symlink_metadata(&abs).ok()?;
        Some(Stamp::of(&abs, &meta))
    }
}

const LINK: &str = "是符号链接";
const TOO_BIG: &str = "文件太大";
const UNREADABLE: &str = "读不了";
const LOST: &str = "原来的内容找不到了";
const TOO_MANY: &str = "一次变了太多，没留原来的内容";

fn unread(reason: &str, len: u64) -> Snapshot {
    Snapshot::Skipped {
        reason: reason.into(),
        len,
        modified_ms: 0,
    }
}

impl Stamp {
    fn of(path: &Path, meta: &std::fs::Metadata) -> Self {
        Self {
            len: meta.len(),
            modified: meta.modified().ok(),
            link: meta
                .file_type()
                .is_symlink()
                .then(|| std::fs::read_link(path).ok())
                .flatten(),
        }
    }

    fn none() -> Self {
        Self {
            len: 0,
            modified: None,
            link: None,
        }
    }
}

fn skipped(reason: &str, stamp: &Stamp) -> Snapshot {
    Snapshot::Skipped {
        reason: reason.into(),
        len: stamp.len,
        modified_ms: stamp
            .modified
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map_or(0, |d| d.as_millis() as u64),
    }
}

fn snapshot_of(body: &[u8]) -> Snapshot {
    match std::str::from_utf8(body) {
        Ok(text) => Snapshot::Text { text: text.into() },
        Err(_) => Snapshot::Skipped {
            reason: "不是文本文件".into(),
            len: body.len() as u64,
            modified_ms: 0,
        },
    }
}

/// reflog 的一行（`旧 新 谁 时刻\t说明`）是不是把 `HEAD` 挪到了别的提交。
fn moving_op(line: &str) -> Option<String> {
    let (meta, message) = line.split_once('\t')?;
    let mut ids = meta.split(' ');
    if ids.next()? == ids.next()? {
        return None;
    }
    let word = message.split([':', ' ']).next()?;
    ["checkout", "pull", "merge", "rebase", "reset"]
        .contains(&word)
        .then(|| word.to_string())
}

fn under(file: &str, dir: &str) -> bool {
    file.strip_prefix(dir).is_some_and(|r| r.starts_with('/'))
}

fn records(out: &[u8]) -> impl Iterator<Item = &str> {
    out.split(|b| *b == 0)
        .filter(|r| !r.is_empty())
        .filter_map(|r| std::str::from_utf8(r).ok())
}

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

/// 不受外面环境影响的 git：不认继承来的仓库变量，不跑仓库配置里的 fsmonitor 和钩子，
/// 不抢用户仓库的锁。
fn clean_git() -> Command {
    let mut cmd = Command::new("git");
    for (key, _) in std::env::vars_os() {
        if key.to_str().is_some_and(|k| k.starts_with("GIT_")) {
            cmd.env_remove(key);
        }
    }
    cmd.env("GIT_OPTIONAL_LOCKS", "0").env("LC_ALL", "C").args([
        "-c",
        "core.fsmonitor=false",
        "-c",
        "core.splitIndex=false",
        "-c",
        "core.hooksPath=/dev/null",
        "-c",
        "core.safecrlf=false",
    ]);
    cmd
}

/// 跑完拿标准输出；超时就杀掉。
fn run(cmd: &mut Command, stdin: Option<Vec<u8>>, limit: Duration) -> Result<Vec<u8>, String> {
    let mut child = cmd
        .stdin(if stdin.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("git 起不来：{e}"))?;
    if let (Some(bytes), Some(mut pipe)) = (stdin, child.stdin.take()) {
        std::thread::spawn(move || {
            let _ = pipe.write_all(&bytes);
        });
    }
    let (tx, rx) = mpsc::channel();
    let mut stdout = child.stdout.take().expect("stdout 是管道");
    let mut stderr = child.stderr.take().expect("stderr 是管道");
    let errors = std::thread::spawn(move || {
        let mut text = String::new();
        let _ = stderr.read_to_string(&mut text);
        text
    });
    std::thread::spawn(move || {
        let mut out = Vec::new();
        let _ = stdout.read_to_end(&mut out);
        let _ = tx.send(out);
    });
    let Ok(out) = rx.recv_timeout(limit) else {
        let _ = child.kill();
        let _ = child.wait();
        return Err(format!("git 超过 {} 秒没跑完", limit.as_secs()));
    };
    let status = child.wait().map_err(|e| e.to_string())?;
    if status.success() {
        Ok(out)
    } else {
        Err(errors.join().unwrap_or_default().trim().to_string())
    }
}

/// 目录 `dir` 被它所在的仓库忽略了。
pub(super) fn ignored_by_repo(dir: &Path) -> bool {
    run(
        clean_git()
            .current_dir(dir)
            .args(["check-ignore", "-q", "."]),
        None,
        SCAN_LIMIT,
    )
    .is_ok()
}

/// 没来得及清掉的旧账本（Dock 被强退留下的）。
pub(super) fn sweep_stale() {
    let Ok(entries) = std::fs::read_dir(std::env::temp_dir()) else {
        return;
    };
    for entry in entries.flatten() {
        let ours = entry
            .file_name()
            .to_str()
            .is_some_and(|n| n.starts_with(TEMP_PREFIX));
        let old = entry
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.elapsed().ok())
            .is_some_and(|age| age > STALE);
        if ours && old {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn git(dir: &Path, args: &[&str]) {
        run(
            clean_git()
                .current_dir(dir)
                .args(["-c", "user.name=t", "-c", "user.email=t@t"])
                // 提交会在后台起自动维护，往 `.git/objects` 里放临时文件：数对象的用例会偶尔数错。
                .args(["-c", "maintenance.auto=false"])
                .args(args),
            None,
            SEED_LIMIT,
        )
        .unwrap_or_else(|e| panic!("git {args:?}: {e}"));
    }

    fn text(s: &str) -> Snapshot {
        Snapshot::Text { text: s.into() }
    }

    /// `(相对路径, 之前, 之后)`。
    fn seen(ledger: &mut Ledger, root: &Path) -> Vec<(String, Snapshot, Snapshot)> {
        ledger
            .scan()
            .unwrap()
            .deltas
            .into_iter()
            .map(|d| {
                let rel = d.path.strip_prefix(root).unwrap().display().to_string();
                (rel, d.before, d.after)
            })
            .collect()
    }

    fn repo() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path();
        git(p, &["init", "-q", "-b", "main"]);
        std::fs::create_dir_all(p.join("src")).unwrap();
        std::fs::write(p.join("src/a b.txt"), "one\ntwo\n").unwrap();
        std::fs::write(p.join("src/gone.txt"), "bye\n").unwrap();
        std::fs::write(p.join("same.txt"), "same\n").unwrap();
        std::fs::write(p.join(".gitignore"), "out/\n").unwrap();
        git(p, &["add", "-A"]);
        git(p, &["commit", "-qm", "init"]);
        dir
    }

    /// 已经脏着的文件从它现在的样子算起；改、删、建都认得出，`.gitignore` 挡住的不算；
    /// 看过一遍之后不重复说。用户仓库的索引和对象库一个字节都不变。
    #[test]
    fn tells_what_changed_since_the_last_look_without_touching_the_repo() {
        let dir = repo();
        let p = dir.path();
        std::fs::write(p.join("same.txt"), "already dirty\n").unwrap();
        let index = std::fs::read(p.join(".git/index")).unwrap();
        let count = || walk(&p.join(".git/objects"));
        let objects = count();

        let mut ledger = Ledger::open(p, true).unwrap();
        assert!(ledger.scan().unwrap().is_empty(), "起点不算变化");
        std::fs::write(p.join("src/a b.txt"), "one\nTWO\n").unwrap();
        std::fs::write(p.join("same.txt"), "again\n").unwrap();
        std::fs::remove_file(p.join("src/gone.txt")).unwrap();
        std::fs::create_dir_all(p.join("new/deep")).unwrap();
        std::fs::write(p.join("new/deep/n.md"), "n\n").unwrap();
        std::fs::create_dir_all(p.join("out")).unwrap();
        std::fs::write(p.join("out/build.log"), "x\n").unwrap();
        assert_eq!(
            seen(&mut ledger, p),
            vec![
                ("new/deep/n.md".into(), Snapshot::Missing, text("n\n")),
                ("same.txt".into(), text("already dirty\n"), text("again\n")),
                ("src/a b.txt".into(), text("one\ntwo\n"), text("one\nTWO\n")),
                ("src/gone.txt".into(), text("bye\n"), Snapshot::Missing),
            ]
        );
        assert!(ledger.scan().unwrap().is_empty(), "说过的不再说");
        std::fs::write(p.join("new/deep/n.md"), "nn\n").unwrap();
        assert_eq!(
            seen(&mut ledger, p),
            vec![("new/deep/n.md".into(), text("n\n"), text("nn\n"))]
        );
        assert_eq!(std::fs::read(p.join(".git/index")).unwrap(), index);
        assert_eq!(count(), objects, "对象写进账本，不写进用户的仓库");
    }

    fn walk(dir: &Path) -> usize {
        std::fs::read_dir(dir)
            .unwrap()
            .flatten()
            .map(|e| {
                if e.path().is_dir() {
                    walk(&e.path())
                } else {
                    1
                }
            })
            .sum()
    }

    /// 不是 git 仓库一样认；常见的产物目录不看。
    #[test]
    fn works_without_a_repo() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path();
        std::fs::write(p.join("a.txt"), "a\n").unwrap();
        std::fs::create_dir_all(p.join("node_modules")).unwrap();
        let mut ledger = Ledger::open(p, false).unwrap();
        std::fs::write(p.join("a.txt"), "b\n").unwrap();
        std::fs::write(p.join("node_modules/x.js"), "x\n").unwrap();
        assert_eq!(
            seen(&mut ledger, p),
            vec![("a.txt".into(), text("a\n"), text("b\n"))]
        );
        assert!(!p.join(".git").exists());
    }

    /// 大文件、二进制、符号链接只说「变了」；文件换成目录算删了；换行转换过的给的是盘上的样子。
    #[cfg(unix)]
    #[test]
    fn odd_files_are_noticed_without_contents() {
        let dir = repo();
        let p = dir.path();
        std::fs::write(p.join(".gitattributes"), "*.win text eol=crlf\n").unwrap();
        std::fs::write(p.join("c.win"), "x\r\ny\r\n").unwrap();
        std::fs::write(p.join("big.csv"), vec![b'a'; MAX_FILE_BYTES as usize + 1]).unwrap();
        std::fs::write(p.join("pic.png"), [0u8, 159, 146, 150]).unwrap();
        std::os::unix::fs::symlink("same.txt", p.join("link")).unwrap();
        git(p, &["add", "-A"]);
        git(p, &["commit", "-qm", "more"]);
        let mut ledger = Ledger::open(p, true).unwrap();

        std::fs::write(p.join("c.win"), "x\r\nz\r\n").unwrap();
        std::fs::write(p.join("big.csv"), vec![b'b'; MAX_FILE_BYTES as usize + 2]).unwrap();
        std::fs::write(p.join("pic.png"), [0u8, 159, 146, 151]).unwrap();
        std::fs::remove_file(p.join("link")).unwrap();
        std::os::unix::fs::symlink("src", p.join("link")).unwrap();
        std::fs::remove_file(p.join("same.txt")).unwrap();
        std::fs::create_dir(p.join("same.txt")).unwrap();
        std::fs::write(p.join("same.txt/inner"), "i\n").unwrap();
        let deltas = seen(&mut ledger, p);
        let names: Vec<&str> = deltas.iter().map(|d| d.0.as_str()).collect();
        assert_eq!(
            names,
            vec![
                "big.csv",
                "c.win",
                "link",
                "pic.png",
                "same.txt",
                "same.txt/inner"
            ]
        );
        for i in [0, 2, 3] {
            assert!(
                deltas[i].1.skipped().is_some() && deltas[i].2.skipped().is_some(),
                "{:?}",
                deltas[i]
            );
        }
        assert_eq!(deltas[1].1, text("x\r\ny\r\n"), "原文是盘上的换行");
        assert_eq!(deltas[4].2, Snapshot::Missing);
        assert!(ledger.scan().unwrap().is_empty(), "大文件和链接也只说一次");
        std::fs::remove_file(p.join("big.csv")).unwrap();
        assert_eq!(seen(&mut ledger, p)[0].0, "big.csv");
    }

    /// 切分支带出来的变化合成一条；切过去又改的那个照样列出来，原文是新分支上的。
    /// 改完就提交的也列。
    #[test]
    fn switching_branches_is_not_editing() {
        let dir = repo();
        let p = dir.path();
        git(p, &["checkout", "-qb", "side"]);
        std::fs::write(p.join("same.txt"), "side\n").unwrap();
        std::fs::write(p.join("only-side.txt"), "s\n").unwrap();
        std::fs::write(p.join("src/gone.txt"), "side bye\n").unwrap();
        git(p, &["add", "-A"]);
        git(p, &["commit", "-qm", "side"]);
        let mut ledger = Ledger::open(p, true).unwrap();

        git(p, &["checkout", "-q", "main"]);
        std::fs::write(p.join("same.txt"), "main edited\n").unwrap();
        let scan = ledger.scan().unwrap();
        assert_eq!(
            scan.moved,
            Some(Moved {
                op: "checkout".into(),
                files: 2
            })
        );
        assert_eq!(scan.deltas.len(), 1, "{:?}", scan.deltas);
        assert_eq!(scan.deltas[0].before, text("same\n"));

        std::fs::write(p.join("same.txt"), "committed\n").unwrap();
        git(p, &["commit", "-qam", "edit"]);
        let scan = ledger.scan().unwrap();
        assert_eq!(scan.moved, None);
        assert_eq!(scan.deltas.len(), 1, "改完就提交的照样算改了");
        assert_eq!(scan.deltas[0].after, text("committed\n"));

        // `reset --hard` 到同一个提交：是真把改动扔了，要说出来。
        std::fs::write(p.join("same.txt"), "scratch\n").unwrap();
        ledger.scan().unwrap();
        git(p, &["reset", "-q", "--hard"]);
        let scan = ledger.scan().unwrap();
        assert_eq!(scan.moved, None);
        assert_eq!(scan.deltas[0].after, text("committed\n"));
    }

    /// 嵌套的仓库自己不进这本账，但说得出有哪些、哪些是新来的；原来就有文件的目录后来
    /// `git init` 了不算新来。
    #[test]
    fn nested_repos_are_named_and_new_ones_are_told_apart() {
        let dir = repo();
        let p = dir.path();
        let origin = repo();
        let from = origin.path().to_str().unwrap();
        git(
            p,
            &[
                "-c",
                "protocol.file.allow=always",
                "submodule",
                "add",
                "-q",
                from,
                "sub",
            ],
        );
        git(p, &["commit", "-qm", "sub"]);
        std::fs::create_dir(p.join("later")).unwrap();
        std::fs::write(p.join("later/old.txt"), "old\n").unwrap();
        let mut ledger = Ledger::open(p, true).unwrap();
        assert_eq!(ledger.nested(), vec![p.join("sub")]);
        std::fs::write(p.join("sub/same.txt"), "in the submodule\n").unwrap();
        assert!(ledger.scan().unwrap().is_empty(), "子模块里的归它自己那本");

        let since = ledger.looked();
        git(p, &["clone", "-q", from, "cloned"]);
        std::fs::write(p.join("cloned/same.txt"), "patched\n").unwrap();
        git(p, &["init", "-q", "later"]);
        std::fs::create_dir(p.join("made")).unwrap();
        git(&p.join("made"), &["init", "-q"]);
        std::fs::write(p.join("made/main.rs"), "fn main() {}\n").unwrap();
        let scan = ledger.scan().unwrap();
        assert_eq!(scan.born, vec![p.join("cloned"), p.join("made")]);
        assert!(scan.deltas.is_empty(), "{:?}", scan.deltas);
        assert!(ledger.scan().unwrap().is_empty(), "只说一次");

        let (_, scan) = Ledger::born(&p.join("cloned"), since).unwrap();
        assert_eq!(
            scan.moved.map(|m| (m.op, m.files)),
            Some(("clone".into(), 3))
        );
        assert_eq!(scan.deltas.len(), 1, "克隆之后又改的照样列");
        assert_eq!(scan.deltas[0].before, text("same\n"));
        let (made, scan) = Ledger::born(&p.join("made"), since).unwrap();
        assert_eq!(scan.moved, None);
        assert_eq!(scan.deltas.len(), 1);
        assert_eq!(scan.deltas[0].before, Snapshot::Missing);
        assert_eq!(made.count(), 1);
        // 现成的仓库挪进来：不是现写的，合成一条。
        let (_, scan) = Ledger::born(p, SystemTime::now() + Duration::from_secs(60)).unwrap();
        assert_eq!(scan.moved.map(|m| m.op), Some("add".into()));
    }

    /// 别人已经记过内容的文件：没再变就不说，再变了拿那份内容当原文。
    #[test]
    fn known_contents_are_not_reported_twice() {
        let dir = repo();
        let p = dir.path();
        let mut ledger = Ledger::open(p, true).unwrap();
        let file = p.join("same.txt");
        std::fs::write(&file, "by the edit tool\n").unwrap();
        ledger.know(&file, Snapshot::read(&file));
        assert!(ledger.scan().unwrap().is_empty());
        std::fs::write(&file, "edit one\n").unwrap();
        ledger.know(&file, Snapshot::read(&file));
        std::fs::write(&file, "then a script\n").unwrap();
        assert_eq!(
            seen(&mut ledger, p),
            vec![(
                "same.txt".into(),
                text("edit one\n"),
                text("then a script\n")
            )]
        );
        std::fs::remove_file(&file).unwrap();
        ledger.know(&file, Snapshot::Missing);
        assert!(ledger.scan().unwrap().is_empty());
        assert!(ledger.ignores(&p.join("out/x")) && !ledger.ignores(&file));
    }

    /// 对象在问过大小之后没了（中途 `git gc`）：记成跳过。git 那句「<对象> missing」不是文件内容，
    /// 当成原文存下来的话，撤销会把它写回文件。
    #[test]
    fn an_object_that_vanished_is_not_mistaken_for_contents() {
        let dir = repo();
        let ledger = Ledger::open(dir.path(), true).unwrap();
        let oid = |rel: &str| {
            ledger.entries(&["ls-files", "-s", "-z"], true).unwrap()[rel]
                .oid
                .clone()
        };
        let gone = "1234567890123456789012345678901234567890".to_string();
        let got = ledger
            .bodies(vec![
                ("same.txt".into(), oid("same.txt")),
                ("lost.txt".into(), gone),
                ("src/a b.txt".into(), oid("src/a b.txt")),
            ])
            .unwrap();
        assert_eq!(got[0].1, text("same\n"));
        assert!(
            matches!(got[1].1, Snapshot::Skipped { .. }),
            "{:?}",
            got[1].1
        );
        assert_eq!(got[2].1, text("one\ntwo\n"));
        assert!(ledger.bodies(Vec::new()).unwrap().is_empty());
    }
}
