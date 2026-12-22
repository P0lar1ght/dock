//! Background jobs (`ctx.jobs`). Bash `is_background`, `monitor` and `kill_task` use this.

mod notify;

pub use notify::job_notify;

use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use std::time::{Duration, SystemTime};

use cordis::{plugin, Context, Inject, Plugin};
use tokio::io::{AsyncRead, AsyncReadExt};

use crate::host::sandbox::SandboxRun;

/// 模型跑的命令里拿得到的「Dock 自己这个二进制」：技能脚本用它调 `dock check …`，
/// 不依赖 `dock` 在不在 PATH 上（开发版、自定义安装目录都一样）。
pub const DOCK_BIN_ENV: &str = "DOCK_BIN";

static DOCK_BIN: OnceLock<PathBuf> = OnceLock::new();

/// 组合根（`dock-cli`）启动时登记一次；没登记（测试、嵌入）就不导出这个变量。
pub fn set_dock_bin(path: PathBuf) {
    let _ = DOCK_BIN.set(path);
}

fn dock_bin() -> Option<&'static PathBuf> {
    DOCK_BIN.get()
}
use crate::names::{JOBS, JOB_CHANGED, JOB_FINISHED, JOB_REPORTED, SESSIONS, TABS, TOOLS};
use crate::session::log::Sessions;
use crate::tools::registry::{own_registered, tool_result, ToolBody, Tools};
use dock_base::types::{ToolCall, ToolResult, ToolSpec};

/// 单个任务保留的输出上限。对齐 Grok 的 `output_byte_limit`（默认 20k chars）。
///
/// 没有上限时，一条 `cargo test` 就能把上百万字节灌进上下文；在管道死锁被修掉
/// 之前这个问题被死锁挡着，修完就会真的发生。
pub(crate) const MAX_OUTPUT_BYTES: usize = 20 * 1024;
/// 头部保留量：留住命令开头的上下文（编译目标、参数回显）。
const HEAD_BYTES: usize = 4 * 1024;
/// 尾部保留量：失败原因和汇总几乎总在结尾。
const TAIL_BYTES: usize = MAX_OUTPUT_BYTES - HEAD_BYTES;
/// 落盘之后内联的预览：只留开头 2KB（同 Claude Code）。
///
/// 全文已在落盘文件里，模型按截断提示里的行号接着读。原先落盘后仍内联
/// 头 4KB + 尾 16KB 且只报字节，模型不知道这些对应第几行，只好从第 1 行重读
/// （#174）。结尾不再内联：提示里给出总行数，要看结论就按行号读文件末尾。
/// 落盘失败时没有文件可读，才退回内联 [`HEAD_BYTES`] + [`TAIL_BYTES`]。
use dock_base::tool_output::PREVIEW_BYTES;
/// 子进程退出后留给读端收尾的窗口。
///
/// 孙进程会继承管道（`sleep 60 &`），子进程退出后读端不一定立刻 EOF。给一个
/// 有界窗口，到点放弃剩余输出，绝不无限期挂着。
const DRAIN_GRACE: Duration = Duration::from_millis(200);

/// 流式累积的输出，带头尾双端上限。
///
/// 中间超出的部分直接丢弃，但 `total` 保持单调，所以截断提示里报的是真实字节数。
#[derive(Default)]
pub(crate) struct OutputBuf {
    head: Vec<u8>,
    tail: VecDeque<u8>,
    total: usize,
    /// 全部输出里的换行数（含已丢弃的中段），截断提示据此报行号。
    newlines: usize,
    /// 落盘句柄与路径。**必须边跑边写**：`push` 里 `tail.drain` 是即时丢弃，
    /// 命令结束（或超时）时中间字节早已不在内存里，那时再 offload 只能落到
    /// 已经截断过的那一份。
    spill: Option<Spill>,
    /// 已经试过落盘（成没成都算）。**只试一次**：头尾之外的字节一过阈值就开始
    /// 丢，之后再开文件只能写下头尾，是一份残缺的「全文」。追加失败放弃落盘后
    /// 同理不能重开。
    spill_tried: bool,
    /// 用作落盘文件名的任务 id。空串表示这个 buf 不落盘（单测里的裸 buf）。
    id: String,
}

/// 一个仍在写入的完整输出副本。
struct Spill {
    path: String,
    file: std::fs::File,
}

impl std::fmt::Debug for Spill {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Spill").field("path", &self.path).finish()
    }
}

impl OutputBuf {
    /// 带落盘能力的 buf。`id` 决定落盘文件名。
    pub(crate) fn with_id(id: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            ..Self::default()
        }
    }

    /// 超出内存预算时开始落盘：先把此刻的 head + tail 原样写下去（这一刻二者
    /// 合起来**就是**全部输出，一个字节都还没丢），之后每一块都追加。
    ///
    /// best-effort：开不了文件就当没有落盘能力，行为回到只留头尾。
    fn open_spill(&mut self) {
        if self.id.is_empty() {
            return;
        }
        let dir = dock_base::tool_output::spill_dir();
        if std::fs::create_dir_all(&dir).is_err() {
            return;
        }
        let path = dir.join(format!(
            "{}.txt",
            dock_base::tool_output::offload_stem(&self.id)
        ));
        let Ok(mut file) = std::fs::File::create(&path) else {
            return;
        };
        use std::io::Write;
        if file.write_all(&self.head).is_err() {
            return;
        }
        let tail: Vec<u8> = self.tail.iter().copied().collect();
        if file.write_all(&tail).is_err() {
            return;
        }
        self.spill = Some(Spill {
            path: path.to_string_lossy().into_owned(),
            file,
        });
    }

    /// 从现在起落盘（后台任务一起就调，前台命令转后台时调）。
    ///
    /// 后台任务没有 `job` 工具可查，完整输出只能去文件里读：通知和 bash 的返回都给这个
    /// 路径，所以文件要从头就有。只在还没试过落盘时有效——那时还一个字节都没丢，
    /// head + tail 就是全部输出。
    pub(crate) fn spill_from_now(&mut self) {
        if !self.spill_tried {
            self.spill_tried = true;
            self.open_spill();
        }
    }

    pub(crate) fn push(&mut self, bytes: &[u8]) {
        // 顺序要紧：先判「这一块会不会让我们开始丢字节」，在真丢之前把已有内容
        // 落盘，再把这一块追加进去。反过来就会漏掉刚好跨过阈值的那一段。
        if !self.spill_tried && self.total + bytes.len() > HEAD_BYTES + TAIL_BYTES {
            self.spill_tried = true;
            self.open_spill();
        }
        if let Some(spill) = self.spill.as_mut() {
            use std::io::Write;
            // 追加失败（磁盘满、配额、I/O 错误）：文件从此缺一段，不能再当全文
            // 交出去——否则给模型的只剩 2KB 预览，还指向一份残缺的文件。放弃
            // 落盘，退回内联头尾。
            if spill.file.write_all(bytes).is_err() {
                // 残缺文件留着只会被当成全文，best-effort 删掉。
                let _ = std::fs::remove_file(&spill.path);
                self.spill = None;
            }
        }
        self.total += bytes.len();
        self.newlines += bytes.iter().filter(|b| **b == b'\n').count();
        let mut rest = bytes;
        if self.head.len() < HEAD_BYTES {
            let take = (HEAD_BYTES - self.head.len()).min(rest.len());
            self.head.extend_from_slice(&rest[..take]);
            rest = &rest[take..];
        }
        if rest.is_empty() {
            return;
        }
        if rest.len() >= TAIL_BYTES {
            self.tail.clear();
            self.tail.extend(&rest[rest.len() - TAIL_BYTES..]);
            return;
        }
        let overflow = (self.tail.len() + rest.len()).saturating_sub(TAIL_BYTES);
        if overflow > 0 {
            self.tail.drain(..overflow);
        }
        self.tail.extend(rest);
    }

    /// 给人看的（TUI 任务行、输出查看器）：超预算时保头 4KB + 尾 16KB。人要看的
    /// 是最新进度和报错，都在尾巴上；落盘时提示里带路径。
    pub(crate) fn render(&self) -> String {
        if self.tail.is_empty() {
            return String::from_utf8_lossy(trim_trailing_partial(&self.head)).into_owned();
        }
        let tail: Vec<u8> = self.tail.iter().copied().collect();
        let dropped = self.total - self.head.len() - self.tail.len();
        if dropped == 0 {
            // 头尾首尾相接就是全部输出；整体拼起来再解码，跨在接缝上的多字节
            // 字符才不会被两头各裁一半。
            let mut all = self.head.clone();
            all.extend_from_slice(&tail);
            return String::from_utf8_lossy(trim_trailing_partial(&all)).into_owned();
        }
        self.render_head_and_tail(&tail, dropped)
    }

    /// 给模型的（bash 结果）：落盘后只内联开头预览，按行号指路；
    /// 没落盘时和 [`Self::render`] 一样。
    pub(crate) fn render_for_model(&self) -> String {
        match self.spill.as_ref() {
            Some(spill) if self.total > self.head.len() + self.tail.len() => {
                self.render_preview(&spill.path)
            }
            _ => self.render(),
        }
    }

    /// 有落盘副本：内联只给开头的预览，提示里报出总行数和一条能照抄的
    /// `read_file`，模型只读没看过的部分。
    fn render_preview(&self, path: &str) -> String {
        let head = head_at_line(&self.head, PREVIEW_BYTES);
        // 行号口径同 read_file（split_inclusive('\n')）：末尾没换行的残行也算一行。
        let lines = self.newlines + usize::from(self.tail.back().is_some_and(|b| *b != b'\n'));
        let next = count_newlines(head) + 1;
        let shown = if head.ends_with(b"\n") {
            format!("上面是第 1–{} 行", next - 1)
        } else {
            format!("上面是第 {next} 行的开头一截")
        };
        let mut s = String::from_utf8_lossy(head).into_owned();
        if !s.is_empty() && !s.ends_with('\n') {
            s.push('\n');
        }
        s.push_str(&format!(
            "\n[… 输出太长（共 {} 字节、{lines} 行），{shown}。完整输出已写入：{path}。\
             接着读用 read_file 读这个文件，offset={next}；已经显示的行不用再读。命令的结论\
             通常在结尾，只看结尾就用 offset={}。找某条报错时用 grep 搜这个文件更省。 …]",
            self.total,
            lines.saturating_sub(49).max(next)
        ));
        s
    }

    /// 头 4KB + 尾 16KB。给人看的视图，也是模型侧没有落盘副本（写盘失败或裸
    /// buf）时的退路——没有文件可读，内联尽量多留。
    fn render_head_and_tail(&self, tail: &[u8], dropped: usize) -> String {
        let mut s = String::from_utf8_lossy(trim_trailing_partial(&self.head)).into_owned();
        let recover = match self.spill.as_ref() {
            Some(spill) => format!(
                "完整输出已写入：{}，用 read_file 或 grep 读它取回省略的部分。",
                spill.path
            ),
            None => "需要完整内容就把命令改成写进文件再分段读。".into(),
        };
        s.push_str(&format!(
            "\n\n[… 已截断：中间省略 {dropped} 字节，总输出 {} 字节。{recover} …]\n\n",
            self.total
        ));
        s.push_str(&String::from_utf8_lossy(trim_leading_continuation(tail)));
        s
    }

    /// 输出的结尾：至多 `max` 字节，从一行的开头起；第二个值说明这是不是全部输出。
    ///
    /// 后台任务跑完的通知带这一段：退出原因、测试汇总、报错几乎都在结尾。
    pub(crate) fn ending(&self, max: usize) -> (String, bool) {
        let dropped = self.total - self.head.len() - self.tail.len();
        let mut bytes: Vec<u8> = Vec::with_capacity(self.head.len() + self.tail.len());
        if dropped == 0 {
            bytes.extend_from_slice(&self.head);
        }
        bytes.extend(self.tail.iter().copied());
        let whole = dropped == 0 && bytes.len() <= max;
        if whole {
            return (
                String::from_utf8_lossy(trim_trailing_partial(&bytes)).into_owned(),
                true,
            );
        }
        let window = &bytes[bytes.len().saturating_sub(max)..];
        // 窗口的起点多半在一行中间（尾部缓冲也是按字节滚动的）：从下一行开始。
        let window = match window.iter().position(|b| *b == b'\n') {
            Some(i) if i + 1 < window.len() => &window[i + 1..],
            _ => trim_leading_continuation(window),
        };
        (String::from_utf8_lossy(window).into_owned(), false)
    }

    /// 总行数，口径同 `read_file`（末尾没换行的残行也算一行）。
    pub(crate) fn line_count(&self) -> usize {
        let last = self.tail.back().or(self.head.last());
        self.newlines + usize::from(last.is_some_and(|b| *b != b'\n'))
    }

    /// 完整输出的落盘路径：后台任务从一开始就有（[`Self::spill_from_now`]），前台命令
    /// 超出内存预算时才有；写盘失败过就没有。
    pub(crate) fn spill_path(&self) -> Option<String> {
        self.spill.as_ref().map(|s| s.path.clone())
    }

    /// 最后一行非空输出，用于主界面任务条的进度摘要。
    ///
    /// 不能用 `render()` 再取最后一行：任务条常驻、每 80ms 重绘一次，整份
    /// 拼接是每个任务最多 20KB 的白工。这里只从尾部往回扫到上一个换行。
    pub(crate) fn last_line(&self, max_bytes: usize) -> String {
        // 尾部缓冲为空说明总量还没超过头部上限，此时尾行在 head 里。
        let scan: Vec<u8> = if self.tail.is_empty() {
            self.head.clone()
        } else {
            self.tail.iter().copied().collect()
        };
        let end = scan
            .iter()
            .rposition(|b| !matches!(b, b'\n' | b'\r' | b' ' | b'\t'))
            .map(|i| i + 1)
            .unwrap_or(0);
        if end == 0 {
            return String::new();
        }
        let start = scan[..end]
            .iter()
            .rposition(|b| *b == b'\n' || *b == b'\r')
            .map(|i| i + 1)
            .unwrap_or(0);
        let mut slice = &scan[start..end];
        if slice.len() > max_bytes {
            slice = trim_trailing_partial(&slice[..max_bytes]);
        }
        // 尾部缓冲是按字节滚动的，起点可能落在多字节字符中间。
        String::from_utf8_lossy(trim_leading_continuation(slice))
            .trim()
            .to_string()
    }
}

/// 任务条摘要里单行输出的字节上限。再长也没地方画。
pub(crate) const TAIL_LINE_BYTES: usize = 200;

/// 裁掉结尾被切断的 UTF-8 序列，避免 `from_utf8_lossy` 在拼接处吐替换字符。
fn trim_trailing_partial(bytes: &[u8]) -> &[u8] {
    // 一个 UTF-8 序列最长 4 字节，往回找不超过 3 个续接字节。
    let mut cut = bytes.len();
    for _ in 0..3 {
        if cut == 0 {
            break;
        }
        match std::str::from_utf8(&bytes[..cut]) {
            Ok(_) => return &bytes[..cut],
            Err(e) => cut = e.valid_up_to(),
        }
    }
    &bytes[..cut]
}

/// 裁掉开头的续接字节（`0b10xx_xxxx`）—— 尾部缓冲是按字节滚动的，起点可能落在
/// 一个多字节字符中间。
fn trim_leading_continuation(bytes: &[u8]) -> &[u8] {
    let skip = bytes
        .iter()
        .take(3)
        .take_while(|b| (*b & 0b1100_0000) == 0b1000_0000)
        .count();
    &bytes[skip..]
}

fn count_newlines(bytes: &[u8]) -> usize {
    bytes.iter().filter(|b| **b == b'\n').count()
}

/// 头部预览：至多 `max` 字节，尽量停在换行之后；这一段里没有换行就退到字符边界。
fn head_at_line(head: &[u8], max: usize) -> &[u8] {
    let head = &head[..head.len().min(max)];
    match head.iter().rposition(|b| *b == b'\n') {
        Some(i) => &head[..=i],
        None => trim_trailing_partial(head),
    }
}

#[derive(Clone, Debug)]
pub struct JobSnapshot {
    pub id: String,
    pub command: String,
    pub done: bool,
    pub output: String,
    /// Tool-call description shown in the Grok tasks pane (`Task …` / `Monitor …`).
    pub description: Option<String>,
    /// True for `monitor` tool tasks. Watchers group in the tasks pane.
    pub is_monitor: bool,
    /// True while a **foreground** bash is still blocking the turn.
    ///
    /// Foreground commands live in the same table purely so the TUI can render
    /// their output while they run; they are not background tasks and are kept
    /// out of the tasks pane and out of `kill_task`'s running list.
    pub foreground: bool,
    pub start_time: SystemTime,
}

struct Job {
    command: String,
    output: Mutex<OutputBuf>,
    /// `exit 1` 之类的前缀。输出是流式追加的，前缀只能单独存、渲染时拼。
    exit_note: Mutex<Option<String>>,
    done: AtomicBool,
    /// kill 信号。run 任务自己 select 在它上面并调用 `child.kill()`。
    ///
    /// 旧实现把 `Child` 关在 `AsyncMutex` 里，`wait()` 持锁期间 `kill()` 会被
    /// 一直挡住；改成信号后两边不再共用锁。
    cancel: tokio::sync::watch::Sender<bool>,
    description: Option<String>,
    is_monitor: bool,
    foreground: AtomicBool,
    start_time: SystemTime,
    /// 起它的那一页（`main` / `main#N`，子代理是它的 id）。跑完的通知送回那一页；
    /// 不是在哪一页的一轮里起的（没有执行期 ctx）就是 `None`，跑完不通知。
    owner: Option<String>,
    /// 模型已经交代过它了：它自己用 `kill_task` 停的。
    /// 跑完的通知看这一位，不再为同一个结果叫醒那一页。
    reported: AtomicBool,
    /// 收尾（`done` 置位时看「还在前台吗」）和转后台（看「跑完了吗」再翻 `foreground`）
    /// 要互斥：两边交错时，一条刚转后台的命令会既不随调用交回、也不发跑完通知。
    settle: Mutex<()>,
    /// 怎么结束的、什么时候。跑着时是 `None`。
    ended: Mutex<Option<(JobEnd, SystemTime)>>,
    /// 起它时那一页显示的会话（落盘会话 id）。任务跟着会话走：这一页换了会话，它不再
    /// 列给这一页，跑完的通知也只送给这段会话（见 [`route`]）。子代理起的、或那段会话
    /// 还没有 id 的是 `None`，照旧按 `owner` 那一页算。
    session: Option<String>,
}

/// 给宿主（网关、界面）看的一条任务：比 [`JobSnapshot`] 多起它的页、怎么结束的、
/// 结束时刻，输出只带最后一行（全文按 [`Jobs::output_path`] 读，或取快照）。
#[derive(Clone, Debug)]
pub struct JobInfo {
    pub id: String,
    pub command: String,
    pub description: Option<String>,
    pub is_monitor: bool,
    /// 还挡着这一轮的前台命令（转入后台之前）。宿主一般不列它们。
    pub foreground: bool,
    pub done: bool,
    /// 起它的那一页（`main` / `main#N`，子代理起的是子代理的 id）。
    pub owner: Option<String>,
    /// 起它时那一页显示的会话，见 `Job::session`。
    pub session: Option<String>,
    pub start_time: SystemTime,
    pub end: Option<JobEnd>,
    pub ended_at: Option<SystemTime>,
    /// 输出的最后一行（至多 200 字节）。
    pub last_line: String,
}

/// [`crate::JOB_CHANGED`] 的载荷：一条后台任务起了、转入后台了，或者结束了。
#[derive(Clone, Debug)]
pub struct JobChanged {
    pub id: String,
}

type ChangeHook = Arc<dyn Fn(&str) + Send + Sync>;

/// 一条后台任务是怎么结束的。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum JobEnd {
    /// 自己退出了，带退出码。
    Exited(i32),
    /// 被信号结束（不是 [`Jobs::kill`] 发的），或者拿不到退出状态。
    Signaled,
    /// 被 [`Jobs::kill`] 停掉（`kill_task`、任务面板）。
    Killed,
    /// 没能启动。
    SpawnFailed,
    /// 到了 `monitor` 的 `timeout_ms`，被停掉。
    Expired,
}

/// [`crate::JOB_FINISHED`] 的载荷：一条后台任务跑完了。
#[derive(Clone, Debug)]
pub struct JobFinished {
    pub id: String,
    /// 起它的那一页，见 `Job::owner`。
    pub owner: Option<String>,
    /// 起它时那一页显示的会话，见 `Job::session`。
    pub session: Option<String>,
    pub command: String,
    pub description: Option<String>,
    pub is_monitor: bool,
    pub end: JobEnd,
    pub elapsed: Duration,
    /// 输出的结尾（至多 [`ENDING_BYTES`]，从一行的开头起）。
    pub ending: String,
    /// `ending` 就是全部输出。
    pub ending_is_all: bool,
    /// 总行数，口径同 `read_file`。
    pub lines: usize,
    /// 完整输出的落盘路径（输出超出内存预算时才有）。
    pub spill: Option<String>,
}

/// [`crate::JOB_REPORTED`] 的载荷。
#[derive(Clone, Debug)]
pub struct JobReported {
    pub id: String,
}

/// 跑完通知里带的输出结尾，同落盘预览的 2KB。
pub const ENDING_BYTES: usize = PREVIEW_BYTES;

type FinishHook = Arc<dyn Fn(JobFinished) + Send + Sync>;

/// 任务编号，整个进程共用一份。输出文件按「进程前缀 + id」命名，后台任务一起就写；
/// 编号按 [`Jobs`] 各数各的话，同一进程里两张表的 `job-1` 会写进同一个文件。
static JOB_SEQ: AtomicU64 = AtomicU64::new(1);

/// Named `"jobs"` service. Live-lookup; do not capture the Arc.
pub struct Jobs {
    inner: Mutex<HashMap<String, Arc<Job>>>,
    /// 后台任务跑完时调（[`jobs`] 插件把它接到 [`crate::JOB_FINISHED`] 上）。
    on_finish: Arc<OnceLock<FinishHook>>,
    /// 后台任务起了 / 转入后台 / 结束时调（[`jobs`] 插件把它接到 [`crate::JOB_CHANGED`] 上）。
    on_change: Arc<OnceLock<ChangeHook>>,
}

impl Jobs {
    pub fn new() -> Self {
        Self {
            inner: Mutex::new(HashMap::new()),
            on_finish: Arc::new(OnceLock::new()),
            on_change: Arc::new(OnceLock::new()),
        }
    }

    /// 设「后台任务变了」的钩子（只认第一次）：起了、前台命令转入后台、结束。
    /// 前台命令不报（它们的进展在工具卡上）。
    pub fn set_on_change(&self, hook: Arc<dyn Fn(&str) + Send + Sync>) {
        let _ = self.on_change.set(hook);
    }

    fn changed(&self, id: &str) {
        if let Some(hook) = self.on_change.get() {
            hook(id);
        }
    }

    /// 给宿主看的全部任务（含前台的，由宿主自己挑）。
    pub fn infos(&self) -> Vec<JobInfo> {
        self.inner
            .lock()
            .unwrap()
            .iter()
            .map(|(id, job)| Self::info_of(id, job))
            .collect()
    }

    pub fn info(&self, id: &str) -> Option<JobInfo> {
        self.inner
            .lock()
            .unwrap()
            .get(id)
            .map(|job| Self::info_of(id, job))
    }

    fn info_of(id: &str, job: &Job) -> JobInfo {
        let ended = job.ended.lock().unwrap().clone();
        JobInfo {
            id: id.to_string(),
            command: job.command.clone(),
            description: job.description.clone(),
            is_monitor: job.is_monitor,
            foreground: job.foreground.load(Ordering::Relaxed),
            done: job.done.load(Ordering::Relaxed),
            owner: job.owner.clone(),
            session: job.session.clone(),
            start_time: job.start_time,
            end: ended.as_ref().map(|(end, _)| end.clone()),
            ended_at: ended.map(|(_, at)| at),
            last_line: job.output.lock().unwrap().last_line(TAIL_LINE_BYTES),
        }
    }

    /// 设「后台任务跑完了」的钩子（只认第一次）。前台命令照常跑完不调。
    pub fn set_on_finish(&self, hook: Arc<dyn Fn(JobFinished) + Send + Sync>) {
        let _ = self.on_finish.set(hook);
    }

    /// 模型已经拿到 `id` 的结果，跑完不必再通知它。
    pub fn mark_reported(&self, id: &str) {
        if let Some(job) = self.inner.lock().unwrap().get(id) {
            job.reported.store(true, Ordering::Relaxed);
        }
    }

    /// 见 [`Self::mark_reported`]。没有这个任务算已经交代过了。
    pub fn is_reported(&self, id: &str) -> bool {
        self.inner
            .lock()
            .unwrap()
            .get(id)
            .is_none_or(|job| job.reported.load(Ordering::Relaxed))
    }

    pub fn start(&self, command: impl Into<String>) -> String {
        self.start_ex(command, None, false)
    }

    pub fn start_ex(
        &self,
        command: impl Into<String>,
        description: Option<String>,
        is_monitor: bool,
    ) -> String {
        self.spawn_job(command, description, is_monitor, false, Launch::default())
    }

    /// 起一个 `monitor`：后台跑，stdout 每一块原样发到 `events`（stderr 不发，只进输出
    /// 文件），到 `timeout` 停掉、按 [`JobEnd::Expired`] 收尾。`sandbox` 同
    /// [`Self::start_sandboxed`]。
    pub fn start_monitor(
        &self,
        command: impl Into<String>,
        description: Option<String>,
        cwd: Option<PathBuf>,
        sandbox: Option<SandboxRun>,
        timeout: Duration,
        events: tokio::sync::mpsc::UnboundedSender<Vec<u8>>,
    ) -> String {
        let launch = Launch {
            cwd,
            sandbox,
            monitor: Some(MonitorRun { timeout, events }),
            live: None,
        };
        self.spawn_job(command, description, true, false, launch)
    }

    /// `start_ex` 加一个工作目录。`bash` 的 `workdir` 参数走这里——让模型传
    /// 目录比让它写 `cd x && ...` 可靠：每次调用都是全新的 shell，`cd` 不留存，
    /// 拼在命令里还会跟 `&&` / 引号纠缠。
    pub fn start_ex_in(
        &self,
        command: impl Into<String>,
        description: Option<String>,
        is_monitor: bool,
        cwd: Option<PathBuf>,
    ) -> String {
        let launch = Launch {
            cwd,
            ..Launch::default()
        };
        self.spawn_job(command, description, is_monitor, false, launch)
    }

    /// Register a **foreground** bash so the TUI can show its output while it
    /// runs. The caller owns the lifetime: wait on the snapshot, then `forget`.
    pub fn start_foreground(&self, command: impl Into<String>) -> String {
        self.spawn_job(command, None, false, true, Launch::default())
    }

    /// 同 [`Self::start_foreground`]（`foreground`）/ [`Self::start_ex_in`]，但命令按
    /// `sandbox` 包好的样子在系统沙箱里跑（见 `host::sandbox`）。跑完还会把受保护路径的
    /// 比对结果、以及「像是被沙箱拦了」的提示接在输出后面。
    pub fn start_sandboxed(
        &self,
        command: impl Into<String>,
        description: Option<String>,
        is_monitor: bool,
        foreground: bool,
        cwd: Option<PathBuf>,
        sandbox: SandboxRun,
    ) -> String {
        let launch = Launch {
            cwd,
            sandbox: Some(sandbox),
            ..Launch::default()
        };
        self.spawn_job(command, description, is_monitor, foreground, launch)
    }

    /// 起一条前台命令（`sandbox` 给了就在沙箱里跑），输出另抄一份到 `live` 给界面实时看。
    pub(crate) fn start_live(
        &self,
        command: impl Into<String>,
        description: Option<String>,
        cwd: Option<PathBuf>,
        sandbox: Option<SandboxRun>,
        live: Arc<LiveOutput>,
    ) -> String {
        let launch = Launch {
            cwd,
            sandbox,
            monitor: None,
            live: Some(live),
        };
        self.spawn_job(command, description, false, true, launch)
    }

    /// Drop a finished foreground command from the table so it stops holding
    /// its output buffer for the rest of the session.
    pub fn forget(&self, id: &str) {
        self.inner.lock().unwrap().remove(id);
    }

    /// 把一条还在跑的前台命令转成后台任务：**进程不动**，只是不再阻塞这一轮。
    ///
    /// 前台预算到点时用它替代 `kill`。命令本身已经过了权限门、也已经跑了几分钟，
    /// 杀掉等于把那几分钟扔了、还逼模型原样重跑一次；转后台则是把它留在 `Jobs`
    /// 里，跑完照常通知，完整输出写进文件。
    ///
    /// 返回 `false` = 没有这个 id（已经收尾并被 `forget` 掉了），或者它这一瞬间
    /// 自己跑完了：调用方照常把结果交回，不要说它转了后台。
    pub fn detach(&self, id: &str) -> bool {
        let Some(job) = self.inner.lock().unwrap().get(id).cloned() else {
            return false;
        };
        // 和 `run_job` 收尾互斥：要么它在前台跑完（结果随这次调用交回），要么转了
        // 后台（跑完发通知），不会两头落空。
        let _settle = job.settle.lock().unwrap();
        if job.done.load(Ordering::Relaxed) {
            return false;
        }
        // `foreground` 决定它算不算「挡着这一轮」：`live_count` 与 tasks
        // pane 都看这一位。
        job.foreground.store(false, Ordering::Relaxed);
        // 转了后台就只能去文件里读完整输出（通知、读进度都指向它）。
        job.output.lock().unwrap().spill_from_now();
        drop(_settle);
        self.changed(id);
        true
    }

    /// `id` 的完整输出文件。后台任务一起就有；写盘失败时没有。
    pub fn output_path(&self, id: &str) -> Option<String> {
        self.inner
            .lock()
            .unwrap()
            .get(id)
            .and_then(|job| job.output.lock().unwrap().spill_path())
    }

    fn spawn_job(
        &self,
        command: impl Into<String>,
        description: Option<String>,
        is_monitor: bool,
        foreground: bool,
        launch: Launch,
    ) -> String {
        let command = command.into();
        let id = format!("job-{}", JOB_SEQ.fetch_add(1, Ordering::Relaxed));
        // 接收端必须在 spawn 之前就建好：`subscribe()` 只看得到订阅之后的变更，
        // 放到 run_job 里订阅的话，早于它执行的 kill 信号会被整个丢掉。
        let (cancel, cancel_rx) = tokio::sync::watch::channel(false);
        let mut output = OutputBuf::with_id(&id);
        if !foreground {
            output.spill_from_now();
        }
        let job = Arc::new(Job {
            command: command.clone(),
            output: Mutex::new(output),
            exit_note: Mutex::new(None),
            done: AtomicBool::new(false),
            cancel,
            description,
            is_monitor,
            foreground: AtomicBool::new(foreground),
            start_time: SystemTime::now(),
            owner: calling_page(),
            session: calling_session(),
            reported: AtomicBool::new(false),
            settle: Mutex::new(()),
            ended: Mutex::new(None),
        });
        self.inner.lock().unwrap().insert(id.clone(), job.clone());
        let finished = Finisher {
            id: id.clone(),
            hook: self.on_finish.clone(),
            changed: self.on_change.clone(),
        };
        if !foreground {
            self.changed(&id);
        }
        // 调用页开着审计：记下这条命令，给它开出口代理口（没开就是 None、什么都不做）。
        let audit =
            crate::host::audit::for_command(&id, &command, is_monitor, launch.cwd.as_deref());
        tokio::spawn(run_job(job, command, cancel_rx, finished, audit, launch));
        id
    }

    fn snap(id: &str, job: &Job, for_model: bool) -> JobSnapshot {
        let body = {
            let buf = job.output.lock().unwrap();
            if for_model {
                buf.render_for_model()
            } else {
                buf.render()
            }
        };
        let note = job.exit_note.lock().unwrap().clone();
        let output = match note {
            Some(note) if body.trim().is_empty() => note,
            Some(note) => format!("{note}\n{body}"),
            None => body,
        };
        JobSnapshot {
            id: id.into(),
            command: job.command.clone(),
            done: job.done.load(Ordering::Relaxed),
            output,
            description: job.description.clone(),
            is_monitor: job.is_monitor,
            foreground: job.foreground.load(Ordering::Relaxed),
            start_time: job.start_time,
        }
    }

    pub fn list(&self) -> Vec<JobSnapshot> {
        self.inner
            .lock()
            .unwrap()
            .iter()
            .map(|(id, job)| Self::snap(id, job, false))
            .collect()
    }

    /// 与 [`Jobs::list`] 同形，但 `output` 只放最后一行。
    ///
    /// 给主界面任务条用：它常驻、每 80ms 重绘，走 `list()` 的话每帧都要把每个
    /// 任务最多 20KB 的输出整份拼出来再克隆，只为显示一行进度摘要。
    pub fn list_brief(&self) -> Vec<JobSnapshot> {
        self.inner
            .lock()
            .unwrap()
            .iter()
            .map(|(id, job)| {
                let tail = job.output.lock().unwrap().last_line(TAIL_LINE_BYTES);
                JobSnapshot {
                    id: id.clone(),
                    command: job.command.clone(),
                    done: job.done.load(Ordering::Relaxed),
                    output: tail,
                    description: job.description.clone(),
                    is_monitor: job.is_monitor,
                    foreground: job.foreground.load(Ordering::Relaxed),
                    start_time: job.start_time,
                }
            })
            .collect()
    }

    /// 任务条只需要知道「有没有活着的后台任务」，不必建快照。
    pub fn live_count(&self) -> usize {
        self.inner
            .lock()
            .unwrap()
            .values()
            .filter(|job| {
                !job.done.load(Ordering::Relaxed) && !job.foreground.load(Ordering::Relaxed)
            })
            .count()
    }

    /// 只读完成位，不碰输出缓冲。
    ///
    /// 前台 bash 每 20ms 轮询一次；走 `snapshot()` 的话每次都要 `render()` 把
    /// 头尾拼成一个最大 20KB 的 String，一条 30s 的命令要白拼 1500 次，只为读
    /// 一个 bool。
    pub(crate) fn is_done(&self, id: &str) -> Option<bool> {
        self.inner
            .lock()
            .unwrap()
            .get(id)
            .map(|job| job.done.load(Ordering::Relaxed))
    }

    /// 给人看的快照（TUI）：输出超预算时保头尾，见 [`OutputBuf::render`]。
    pub fn snapshot(&self, id: &str) -> Option<JobSnapshot> {
        self.inner
            .lock()
            .unwrap()
            .get(id)
            .map(|job| Self::snap(id, job, false))
    }

    /// 交给模型的快照（bash 结果）：落盘后只有开头预览加按行号的
    /// 读取提示，见 [`OutputBuf::render_for_model`]。
    pub(crate) fn model_snapshot(&self, id: &str) -> Option<JobSnapshot> {
        self.inner
            .lock()
            .unwrap()
            .get(id)
            .map(|job| Self::snap(id, job, true))
    }

    pub async fn wait(&self, ids: &[String], timeout_ms: u64) -> Vec<JobSnapshot> {
        let deadline =
            tokio::time::Instant::now() + std::time::Duration::from_millis(timeout_ms.max(1));
        loop {
            let snaps: Vec<_> = ids.iter().filter_map(|id| self.snapshot(id)).collect();
            if snaps.iter().all(|s| s.done) || tokio::time::Instant::now() >= deadline {
                return if snaps.is_empty() {
                    ids.iter()
                        .map(|id| JobSnapshot {
                            id: id.clone(),
                            command: String::new(),
                            done: true,
                            output: format!(
                                "Task {id} not found. No background tasks exist in this session."
                            ),
                            description: None,
                            is_monitor: false,
                            foreground: false,
                            start_time: SystemTime::UNIX_EPOCH,
                        })
                        .collect()
                } else {
                    snaps
                };
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
    }

    pub async fn kill(&self, id: &str) -> String {
        let job = self.inner.lock().unwrap().get(id).cloned();
        let Some(job) = job else {
            return format!(
                "Job {id} not found. Subagents are not jobs: use list_agents / interrupt_agent for them."
            );
        };
        if job.done.load(Ordering::Relaxed) {
            return format!("{id} already finished");
        }
        // 只发信号：run 任务自己 kill 并收尾。这样 kill 不会被运行中的 wait 挡住。
        let _ = job.cancel.send(true);
        format!("killed {id}")
    }
}

/// 起一条任务时除了命令本身的几样：在哪跑、沙箱、是不是 monitor、要不要抄一份输出出去。
#[derive(Default)]
struct Launch {
    cwd: Option<PathBuf>,
    sandbox: Option<SandboxRun>,
    monitor: Option<MonitorRun>,
    live: Option<Arc<LiveOutput>>,
}

/// 开头多少字节里没有被切断的字：末尾那个 UTF-8 序列还没收全就停在它前面。本来就不是
/// UTF-8 的字节算完整（交给 lossy 换成替换字符），不会卡在它前面等。
fn whole_chars(bytes: &[u8]) -> usize {
    let tail = bytes.len().saturating_sub(3);
    for at in (tail..bytes.len()).rev() {
        let need = match bytes[at] {
            0b1100_0000..=0b1101_1111 => 2,
            0b1110_0000..=0b1110_1111 => 3,
            0b1111_0000..=0b1111_0111 => 4,
            0b1000_0000..=0b1011_1111 => continue,
            _ => 1,
        };
        return if at + need > bytes.len() {
            at
        } else {
            bytes.len()
        };
    }
    bytes.len()
}

/// 前台命令还没推给界面的输出最多攒这么多字节，再多只留结尾。
pub(crate) const LIVE_BYTES: usize = 16 * 1024;

/// 前台命令的输出另抄一份给界面实时看：两个读端往里写，[`LiveOutput::take`] 取走。
/// 界面跟不上（`yes`、刷屏的构建）时只留结尾 [`LIVE_BYTES`]，丢了多少字节记下来。
#[derive(Default)]
pub(crate) struct LiveOutput {
    held: Mutex<HeldOutput>,
}

#[derive(Default)]
struct HeldOutput {
    buf: Vec<u8>,
    skipped: u64,
}

impl LiveOutput {
    fn push(&self, bytes: &[u8]) {
        let mut held = self.held.lock().unwrap();
        held.buf.extend_from_slice(bytes);
        if held.buf.len() > LIVE_BYTES {
            // 从一行的开头留起；整段没有换行（进度条）就从字节数截，别把一个字切开。
            let cut = held.buf.len() - LIVE_BYTES;
            let cut = match held.buf[cut..].iter().position(|b| *b == b'\n') {
                Some(nl) if cut + nl + 1 < held.buf.len() => cut + nl + 1,
                _ => {
                    cut + held.buf[cut..].len() - trim_leading_continuation(&held.buf[cut..]).len()
                }
            };
            held.buf.drain(..cut);
            held.skipped += cut as u64;
        }
    }

    /// 取走攒着的：`(正文, 它前面丢了多少字节)`。末尾那个还没收全的字留到下次。
    pub(crate) fn take(&self) -> Option<(String, u64)> {
        let mut held = self.held.lock().unwrap();
        let whole = whole_chars(&held.buf);
        if whole == 0 {
            return None;
        }
        let rest = held.buf.split_off(whole);
        let text = String::from_utf8_lossy(&held.buf).into_owned();
        held.buf = rest;
        Some((text, std::mem::take(&mut held.skipped)))
    }
}

/// `monitor` 多出来的两样：到期时间，和 stdout 的事件出口。
pub struct MonitorRun {
    timeout: Duration,
    events: tokio::sync::mpsc::UnboundedSender<Vec<u8>>,
}

/// 把一个读端持续抽干到共享缓冲。stdout / stderr 各跑一份，必须并发。`events` 是
/// `monitor` 的 stdout：每一块另抄一份出去，读端关了它就随之掉线（收端据此冲掉残行）。
async fn pump<R: AsyncRead + Unpin>(
    reader: Option<R>,
    job: Arc<Job>,
    events: Option<tokio::sync::mpsc::UnboundedSender<Vec<u8>>>,
    live: Option<Arc<LiveOutput>>,
) {
    let Some(mut reader) = reader else { return };
    let mut chunk = [0u8; 8192];
    loop {
        match reader.read(&mut chunk).await {
            Ok(0) | Err(_) => return,
            Ok(n) => {
                job.output.lock().unwrap().push(&chunk[..n]);
                if let Some(tx) = &events {
                    let _ = tx.send(chunk[..n].to_vec());
                }
                // 转了后台就不再抄：那次工具调用已经交回，没人来取了。
                if let Some(live) = &live {
                    if job.foreground.load(Ordering::Relaxed) {
                        live.push(&chunk[..n]);
                    }
                }
            }
        }
    }
}

/// 起这条任务的那一页的会话身份。任务都是在工具调用里起的，执行期 ctx 就是调用页。
pub(crate) fn calling_page() -> Option<String> {
    crate::tools::registry::exec_ctx()
        .and_then(|ctx| ctx.get::<Sessions>(SESSIONS))
        .map(|s| s.identity().to_string())
}

/// 起这条任务时调用页显示的会话 id（只认主会话的页；子代理、还没有 id 的会话是 `None`）。
pub(crate) fn calling_session() -> Option<String> {
    crate::tools::registry::exec_ctx()
        .and_then(|ctx| ctx.get::<Sessions>(SESSIONS))
        .filter(|s| s.is_main())
        .map(|s| s.live_session_id())
        .filter(|id| !id.is_empty())
}

/// 现在显示着会话 `session` 的那一页（`main` / `main#N`）。哪一页都没显示它是 `None`。
/// `ctx` 是根：挨页问（有 `"tabs"` 时），再问根自己那一页。
pub fn page_showing(ctx: &Context, session: &str) -> Option<String> {
    let pages = ctx
        .get::<crate::Tabs>(TABS)
        .map(|tabs| tabs.contexts())
        .unwrap_or_default();
    pages
        .iter()
        .chain(std::iter::once(ctx))
        .filter_map(|page| page.get::<Sessions>(SESSIONS))
        .find(|s| s.is_main() && s.live_session_id() == session)
        .map(|s| s.identity().to_string())
}

/// 一条任务的通知该送到哪。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum JobRoute {
    /// 送进这一页（主会话的页，或者子代理的 id）的信箱。
    Page(String),
    /// 它的会话眼下哪一页都没显示：先替这段会话收着，会话回到某一页时再送。
    Held(String),
    /// 不是在哪一页里起的：没有谁在等它。
    Nowhere,
}

/// 任务的通知送到哪：跟着它的会话走（见 `Job::session`）；没有会话的照旧按起它的那一页。
pub fn route(ctx: &Context, owner: Option<&str>, session: Option<&str>) -> JobRoute {
    let Some(owner) = owner else {
        return JobRoute::Nowhere;
    };
    match session.filter(|s| !s.is_empty()) {
        Some(session) => match page_showing(ctx, session) {
            Some(page) => JobRoute::Page(page),
            None => JobRoute::Held(session.to_string()),
        },
        None => JobRoute::Page(owner.to_string()),
    }
}

/// `run_job` 收尾时报「跑完了」用的：任务 id 和 [`Jobs`] 上的钩子。
struct Finisher {
    id: String,
    hook: Arc<OnceLock<FinishHook>>,
    changed: Arc<OnceLock<ChangeHook>>,
}

impl Finisher {
    /// 置 `done`；这时已经不在前台（后台任务、或转入后台的前台命令）才调钩子。
    ///
    /// 还在前台的命令由等它的那次调用交回结果，不通知。
    fn settle(self, job: &Job, end: JobEnd) {
        let background = {
            let _settle = job.settle.lock().unwrap();
            *job.ended.lock().unwrap() = Some((end.clone(), SystemTime::now()));
            job.done.store(true, Ordering::Relaxed);
            !job.foreground.load(Ordering::Relaxed)
        };
        if !background {
            return;
        }
        if let Some(changed) = self.changed.get() {
            changed(&self.id);
        }
        let Some(hook) = self.hook.get() else {
            return;
        };
        let (ending, ending_is_all, lines, spill) = {
            let buf = job.output.lock().unwrap();
            let (ending, all) = buf.ending(ENDING_BYTES);
            (ending, all, buf.line_count(), buf.spill_path())
        };
        hook(JobFinished {
            id: self.id,
            owner: job.owner.clone(),
            session: job.session.clone(),
            command: job.command.clone(),
            description: job.description.clone(),
            is_monitor: job.is_monitor,
            end,
            elapsed: job.start_time.elapsed().unwrap_or_default(),
            ending,
            ending_is_all,
            lines,
            spill,
        });
    }
}

async fn run_job(
    job: Arc<Job>,
    command: String,
    mut cancel: tokio::sync::watch::Receiver<bool>,
    finished: Finisher,
    audit: Option<crate::host::audit::CommandAudit>,
    launch: Launch,
) {
    let Launch {
        cwd,
        sandbox,
        monitor,
        live,
    } = launch;
    let (timeout, events) = match monitor {
        Some(m) => (Some(m.timeout), Some(m.events)),
        None => (None, None),
    };
    // 先补上审计的 `export`（写在命令前面，profile 盖不掉），再按沙箱策略包：沙箱规则要看
    // 最终的命令。包不上就是起不来，命令不会退回沙箱外去跑。
    let run = match &audit {
        Some(audit) => audit.wrap(&command),
        None => command,
    };
    let (mut builder, guard, network) = match sandbox {
        Some(sandboxed) => match sandboxed.prepare(&run) {
            Ok(prepared) => {
                let (cmd, guard) = prepared.into_command();
                (
                    tokio::process::Command::from(cmd),
                    Some(guard),
                    Some(sandboxed.network),
                )
            }
            Err(e) => {
                job.output.lock().unwrap().push(e.as_bytes());
                if let Some(audit) = audit {
                    audit.finish(None);
                }
                finished.settle(&job, JobEnd::SpawnFailed);
                return;
            }
        },
        None => {
            let mut cmd = tokio::process::Command::new("bash");
            cmd.arg("-lc").arg(&run);
            (cmd, None, None)
        }
    };
    // stdin 不接：不设就继承 Dock 自己的 stdin，TUI 里一条 `read` / `[y/N]` 会跟界面
    // 抢键盘，或者一直挂着等。接 /dev/null，要输入的命令读到 EOF 当场失败。
    builder
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);
    if let Some(cwd) = cwd.as_deref() {
        builder.current_dir(cwd);
    }
    if let Some(audit) = &audit {
        builder.envs(audit.env.iter().map(|(k, v)| (k.as_str(), v.as_str())));
    }
    if let Some(bin) = dock_bin() {
        builder.env(DOCK_BIN_ENV, bin);
    }
    let spawned = builder.spawn();
    let mut child = match spawned {
        Err(e) => {
            job.output
                .lock()
                .unwrap()
                .push(format!("Error spawning bash: {e}").as_bytes());
            if let Some(audit) = audit {
                audit.finish(None);
            }
            finished.settle(&job, JobEnd::SpawnFailed);
            return;
        }
        Ok(child) => child,
    };

    // stdout 与 stderr 必须并发抽干。任一侧写满管道缓冲（64KB）子进程就会阻塞，
    // 而子进程不退出另一侧永远读不到 EOF —— 旧实现顺序 `read_to_end` 正是这样
    // 把 `cargo build` 这类往 stderr 猛写的命令永久挂死的。
    let out = tokio::spawn(pump(child.stdout.take(), job.clone(), events, live.clone()));
    let err = tokio::spawn(pump(child.stderr.take(), job.clone(), None, live));
    let (abort_out, abort_err) = (out.abort_handle(), err.abort_handle());

    let mut killed = false;
    let mut expired = false;
    let expiry = async {
        match timeout {
            Some(d) => tokio::time::sleep(d).await,
            None => std::future::pending().await,
        }
    };
    let status = tokio::select! {
        st = child.wait() => st.ok(),
        _ = cancel.changed() => {
            killed = true;
            let _ = child.kill().await;
            child.wait().await.ok()
        }
        _ = expiry => {
            expired = true;
            let _ = child.kill().await;
            child.wait().await.ok()
        }
    };

    // 子进程退出不代表管道关闭：孙进程（`sleep 60 &`）继承了写端就还开着。
    let drain = async {
        let _ = tokio::join!(out, err);
    };
    if tokio::time::timeout(DRAIN_GRACE, drain).await.is_err() {
        abort_out.abort();
        abort_err.abort();
    }

    // 我们自己发的 SIGKILL 不是命令的失败原因，报 `exit signal: 9` 只会误导。
    if let Some(st) = status {
        if !st.success() && !killed && !expired {
            *job.exit_note.lock().unwrap() = Some(format!("exit {st}"));
        }
    }
    if let Some(network) = network {
        // Landlock 挡不住可写目录里的 `.git/hooks` 这些，跑完在这里比对还原。
        if let Some(note) = guard
            .flatten()
            .and_then(|g| crate::host::sandbox::guard_note(&g.restore()))
        {
            job.output
                .lock()
                .unwrap()
                .push(format!("\n{note}\n").as_bytes());
        }
        let failed = status.is_some_and(|st| !st.success());
        if failed && !killed && !expired {
            let text = job.output.lock().unwrap().render();
            let code = status.and_then(|st| st.code());
            if dock_sandbox::looks_like_denial(code, &text, !network) {
                let hint = crate::host::sandbox::denial_hint(network);
                job.output
                    .lock()
                    .unwrap()
                    .push(format!("\n{hint}\n").as_bytes());
            }
        }
    }
    if job.output.lock().unwrap().total == 0 && job.exit_note.lock().unwrap().is_none() {
        job.output.lock().unwrap().push(b"(no output)");
    }
    let end = if killed {
        JobEnd::Killed
    } else if expired {
        JobEnd::Expired
    } else {
        match status.and_then(|st| st.code()) {
            Some(code) => JobEnd::Exited(code),
            None => JobEnd::Signaled,
        }
    };
    if let Some(audit) = audit {
        audit.finish(status.and_then(|st| st.code()));
    }
    finished.settle(&job, end);
}

impl Default for Jobs {
    fn default() -> Self {
        Self::new()
    }
}

pub fn jobs() -> Plugin {
    plugin("jobs", Inject::new(), |ctx, _: &()| {
        let jobs = Jobs::new();
        let emit = ctx.clone();
        jobs.set_on_finish(Arc::new(move |done: JobFinished| {
            emit.emit(JOB_FINISHED, done);
        }));
        let emit = ctx.clone();
        jobs.set_on_change(Arc::new(move |id: &str| {
            emit.emit(JOB_CHANGED, JobChanged { id: id.to_string() });
        }));
        Ok(Some(ctx.provide(JOBS, jobs)?))
    })
}

const KILL_PARAMS: &str =
    r#"{"type":"object","properties":{"job_id":{"type":"string"}},"required":["job_id"]}"#;

/// `kill_task`。没有查询工具：后台任务跑完会通知，完整输出在 bash 返回、通知里给的
/// 文件里，用 `read_file` 读；进展用 `monitor`。同 Claude Code（后台 Bash + 通知 +
/// 读输出文件 + TaskStop），以前那颗 `job` 绝大多数时候被拿来干等。
pub fn tool_jobs() -> Plugin {
    plugin("tool-jobs", Inject::from([TOOLS, JOBS]), |ctx, _: &()| {
        let tools = ctx.require::<Tools>(TOOLS)?;
        let kill: ToolBody = {
            let ctx = ctx.clone();
            std::sync::Arc::new(move |call| {
                let ctx = ctx.clone();
                Box::pin(async move { kill_task(&ctx, call).await })
            })
        };
        own_registered(
            ctx,
            // kill_task 在内置预设里按需（`on_demand_tools`）。
            vec![tools.register(
                ToolSpec {
                    name: "kill_task".into(),
                    description: "Terminate a running background terminal command or monitor by its job_id. An unknown id lists what is still running. Subagents are not jobs: stop a subagent's turn with interrupt_agent.".into(),
                    parameters_json: KILL_PARAMS.into(),
                },
                kill,
            )?],
        )?;
        Ok(None)
    })
}

/// `job_id` 是现在的名字，`task_id` 是旧名；数组形（`job_ids` / `task_ids`）取第一个。
///
/// 继续认旧名不是为了兼容磁盘格式，是为了模型：`/resume` 回来的历史里全是旧参数名，
/// 模型照着抄一遍是常态。认下来比回一句「参数名错了」便宜。
const ID_KEYS: [&str; 2] = ["job_ids", "task_ids"];
const ID_KEYS_SINGULAR: [&str; 2] = ["job_id", "task_id"];

fn parse_id(raw: &str) -> Option<String> {
    let v: serde_json::Value = serde_json::from_str(raw).unwrap_or(serde_json::Value::Null);
    let non_empty = |x: &serde_json::Value| x.as_str().filter(|s| !s.is_empty()).map(String::from);
    ID_KEYS_SINGULAR
        .iter()
        .find_map(|k| v.get(k).and_then(non_empty))
        .or_else(|| {
            ID_KEYS.iter().find_map(|k| {
                v.get(k)
                    .and_then(|x| x.as_array())
                    .and_then(|arr| arr.iter().find_map(non_empty))
            })
        })
}

/// ` 12m04s`——还在跑的任务跑了多久。
fn elapsed_suffix(s: &JobSnapshot) -> String {
    if s.done {
        return String::new();
    }
    match s.start_time.elapsed() {
        Ok(d) => {
            let secs = d.as_secs();
            if secs >= 60 {
                format!(" {}m{:02}s", secs / 60, secs % 60)
            } else {
                format!(" {secs}s")
            }
        }
        // 系统时钟往回跳过：宁可不印，也不印一个负数似的怪值。
        Err(_) => String::new(),
    }
}

/// 还在跑的后台任务，一条一行：已跑多久、id、命令。不带输出正文。
fn running_list(jobs: &Jobs) -> String {
    let mut rows: Vec<_> = jobs
        .list_brief()
        .into_iter()
        .filter(|j| !j.foreground && !j.done)
        .collect();
    if rows.is_empty() {
        return "No background jobs are running.".into();
    }
    rows.sort_by_key(|j| j.start_time);
    let lines: Vec<String> = rows
        .iter()
        .map(|j| format!("[running{}] {} {}", elapsed_suffix(j), j.id, j.command))
        .collect();
    format!("Running background jobs:\n{}", lines.join("\n"))
}

async fn kill_task(ctx: &cordis::Context, call: ToolCall) -> ToolResult {
    let Some(jobs) = ctx.get::<Jobs>(JOBS) else {
        return tool_result(call, "Error: jobs is not mounted");
    };
    let Some(id) = parse_id(&call.arguments) else {
        let list = running_list(&jobs);
        return tool_result(call, format!("Error: job_id is required.\n{list}"));
    };
    match jobs.is_done(&id) {
        // 不认识这个 id：列出还在跑的，代替以前 `job` 的清点。
        None => {
            let list = running_list(&jobs);
            tool_result(
                call,
                format!(
                    "Job {id} not found. Subagents are not jobs: use list_agents / interrupt_agent for them.\n{list}"
                ),
            )
        }
        Some(done) => {
            // 模型自己停的：它知道，停下来以后不再发「被停掉了」的通知。已经跑完的不算——
            // 那条跑完的通知它还没看到，照常送。
            if !done {
                jobs.mark_reported(&id);
                ctx.emit(JOB_REPORTED, JobReported { id: id.clone() });
            }
            tool_result(call, jobs.kill(&id).await)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `kill_task` 认不出 id 时列出还在跑的：只列后台、没跑完的，带已跑多久，不带输出。
    /// 这是删掉 `job` 之后模型唯一的清点途径。
    #[tokio::test]
    async fn an_unknown_kill_lists_what_is_still_running() {
        let _env = dock_base::test_env::scoped().home();
        let jobs = Jobs::new();
        let running = jobs.start("sleep 30");
        let finished = jobs.start("echo done");
        let foreground = jobs.start_foreground("sleep 30");
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while jobs.is_done(&finished) != Some(true) {
            assert!(std::time::Instant::now() < deadline, "echo 没在 10s 内跑完");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let list = running_list(&jobs);
        for id in [&running, &foreground] {
            let _ = jobs.kill(id).await;
        }
        assert!(
            list.contains(&format!("[running 0s] {running} sleep 30")),
            "{list}"
        );
        assert!(!list.contains(&finished), "跑完的不列：{list}");
        assert!(!list.contains(&foreground), "前台命令不是后台任务：{list}");
        assert_eq!(
            running_list(&Jobs::new()),
            "No background jobs are running."
        );
    }

    /// 旧参数名照认：`/resume` 回来的历史里是 `task_id` / `job_ids`。
    #[test]
    fn kill_accepts_the_old_id_names() {
        for raw in [
            r#"{"job_id":"job-3"}"#,
            r#"{"task_id":"job-3"}"#,
            r#"{"job_ids":["job-3"]}"#,
            r#"{"task_ids":["","job-3"]}"#,
        ] {
            assert_eq!(parse_id(raw).as_deref(), Some("job-3"), "{raw}");
        }
        assert_eq!(parse_id(r#"{"job_id":""}"#), None);
    }

    /// 后台任务一起就落盘：没有 `job` 可查，通知和 bash 返回给的路径是读完整输出的唯一
    /// 途径，哪怕输出只有一行也得有这个文件。
    #[tokio::test]
    async fn a_background_job_writes_its_output_file_from_the_start() {
        let _env = dock_base::test_env::scoped().home();
        let (jobs, mut rx) = hooked();
        let id = jobs.start("echo one; echo two");
        let path = jobs.output_path(&id).expect("后台任务一起就该有输出文件");
        let done = finish_of(&mut rx).await;
        assert_eq!(done.spill.as_deref(), Some(path.as_str()));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "one\ntwo\n");
    }

    /// 前台命令转后台的那一刻开始落盘，之前已经产出的输出一个字节不丢。
    #[tokio::test]
    async fn a_detached_command_keeps_what_it_printed_before() {
        let _env = dock_base::test_env::scoped().home();
        let (jobs, mut rx) = hooked();
        let id = jobs.start_foreground("echo before; sleep 0.5; echo after");
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert_eq!(jobs.output_path(&id), None, "前台命令不落盘");
        assert!(jobs.detach(&id));
        let path = jobs.output_path(&id).expect("转后台就该有输出文件");
        finish_of(&mut rx).await;
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "before\nafter\n");
    }

    /// stdin 接 /dev/null：要输入的命令读到 EOF 当场失败，不挂住、不跟 TUI 抢键盘。
    #[tokio::test]
    async fn a_command_that_reads_stdin_gets_eof() {
        let _env = dock_base::test_env::scoped().home();
        let (jobs, mut rx) = hooked();
        let id = jobs.start("read answer; echo \"read=$? answer=[$answer]\"");
        let done = finish_of(&mut rx).await;
        assert_eq!(done.end, JobEnd::Exited(0));
        assert!(
            std::fs::read_to_string(jobs.output_path(&id).unwrap())
                .unwrap()
                .contains("read=1 answer=[]"),
            "{}",
            done.ending
        );
    }

    /// S2：超出内存预算的输出要边跑边落盘，**一个字节都不能丢**。
    ///
    /// `push` 里的 `tail.drain` 是即时丢弃，所以落盘必须在跨过阈值之前发生；
    /// 晚一步中间那段就永远回不来了。这条用例正是钉住这个时序。
    #[test]
    fn oversized_output_spills_every_byte_while_running() {
        let _env = dock_base::test_env::scoped().home();
        let mut buf = OutputBuf::with_id("spill-job");
        // 每块 1KB，总量远超 HEAD+TAIL，逼它在中途开始落盘。
        let mut expected = Vec::new();
        for i in 0..40u32 {
            let chunk = format!("{i:04}{}\n", "x".repeat(1_019));
            buf.push(chunk.as_bytes());
            expected.extend_from_slice(chunk.as_bytes());
        }
        let rendered = buf.render_for_model();
        assert!(rendered.contains("输出太长"), "{rendered}");
        let path = dock_base::tool_output::spill_dir().join(format!(
            "{}.txt",
            dock_base::tool_output::offload_stem("spill-job")
        ));
        assert!(
            rendered.contains(&path.to_string_lossy().to_string()),
            "截断提示要给出落盘路径：{rendered}"
        );
        let on_disk = std::fs::read(&path).expect("完整输出应已落盘");
        assert_eq!(
            on_disk.len(),
            expected.len(),
            "落盘副本必须是完整输出，不能有丢失"
        );
        assert_eq!(on_disk, expected, "落盘内容要与原始字节逐字一致");
    }

    /// 从截断提示里抠出 `key=N`。
    fn number_after(rendered: &str, key: &str) -> usize {
        let at = rendered
            .find(key)
            .unwrap_or_else(|| panic!("提示里要有 {key}：{rendered}"))
            + key.len();
        rendered[at..]
            .chars()
            .take_while(char::is_ascii_digit)
            .collect::<String>()
            .parse()
            .unwrap()
    }

    /// 截断提示之前的那段就是预览。
    fn preview(rendered: &str) -> &str {
        &rendered[..rendered.find("\n[… 输出太长").expect("要有截断提示")]
    }

    /// #174：落盘后只内联开头的预览，并说清从哪一行接着读。按提示的 offset 读，
    /// 和预览拼起来要正好是全文：不重叠（看过的行不用重读），也不漏行。
    #[test]
    fn spilled_output_previews_and_names_the_next_line() {
        let _env = dock_base::test_env::scoped().home();
        let mut buf = OutputBuf::with_id("lines-job");
        let full: String = (1..=3000).map(|i| format!("line {i:05}\n")).collect();
        for chunk in full.as_bytes().chunks(700) {
            buf.push(chunk);
        }
        let rendered = buf.render_for_model();
        let head = preview(&rendered);
        assert!(head.len() <= PREVIEW_BYTES, "预览 {} 字节", head.len());
        assert!(rendered.contains("3000 行"), "{rendered}");

        let path = dock_base::tool_output::spill_dir().join(format!(
            "{}.txt",
            dock_base::tool_output::offload_stem("lines-job")
        ));
        let file = std::fs::read_to_string(&path).unwrap();
        // 和 read_file 同口径取行。
        let rest: String = file
            .split_inclusive('\n')
            .skip(number_after(&rendered, "offset=") - 1)
            .collect();
        assert_eq!(
            format!("{head}{rest}"),
            full,
            "预览 + 从 offset 起读到的部分必须正好拼回全文"
        );
        // 看结论的那条 offset 指向最后 50 行。
        let tail_at = rendered.rfind("offset=").unwrap();
        assert_eq!(number_after(&rendered[tail_at..], "offset="), 2951);
    }

    /// 整段输出没有换行（一行几十 KB）：预览是这一行的一截，提示要指向第 1 行。
    #[test]
    fn spilled_single_line_points_at_line_one() {
        let _env = dock_base::test_env::scoped().home();
        let mut buf = OutputBuf::with_id("one-line-job");
        buf.push("z".repeat(60_000).as_bytes());
        let rendered = buf.render_for_model();
        assert!(rendered.contains("1 行"), "{rendered}");
        assert!(rendered.contains("第 1 行的开头一截"), "{rendered}");
        assert_eq!(number_after(&rendered, "offset="), 1);
    }

    /// 给人看的视图（TUI 任务行、输出查看器）不跟着缩：人要看最新进度和报错，
    /// 都在尾巴上。落盘时同样给路径。
    #[test]
    fn human_view_keeps_the_tail_when_spilled() {
        let _env = dock_base::test_env::scoped().home();
        let mut buf = OutputBuf::with_id("human-job");
        let full: String = (1..=3000).map(|i| format!("line {i:05}\n")).collect();
        buf.push(full.as_bytes());
        let rendered = buf.render();
        assert!(rendered.trim_end().ends_with("line 03000"), "要保留结尾");
        assert!(
            rendered.len() > HEAD_BYTES + TAIL_BYTES - 64,
            "{}",
            rendered.len()
        );
        assert!(rendered.contains("完整输出已写入"), "{rendered}");
        assert_eq!(
            buf.last_line(TAIL_LINE_BYTES),
            "line 03000",
            "任务行取的是真正的最后一行"
        );
    }

    /// 落盘文件开得了、后来写不进（磁盘满）：文件残缺，不能再按它给预览，
    /// 要退回内联头尾。用只读句柄模拟写失败。
    #[test]
    fn spill_append_failure_falls_back_to_head_and_tail() {
        let _env = dock_base::test_env::scoped().home();
        let mut buf = OutputBuf::with_id("broken-job");
        buf.push("a".repeat(HEAD_BYTES + TAIL_BYTES + 10).as_bytes());
        let path = buf.spill.as_ref().expect("超预算应已开始落盘").path.clone();
        buf.spill.as_mut().unwrap().file = std::fs::File::open(&path).unwrap();
        buf.push(b"\nlast line after the disk filled up\n");
        assert!(buf.spill.is_none(), "追加失败要放弃落盘");
        assert!(!std::path::Path::new(&path).exists(), "残缺文件要删掉");
        // 磁盘又有空间了：也不能重开——重开只写得下头尾，中间那段早丢了。
        buf.push(b"more output once the disk recovered\n");
        assert!(buf.spill.is_none(), "放弃落盘后不能重开：{path}");
        assert!(!std::path::Path::new(&path).exists(), "不能再写出残缺文件");
        let rendered = buf.render_for_model();
        assert!(
            !rendered.contains("输出太长"),
            "不能按残缺文件给预览：{rendered}"
        );
        assert!(
            rendered
                .trim_end()
                .ends_with("more output once the disk recovered"),
            "要退回内联头尾"
        );
    }

    /// 跨过阈值那一刻没开成文件（目录不可写）：之后目录恢复了也不能补开，那时
    /// 中间的字节已经丢了。
    #[test]
    fn spill_is_not_reopened_after_a_failed_open() {
        let _env = dock_base::test_env::scoped().home();
        let dir = dock_base::tool_output::spill_dir();
        std::fs::create_dir_all(dir.parent().unwrap()).unwrap();
        std::fs::write(&dir, b"not a dir").unwrap();
        let mut buf = OutputBuf::with_id("late-job");
        buf.push("b".repeat(HEAD_BYTES + TAIL_BYTES + 10).as_bytes());
        assert!(buf.spill.is_none(), "目录不可写，开不成");
        std::fs::remove_file(&dir).unwrap();
        buf.push("c".repeat(30_000).as_bytes());
        assert!(buf.spill.is_none(), "错过的字节补不回来，不能补开");
        assert!(
            !buf.render_for_model().contains("输出太长"),
            "不能按残缺文件给预览"
        );
    }

    /// 没有落盘能力：没有文件可读，给模型的也保留完整的头 4KB + 尾 16KB。
    #[test]
    fn without_spill_keeps_head_and_tail_inline() {
        let mut buf = OutputBuf::default();
        buf.push("y".repeat(100_000).as_bytes());
        let rendered = buf.render_for_model();
        assert!(rendered.contains("已截断"), "{rendered}");
        assert!(
            rendered.len() > HEAD_BYTES + TAIL_BYTES,
            "没有文件可读时不该缩成预览：{}",
            rendered.len()
        );
    }

    /// 没超预算就不该建落盘文件——绝大多数命令都在这条路径上，
    /// 每条都写一个文件是纯粹的磁盘垃圾。
    #[test]
    fn small_output_does_not_spill() {
        let _env = dock_base::test_env::scoped().home();
        let mut buf = OutputBuf::with_id("small-job");
        buf.push(b"hello\n");
        let rendered = buf.render();
        assert_eq!(rendered, "hello\n");
        assert!(!dock_base::tool_output::spill_dir()
            .join(format!(
                "{}.txt",
                dock_base::tool_output::offload_stem("small-job")
            ))
            .exists());
    }

    /// 等钩子报出下一条跑完的任务。
    async fn finish_of(rx: &mut tokio::sync::mpsc::UnboundedReceiver<JobFinished>) -> JobFinished {
        tokio::time::timeout(Duration::from_secs(10), rx.recv())
            .await
            .expect("10s 内没有报跑完")
            .expect("钩子通道断了")
    }

    fn hooked() -> (Jobs, tokio::sync::mpsc::UnboundedReceiver<JobFinished>) {
        let jobs = Jobs::new();
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        jobs.set_on_finish(Arc::new(move |done| {
            let _ = tx.send(done);
        }));
        (jobs, rx)
    }

    /// 后台任务跑完报一次，带退出码、跑了多久和输出结尾。
    #[tokio::test]
    async fn a_background_job_reports_how_it_ended() {
        let _env = dock_base::test_env::scoped().home();
        let (jobs, mut rx) = hooked();
        let id = jobs.start("echo first; echo last; exit 3");
        let done = finish_of(&mut rx).await;
        assert_eq!(done.id, id);
        assert_eq!(done.end, JobEnd::Exited(3));
        assert!(done.ending_is_all, "{done:?}");
        assert!(done.ending.contains("first\nlast"), "{done:?}");
        assert_eq!(done.lines, 2, "退出码不在输出里，不算一行：{done:?}");
        assert_eq!(done.owner, None, "不在哪一页的一轮里起的，没有归属");
    }

    /// 「变了」的钩子：后台任务起了报一次、结束报一次，结束后 `info` 带着怎么结束的、
    /// 什么时候；前台命令不报，转入后台那一刻报。宿主（网关）靠它推任务条。
    #[tokio::test]
    async fn the_change_hook_reports_background_starts_detaches_and_ends() {
        let _env = dock_base::test_env::scoped().home();
        let (jobs, mut finished) = hooked();
        let (tx, mut changes) = tokio::sync::mpsc::unbounded_channel();
        jobs.set_on_change(Arc::new(move |id: &str| {
            let _ = tx.send(id.to_string());
        }));
        let id = jobs.start("echo hi; exit 2");
        assert_eq!(
            changes.recv().await.as_deref(),
            Some(id.as_str()),
            "起了报一次"
        );
        let started = jobs.info(&id).unwrap();
        assert!(!started.foreground && started.end.is_none());
        finish_of(&mut finished).await;
        assert_eq!(
            changes.recv().await.as_deref(),
            Some(id.as_str()),
            "结束报一次"
        );
        let ended = jobs.info(&id).unwrap();
        assert!(ended.done);
        assert_eq!(ended.end, Some(JobEnd::Exited(2)));
        assert!(ended.ended_at.is_some_and(|at| at >= ended.start_time));

        let fg = jobs.start_foreground("sleep 30");
        assert!(changes.try_recv().is_err(), "前台命令起了不报");
        assert!(jobs.detach(&fg));
        assert_eq!(
            changes.recv().await.as_deref(),
            Some(fg.as_str()),
            "转入后台报一次"
        );
        assert!(!jobs.info(&fg).unwrap().foreground);
        jobs.kill(&fg).await;
    }

    /// 给界面看的那份输出：一个字被两次读切开时等收全了再给；不是 UTF-8 的不卡住；
    /// 攒多了只留结尾、从一行开头起，并说清丢了多少。
    #[test]
    fn live_output_hands_over_whole_characters_and_only_the_tail() {
        let live = LiveOutput::default();
        let word = "过".as_bytes();
        live.push(b"14 ");
        live.push(&word[..1]);
        assert_eq!(live.take(), Some(("14 ".into(), 0)));
        assert_eq!(live.take(), None, "半个字先留着");
        live.push(&word[1..]);
        assert_eq!(live.take(), Some(("过".into(), 0)));
        live.push(b"a\xffb");
        assert_eq!(live.take(), Some(("a\u{fffd}b".into(), 0)));

        let line = "0123456789abcde\n";
        let total = LIVE_BYTES / line.len() + 100;
        for _ in 0..total {
            live.push(line.as_bytes());
        }
        let (text, skipped) = live.take().unwrap();
        assert!(
            text.len() <= LIVE_BYTES && text.starts_with("0123"),
            "{}",
            text.len()
        );
        assert_eq!(text.len() as u64 + skipped, (total * line.len()) as u64);
        // 一整段没有换行：按字节截，不切开字。
        live.push("好".repeat(LIVE_BYTES).as_bytes());
        let (text, skipped) = live.take().unwrap();
        assert!(!text.contains('\u{fffd}'), "没有切开字");
        assert!(skipped > 0);
    }

    /// 前台命令照常跑完不报：结果随那次调用交回了。
    #[tokio::test]
    async fn a_foreground_command_that_finishes_is_not_reported() {
        let _env = dock_base::test_env::scoped().home();
        let (jobs, mut rx) = hooked();
        let id = jobs.start_foreground("echo fg");
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while jobs.is_done(&id) != Some(true) {
            assert!(std::time::Instant::now() < deadline, "echo 没在 10s 内跑完");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(rx.try_recv().is_err(), "前台命令不该报跑完");
    }

    /// 转入后台的前台命令跑完要报：模型拿到的只是转后台那一刻的半截输出。
    #[tokio::test]
    async fn a_detached_foreground_command_reports_when_it_ends() {
        let _env = dock_base::test_env::scoped().home();
        let (jobs, mut rx) = hooked();
        let id = jobs.start_foreground("sleep 0.3; echo after-detach");
        assert!(jobs.detach(&id), "还在跑，应当转得动");
        let done = finish_of(&mut rx).await;
        assert_eq!(done.id, id);
        assert_eq!(done.end, JobEnd::Exited(0));
        assert!(done.ending.contains("after-detach"), "{done:?}");
    }

    /// 已经跑完的前台命令转不了后台：调用方照常交回结果，不能说它转了后台（那样
    /// 结果既不随调用交回、也不会有跑完通知）。
    #[tokio::test]
    async fn a_finished_command_cannot_be_detached() {
        let _env = dock_base::test_env::scoped().home();
        let (jobs, mut rx) = hooked();
        let id = jobs.start_foreground("echo quick");
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while jobs.is_done(&id) != Some(true) {
            assert!(std::time::Instant::now() < deadline, "echo 没在 10s 内跑完");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(!jobs.detach(&id), "跑完了就不该再转后台");
        assert!(rx.try_recv().is_err(), "前台跑完的不报");
    }

    /// 被停掉的报 `Killed`，不报信号 9。
    #[tokio::test]
    async fn a_killed_job_reports_killed() {
        let _env = dock_base::test_env::scoped().home();
        let (jobs, mut rx) = hooked();
        let id = jobs.start("sleep 30");
        assert!(jobs.kill(&id).await.contains("killed"));
        assert_eq!(finish_of(&mut rx).await.end, JobEnd::Killed);
    }

    /// 结尾从一行的开头起，至多给定字节；输出被截断过时不能自称是全部。
    #[test]
    fn the_ending_starts_at_a_line_and_knows_whether_it_is_all() {
        let mut buf = OutputBuf::default();
        let full: String = (1..=2000).map(|i| format!("line {i:05}\n")).collect();
        buf.push(full.as_bytes());
        let (ending, all) = buf.ending(100);
        assert!(!all);
        assert!(ending.starts_with("line "), "要从一行开头起：{ending:?}");
        assert!(ending.ends_with("line 02000\n"), "{ending:?}");
        assert!(ending.len() <= 100, "{}", ending.len());
        assert_eq!(buf.line_count(), 2000);

        let mut short = OutputBuf::default();
        short.push(b"one\ntwo");
        assert_eq!(short.ending(100), ("one\ntwo".to_string(), true));
        assert_eq!(short.line_count(), 2, "末尾没换行的残行也算一行");
    }
}
