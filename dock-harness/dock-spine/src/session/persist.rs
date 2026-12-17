//! Grok-shaped session folders under `$DOCK_HOME/sessions/<cwd-key>/<id>/`.
//!
//! Each session is `meta.json` + `chat_history.jsonl` (+ optional `compact.json`
//! so resume keeps the sampler prefix while the pager transcript stays full).
//! Fail-open: IO errors leave the in-memory log alone. Usage ledgers stay out
//! of these files (Grok: a new process resume starts a fresh `/usage` book).

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::session::log::{ArchivedSession, Place, Sampling};
use dock_base::config::dock_home;
use dock_base::types::{LlmOutput, LogEvent, ThinkingBlock, ToolCall, TurnEndStatus};

const HISTORY: &str = "chat_history.jsonl";
const META: &str = "meta.json";
const COMPACT: &str = "compact.json";
/// 会话目录下放子代理的子目录：`<会话>/subagents/<agent-id>/`。
const SUBAGENTS: &str = "subagents";
/// 子代理目录里的抬头（角色、任务、状态…）；对话还是 `chat_history.jsonl`。
const SUBAGENT_META: &str = "subagent.json";

#[derive(Clone, Debug, Serialize, Deserialize)]
struct MetaFile {
    id: String,
    title: String,
    cwd: String,
    #[serde(default)]
    updated_unix: u64,
    /// Agent preset active when this session was saved. Absent on old sessions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    preset_id: Option<String>,
    /// 这个会话选的模型（目录 id）。老会话没有。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    model: Option<String>,
    /// 推理强度，`"none"` = 思考关着。只和 `model` 一起有意义。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    effort: Option<String>,
    /// 会话的沙箱工作区（根、选定的项目目录、原地 / 工作树）。就在 `cwd` 原地时不写，
    /// 老会话也没有。注意 `cwd` 仍是归档目录（名册按它分组），不是当前目录。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    sandbox: Option<dock_sandbox::space::Space>,
    /// 工作区里的当前目录。和 `sandbox` 一起写；只有 `workdir` 没有 `sandbox` 是老写法，不认。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    workdir: Option<String>,
    /// 沙箱开没开（`/sandbox on|off`）。恢复会话时切回来；老会话没有，按配置的默认。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    sandbox_enabled: Option<bool>,
    /// 从哪分出来的（docs/SUBAGENT-FORK.md 第 4 节）。根会话、老会话没有。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    lineage: Option<crate::session::lineage::Lineage>,
}

impl MetaFile {
    fn place(&self) -> Option<Place> {
        let space = self.sandbox.clone()?;
        let cwd = self
            .workdir
            .as_deref()
            .map(PathBuf::from)
            .unwrap_or_else(|| space.root.clone());
        Some(Place { space, cwd })
    }

    fn sampling(&self) -> Option<Sampling> {
        let model = self.model.clone().filter(|m| !m.trim().is_empty())?;
        Some(Sampling {
            model,
            effort: self.effort.clone().unwrap_or_default(),
        })
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct CompactFile {
    from: usize,
    prefix: Vec<WireEvent>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct HistoryLine {
    ts: u64,
    #[serde(flatten)]
    event: WireEvent,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
enum WireEvent {
    User {
        text: String,
        /// 用户消息带的图：内容寻址的引用（**不写路径，也不写 base64**）。
        /// 旧会话没有这个字段，照旧读回来（只是没有图）。
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        images: Vec<crate::session::attachments::UserImageRef>,
    },
    PreStep,
    Prompt {
        text: String,
    },
    #[serde(rename = "system-reminder")]
    SystemReminder {
        text: String,
    },
    /// 只给用户看的卡片（`LogEvent::Notice`）。`kind` 是自由字符串：认不得的值
    /// 读成 `NoticeKind::Other`，不会让整条会话读不出来。
    Notice {
        /// 不能叫 `kind`：那是整个枚举的内部 tag 名。
        #[serde(default)]
        notice_kind: String,
        #[serde(default)]
        title: String,
        #[serde(default)]
        body: String,
    },
    Llm {
        #[serde(default)]
        text: String,
        #[serde(default)]
        reasoning: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reasoning_ms: Option<u64>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        tool_calls: Vec<WireToolCall>,
        /// Responses API 的原始 reasoning item，回放推理链要用。旧文件没有这个
        /// 字段，`default` 让它们照常读出来（只是不再有推理链可回放）。
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        reasoning_items: Vec<serde_json::Value>,
        /// Anthropic Messages 的 thinking / redacted_thinking（含 signature）。
        /// 旧文件没有这个字段，`default` 让它们照常读出来。
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        thinking_blocks: Vec<ThinkingBlock>,
        /// 本轮采样的失败详情。旧文件没有这个字段，`default` 让它们照常读出来。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
        /// `error` 是循环自己停下这一轮的说明，不是请求失败（见
        /// `LlmOutput::stopped_by_loop`）。只在为真时落盘；旧文件没有它，读出来是
        /// `false`，照旧当请求失败画。旧版本读到它会忽略。
        #[serde(default, skip_serializing_if = "is_false")]
        stopped_by_loop: bool,
    },
    Tool {
        id: String,
        name: String,
        #[serde(default)]
        arguments: String,
        #[serde(default)]
        content: String,
        /// Filesystem paths for tool images (never base64 in JSONL).
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        image_paths: Vec<String>,
        /// 新记录总写（true / false）；缺失 = 旧会话，读回时按
        /// `tool_output_looks_failed` 推断。只在 true 时写会让工具明确的 false
        /// 在读回时被兜底规则改掉。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        is_error: Option<bool>,
    },
    /// 一轮结束。`status` 是 completed / cancelled / failed，认不得的值读成
    /// completed；`error` 只在 failed 时写。更早的会话没有这一行，旧版本读到
    /// 它会整行跳过。
    TurnEnd {
        status: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct WireToolCall {
    id: String,
    name: String,
    #[serde(default)]
    arguments: String,
}

pub fn new_id() -> String {
    uuid::Uuid::now_v7().simple().to_string()
}

/// Grok `encode_cwd_dirname`: one path segment, reversible enough via `meta.cwd`.
/// 规则在 [`dock_base::config::cwd_dirname`]（内置 MCP App 按项目存数据也用它）。
pub fn encode_cwd_dirname(cwd: &Path) -> String {
    dock_base::config::cwd_dirname(cwd)
}

pub fn sessions_cwd_dir(cwd: &Path) -> PathBuf {
    dock_home().join("sessions").join(encode_cwd_dirname(cwd))
}

pub fn save(item: &ArchivedSession, cwd: &Path) -> std::io::Result<()> {
    if item.id.trim().is_empty() || item.events.is_empty() {
        return Ok(());
    }
    let dir = sessions_cwd_dir(cwd).join(&item.id);
    fs::create_dir_all(&dir)?;
    let updated = item.times.last().copied().unwrap_or_else(SystemTime::now);
    let meta = MetaFile {
        id: item.id.clone(),
        title: item.title.clone(),
        cwd: cwd.to_string_lossy().into_owned(),
        updated_unix: unix(updated),
        preset_id: item.preset_id.clone(),
        model: item.sampling.as_ref().map(|s| s.model.clone()),
        effort: item.sampling.as_ref().map(|s| s.effort.clone()),
        sandbox: item.place.as_ref().map(|p| p.space.clone()),
        workdir: item
            .place
            .as_ref()
            .map(|p| p.cwd.to_string_lossy().into_owned()),
        sandbox_enabled: item.sandbox_enabled,
        lineage: item.lineage.clone(),
    };
    atomic_write(
        &dir.join(META),
        serde_json::to_vec_pretty(&meta).unwrap_or_default(),
    )?;
    write_history(&dir, &item.events, &item.times)?;
    save_compact(&dir, item);
    crate::session::search::index_session(&crate::session::search::SessionDoc::from_session(
        &item.id,
        cwd,
        &item.title,
        unix(updated),
        &item.events,
    ));
    Ok(())
}

fn write_history(dir: &Path, events: &[LogEvent], times: &[SystemTime]) -> std::io::Result<()> {
    let mut body = String::new();
    let now = SystemTime::now();
    for (i, event) in events.iter().enumerate() {
        let ts = unix(times.get(i).copied().unwrap_or(now));
        if let Some(wire) = to_wire(event) {
            let line = HistoryLine { ts, event: wire };
            if let Ok(json) = serde_json::to_string(&line) {
                body.push_str(&json);
                body.push('\n');
            }
        }
    }
    atomic_write(&dir.join(HISTORY), body.into_bytes())
}

fn read_history(dir: &Path) -> (Vec<LogEvent>, Vec<SystemTime>) {
    let history = fs::read_to_string(dir.join(HISTORY)).unwrap_or_default();
    let mut events = Vec::new();
    let mut times = Vec::new();
    for line in history.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let Ok(row) = serde_json::from_str::<HistoryLine>(line) else {
            continue;
        };
        events.push(from_wire(row.event));
        times.push(from_unix(row.ts));
    }
    (events, times)
}

// ---------------------------------------------------------------------------
// 子代理：父会话目录下 `subagents/<agent-id>/`
// ---------------------------------------------------------------------------

/// 子代理目录里的抬头。状态取值同网关 `subagent/*`：running / idle / completed /
/// failed / cancelled；写的是**最后一次变化时**的状态——进程中途没了，盘上可能还是
/// running，读的人要自己判断它还活不活着。
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SubagentMeta {
    pub id: String,
    pub description: String,
    pub subagent_type: String,
    /// 派出它的那次 `task` 调用；workflow 派的没有。
    pub tool_call_id: Option<String>,
    /// workflow 派的（不是父会话的 `task`）。
    pub workflow: bool,
    pub status: String,
    pub started_ms: u64,
    /// 停下（空闲或结束）的时刻；在跑时没有。
    pub settled_ms: Option<u64>,
    pub tool_calls: u64,
    /// 最后的回报（截短）。
    pub output: String,
    /// `task` 的 `team`：同组的兄弟之间能直接互发。复活时接上。旧文件没有这一项。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub team: Option<String>,
    /// 来源（docs/SUBAGENT-FORK.md 第 4 节）：从哪个会话的哪一刻、怎么派出来的。旧文件没有。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lineage: Option<crate::session::lineage::Lineage>,
    /// 归谁管：派它的会话 id。升格成独立会话后没有。旧文件没有。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner: Option<String>,
    /// 回流：每次把结果交回父会话。旧文件没有。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub merges: Vec<crate::session::lineage::Merge>,
    /// 升格成了哪个独立会话（会话 id）。升格之后 `owner` 没有了。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub promoted_to: Option<String>,
}

/// `chat_history.jsonl` 的位置（不想自己拼文件名的调用方用）。
pub fn history_path(session_dir: &Path) -> PathBuf {
    session_dir.join(HISTORY)
}

/// 记忆笔记里记的来源会话（[`crate::session::log::Sessions::transcript_ref`] 的写法）的
/// `chat_history.jsonl`：各工作目录下找 `<ref>/chat_history.jsonl`。只认普通路径段
/// （`..`、绝对路径不认）；找不到（会话删了、在别的机器上记的）是 `None`。
pub fn find_transcript(reference: &str) -> Option<PathBuf> {
    let reference = reference.trim();
    let rel = Path::new(reference);
    let plain = rel
        .components()
        .all(|c| matches!(c, std::path::Component::Normal(_)));
    if reference.is_empty() || !plain {
        return None;
    }
    fs::read_dir(dock_home().join("sessions"))
        .ok()?
        .flatten()
        .map(|e| history_path(&e.path().join(rel)))
        .find(|p| p.is_file())
}

/// 记忆笔记里记的来源会话（[`find_transcript`] 的写法）是哪个会话：`(会话, 子代理 id)`。
/// 子代理的写法是 `<会话 id>/subagents/<agent id>`，回的是它所在的那个会话。会话目录不在了
/// （删了、在别的机器上记的）、写法不对是 `None`。
pub fn find_session(reference: &str) -> Option<(RosterEntry, Option<String>)> {
    let transcript = find_transcript(reference)?;
    let mut parts = reference.trim().split('/');
    let id = parts.next()?;
    let agent = match (parts.next(), parts.next(), parts.next()) {
        (None, ..) => None,
        (Some(SUBAGENTS), Some(agent), None) => Some(agent.to_string()),
        _ => return None,
    };
    // 日志在 `<cwd 目录>/<会话 id>/[subagents/<agent>/]chat_history.jsonl`：往上找到会话那一层。
    let dir = transcript
        .ancestors()
        .find(|d| d.file_name().is_some_and(|n| n == id))?;
    Some((roster_entry(dir)?, agent))
}

/// `<会话目录>/subagents/<agent-id>/`。
pub fn subagent_dir(session_dir: &Path, agent_id: &str) -> PathBuf {
    session_dir.join(SUBAGENTS).join(agent_id)
}

/// 子代理对话：只写 `chat_history.jsonl`（+ 压缩前缀），不写会话抬头、不进搜索索引。
pub fn save_child(
    dir: &Path,
    events: &[LogEvent],
    times: &[SystemTime],
    compact_prefix: Option<Vec<LogEvent>>,
    compact_from: usize,
) -> std::io::Result<()> {
    fs::create_dir_all(dir)?;
    write_history(dir, events, times)?;
    let item = ArchivedSession {
        id: String::new(),
        title: String::new(),
        events: Vec::new(),
        times: Vec::new(),
        compact_prefix,
        compact_from,
        preset_id: None,
        sampling: None,
        place: None,
        sandbox_enabled: None,
        lineage: None,
    };
    save_compact(dir, &item);
    Ok(())
}

pub fn save_subagent_meta(dir: &Path, meta: &SubagentMeta) -> std::io::Result<()> {
    fs::create_dir_all(dir)?;
    atomic_write(
        &dir.join(SUBAGENT_META),
        serde_json::to_vec_pretty(meta).unwrap_or_default(),
    )
}

/// 一个会话落过盘的子代理，先启动的在前。抬头坏了的跳过。
pub fn load_subagents(session_dir: &Path) -> Vec<SubagentMeta> {
    let Ok(entries) = fs::read_dir(session_dir.join(SUBAGENTS)) else {
        return Vec::new();
    };
    let mut out: Vec<SubagentMeta> = entries
        .flatten()
        .filter_map(|e| {
            let raw = fs::read_to_string(e.path().join(SUBAGENT_META)).ok()?;
            serde_json::from_str::<SubagentMeta>(&raw)
                .ok()
                .filter(|m| !m.id.is_empty())
        })
        .collect();
    out.sort_by(|a, b| {
        a.started_ms
            .cmp(&b.started_ms)
            .then_with(|| a.id.cmp(&b.id))
    });
    out
}

/// 一个会话落过盘的子代理有几个（名册用，只数目录不读文件）。
pub fn count_subagents(session_dir: &Path) -> usize {
    fs::read_dir(session_dir.join(SUBAGENTS))
        .map(|it| {
            it.flatten()
                .filter(|e| e.path().join(SUBAGENT_META).is_file())
                .count()
        })
        .unwrap_or(0)
}

/// 一个子代理落盘的对话（事件 + 时间）。没有这个子代理返回 `None`。
pub fn load_subagent(
    session_dir: &Path,
    agent_id: &str,
) -> Option<(SubagentMeta, Vec<LogEvent>, Vec<SystemTime>)> {
    if agent_id.is_empty() || agent_id.contains(['/', '\\']) || agent_id.starts_with('.') {
        return None;
    }
    let dir = subagent_dir(session_dir, agent_id);
    let meta: SubagentMeta =
        serde_json::from_str(&fs::read_to_string(dir.join(SUBAGENT_META)).ok()?).ok()?;
    let (events, times) = read_history(&dir);
    Some((meta, events, times))
}

pub fn save_title(id: &str, title: &str, cwd: &Path) -> std::io::Result<()> {
    let path = sessions_cwd_dir(cwd).join(id).join(META);
    let mut meta = match fs::read_to_string(&path) {
        Ok(raw) => serde_json::from_str::<MetaFile>(&raw).unwrap_or(MetaFile {
            id: id.into(),
            title: String::new(),
            cwd: cwd.to_string_lossy().into_owned(),
            updated_unix: unix(SystemTime::now()),
            preset_id: None,
            model: None,
            effort: None,
            sandbox: None,
            workdir: None,
            sandbox_enabled: None,
            lineage: None,
        }),
        Err(_) => MetaFile {
            id: id.into(),
            title: String::new(),
            cwd: cwd.to_string_lossy().into_owned(),
            updated_unix: unix(SystemTime::now()),
            preset_id: None,
            model: None,
            effort: None,
            sandbox: None,
            workdir: None,
            sandbox_enabled: None,
            lineage: None,
        },
    };
    meta.title = title.into();
    meta.updated_unix = unix(SystemTime::now());
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    atomic_write(&path, serde_json::to_vec_pretty(&meta).unwrap_or_default())
}

pub fn remove(id: &str, cwd: &Path) -> std::io::Result<()> {
    let dir = sessions_cwd_dir(cwd).join(id);
    settle_isolated_tree(&dir);
    if dir.is_dir() {
        fs::remove_dir_all(dir)?;
    }
    crate::session::search::evict_session(id);
    Ok(())
}

/// 分出来时隔离了工作树的会话（来源里记着基线）删掉时，工作树跟着收：没改动、或改动已经合回
/// 原工作区就删；还有没合的改动留着（分支在），免得删会话把活丢了。docs/SUBAGENT-FORK.md 7.4。
fn settle_isolated_tree(dir: &Path) {
    let Some(meta) = fs::read_to_string(dir.join("meta.json"))
        .ok()
        .and_then(|raw| serde_json::from_str::<MetaFile>(&raw).ok())
    else {
        return;
    };
    let (Some(space), Some(base)) = (meta.sandbox, meta.lineage.and_then(|l| l.base)) else {
        return;
    };
    if space.branch().is_none() || !space.root.exists() {
        return;
    }
    let iso = dock_sandbox::space::Isolated { space, base };
    match dock_sandbox::space::settle_isolated(&iso) {
        Ok(s) if !s.removed => tracing::info!(
            target: "dock::session", branch = %s.branch,
            "会话删了，它的工作树还有没合回去的改动，留着"
        ),
        Ok(_) => {}
        Err(e) => tracing::warn!(target: "dock::session", "会话工作树收尾失败：{e}"),
    }
}

pub fn load_cwd(cwd: &Path) -> Vec<ArchivedSession> {
    let root = sessions_cwd_dir(cwd);
    let Ok(entries) = fs::read_dir(&root) else {
        return Vec::new();
    };
    let mut rows: Vec<(u64, ArchivedSession)> = entries
        .flatten()
        .filter_map(|e| {
            let path = e.path();
            if !path.is_dir() {
                return None;
            }
            load_one(&path)
        })
        .collect();
    rows.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.id.cmp(&a.1.id)));
    rows.into_iter().map(|(_, s)| s).collect()
}

/// 一条会话名册项：**不解析整份 transcript**。
///
/// [`load_cwd`] 走 [`load_one`]，那条路把 `chat_history.jsonl` 整份读出来再逐行
/// 反序列化——用来恢复一个会话没问题，用来列全机器上的几十上百个会话就不行了。
/// 名册只要抬头，所以只读 `meta.json` 加 jsonl 的**尾部一小段**。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RosterEntry {
    pub id: String,
    pub title: String,
    /// 会话的工作目录。**只能从 `meta.json` 读**，不能从目录名反解——
    /// [`encode_cwd_dirname`] 把 `/` `\` `:` 和所有非字母数字都压成 `-`，再折叠
    /// 连续的 `-`，是有损的。
    pub cwd: PathBuf,
    pub updated: SystemTime,
    /// 末条事件的一行摘要，读不出来就是空串。
    pub summary: String,
    /// 落盘时生效的 Agent 预设（`meta.json` 的 `preset_id`）；老会话没有。
    pub preset_id: Option<String>,
    /// 从哪分出来的（`meta.json` 的 `lineage`）；根会话、老会话没有。
    pub lineage: Option<crate::session::lineage::Lineage>,
}

/// 只在 jsonl 尾部读这么多字节找最后一行。一条 `chat_history.jsonl` 可以有几
/// MB（长会话 + 工具输出），名册为了一行摘要没必要整份读进来。
const TAIL_SCAN_BYTES: u64 = 64 * 1024;

/// 扫 `$DOCK_HOME/sessions/*/*/`，按更新时间新到旧。
///
/// 跨 cwd：`load_cwd` 只看当前工作目录那一个子目录，名册要看全部。失败的条目
/// 直接跳过（fail-open，和这个模块其余部分一致）。
pub fn load_roster() -> Vec<RosterEntry> {
    let root = dock_home().join("sessions");
    let Ok(cwd_dirs) = fs::read_dir(&root) else {
        return Vec::new();
    };
    let mut rows: Vec<RosterEntry> = Vec::new();
    for cwd_dir in cwd_dirs.flatten() {
        let path = cwd_dir.path();
        if !path.is_dir() {
            continue;
        }
        let Ok(sessions) = fs::read_dir(&path) else {
            continue;
        };
        rows.extend(
            sessions
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.is_dir())
                .filter_map(|p| roster_entry(&p)),
        );
    }
    rows.sort_by(|a, b| b.updated.cmp(&a.updated).then_with(|| b.id.cmp(&a.id)));
    rows
}

fn roster_entry(dir: &Path) -> Option<RosterEntry> {
    let dir_id = dir.file_name()?.to_string_lossy().into_owned();
    if dir_id.starts_with('.') {
        return None;
    }
    let history = dir.join(HISTORY);
    // 没有 transcript 的目录不算一个会话——`save` 对空 `events` 直接返回，所以
    // 这种目录只会是写了一半或被手动动过的残留。
    if !history.is_file() {
        return None;
    }
    let meta: Option<MetaFile> = fs::read_to_string(dir.join(META))
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok());
    let last = last_history_line(&history);
    let updated = meta
        .as_ref()
        .map(|m| m.updated_unix)
        .filter(|n| *n > 0)
        .or_else(|| last.as_ref().map(|l| l.ts))
        .map(from_unix)
        .unwrap_or(UNIX_EPOCH);
    let title = meta
        .as_ref()
        .map(|m| m.title.clone())
        .filter(|t| !t.trim().is_empty())
        // 新规则下不变的标题（绝大多数）不用读 transcript。
        .map(|t| match title_from_text(&t) {
            Some(clean) if clean == t => t,
            _ => upgrade_legacy_title(t, first_user_text_on_disk(&history).as_deref()),
        })
        .unwrap_or_else(|| dir_id.clone());
    let cwd = meta
        .as_ref()
        .map(|m| PathBuf::from(&m.cwd))
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_default();
    Some(RosterEntry {
        id: meta
            .as_ref()
            .map(|m| m.id.clone())
            .filter(|s| !s.is_empty())
            .unwrap_or(dir_id),
        title,
        cwd,
        updated,
        summary: last.map(|l| wire_summary(&l.event)).unwrap_or_default(),
        lineage: meta.as_ref().and_then(|m| m.lineage.clone()),
        preset_id: meta.and_then(|m| m.preset_id),
    })
}

/// 最后一条能解出来、有内容的 `HistoryLine`（跳过 `turn-end`：名册要的是
/// 对话本身的末条）。只读文件尾部 [`TAIL_SCAN_BYTES`]。
fn last_history_line(path: &Path) -> Option<HistoryLine> {
    use std::io::{Read, Seek, SeekFrom};

    let mut file = fs::File::open(path).ok()?;
    let len = file.metadata().ok()?.len();
    let from = len.saturating_sub(TAIL_SCAN_BYTES);
    file.seek(SeekFrom::Start(from)).ok()?;
    let mut buf = Vec::new();
    file.read_to_end(&mut buf).ok()?;
    let text = String::from_utf8_lossy(&buf);
    // 从尾部截进来时第一行多半是被切断的半行，所以从后往前找第一条解得开的。
    text.lines()
        .rev()
        .filter(|l| !l.trim().is_empty())
        .filter_map(|l| serde_json::from_str::<HistoryLine>(l).ok())
        .find(|l| !matches!(l.event, WireEvent::TurnEnd { .. }))
}

/// 末条事件压成一行给名册用。
fn wire_summary(event: &WireEvent) -> String {
    let raw = match event {
        WireEvent::User { text, .. } | WireEvent::Prompt { text } => text.as_str(),
        WireEvent::Notice { title, .. } => title.as_str(),
        WireEvent::SystemReminder { .. } | WireEvent::PreStep | WireEvent::TurnEnd { .. } => "",
        WireEvent::Llm {
            text, tool_calls, ..
        } => {
            if !text.trim().is_empty() {
                text.as_str()
            } else {
                return tool_calls
                    .first()
                    .map(|c| c.name.clone())
                    .unwrap_or_default();
            }
        }
        WireEvent::Tool { name, .. } => name.as_str(),
    };
    let one_line: String = raw
        .trim()
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    one_line.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// 按 id 读**一个**会话的完整 transcript。
///
/// [`load_cwd`] 会把同一个 cwd 下的每个会话都整份解出来——面板 peek 只要选中的
/// 那一个，用它等于为了一条读几十条。
pub fn load_session(id: &str, cwd: &Path) -> Option<ArchivedSession> {
    let dir = sessions_cwd_dir(cwd).join(id);
    if !dir.is_dir() {
        return None;
    }
    load_one(&dir).map(|(_, session)| session)
}

fn load_one(dir: &Path) -> Option<(u64, ArchivedSession)> {
    let id = dir.file_name()?.to_string_lossy().into_owned();
    if id.starts_with('.') {
        return None;
    }
    let meta_raw = fs::read_to_string(dir.join(META)).ok();
    let meta: Option<MetaFile> = meta_raw
        .as_deref()
        .and_then(|s| serde_json::from_str(s).ok());
    let (events, times) = read_history(dir);
    if events.is_empty() {
        return None;
    }
    let (compact_prefix, compact_from) = load_compact(dir, events.len());
    let title = meta
        .as_ref()
        .map(|m| m.title.clone())
        .filter(|t| !t.trim().is_empty())
        .map(|t| upgrade_legacy_title(t, first_user_text(&events)))
        .or_else(|| first_user_title(&events))
        .unwrap_or_else(|| id.clone());
    let updated = meta
        .as_ref()
        .map(|m| m.updated_unix)
        .filter(|n| *n > 0)
        .unwrap_or_else(|| times.last().map(|t| unix(*t)).unwrap_or(0));
    Some((
        updated,
        ArchivedSession {
            id: meta
                .as_ref()
                .map(|m| m.id.clone())
                .filter(|s| !s.is_empty())
                .unwrap_or(id),
            title,
            events,
            times,
            compact_prefix,
            compact_from,
            preset_id: meta.as_ref().and_then(|m| m.preset_id.clone()),
            sampling: meta.as_ref().and_then(MetaFile::sampling),
            place: meta.as_ref().and_then(MetaFile::place),
            sandbox_enabled: meta.as_ref().and_then(|m| m.sandbox_enabled),
            lineage: meta.as_ref().and_then(|m| m.lineage.clone()),
        },
    ))
}

fn save_compact(dir: &Path, item: &ArchivedSession) {
    let path = dir.join(COMPACT);
    match &item.compact_prefix {
        Some(prefix) if !prefix.is_empty() => {
            let file = CompactFile {
                from: item.compact_from,
                prefix: prefix.iter().filter_map(to_wire).collect(),
            };
            if let Ok(bytes) = serde_json::to_vec_pretty(&file) {
                let _ = atomic_write(&path, bytes);
            }
        }
        _ => {
            let _ = fs::remove_file(path);
        }
    }
}

fn load_compact(dir: &Path, event_len: usize) -> (Option<Vec<LogEvent>>, usize) {
    let Ok(raw) = fs::read_to_string(dir.join(COMPACT)) else {
        return (None, 0);
    };
    let Ok(file) = serde_json::from_str::<CompactFile>(&raw) else {
        return (None, 0);
    };
    if file.prefix.is_empty() {
        return (None, 0);
    }
    let prefix: Vec<LogEvent> = file.prefix.into_iter().map(from_wire).collect();
    (Some(prefix), file.from.min(event_len))
}

/// 没改过名的会话标题：第一条用户消息的第一行有字的内容，最多 40 字。
/// 落盘、TUI 分页、网关 `live` 页共用这一条规则。
///
/// 一条消息去掉记号后没有字（只有空白、代码栅栏、分隔线）就看下一条；
/// 所有用户消息都是这样、或者还没有用户消息时返回 `None`，调用方自己兜底。
pub fn first_user_title(events: &[LogEvent]) -> Option<String> {
    events.iter().find_map(|e| match e {
        LogEvent::User(text) => title_from_text(text),
        _ => None,
    })
}

/// 旧版本自动起的标题是第一条非空用户消息的前 40 个字（含 Markdown 记号和换行），
/// 落进了 meta.json。和它一字不差就按新规则重算；对不上说明用户改过名，原样保留。
fn upgrade_legacy_title(saved: String, first_user: Option<&str>) -> String {
    let Some(text) = first_user else {
        return saved;
    };
    let legacy: String = text.trim().chars().take(40).collect();
    if legacy != saved {
        return saved;
    }
    title_from_text(text).unwrap_or(saved)
}

/// 旧规则取标题的那条消息：第一条去掉空白后非空的用户消息。
fn first_user_text(events: &[LogEvent]) -> Option<&str> {
    events.iter().find_map(|e| match e {
        LogEvent::User(text) if !text.trim().is_empty() => Some(text.as_str()),
        _ => None,
    })
}

/// 同 [`first_user_text`]，直接从 transcript 文件读：会话列表不整份解析历史，
/// 只在标题可能是旧规则起的时候才来读，读到第一条就停。
fn first_user_text_on_disk(history: &Path) -> Option<String> {
    let file = fs::File::open(history).ok()?;
    std::io::BufRead::lines(std::io::BufReader::new(file))
        .take(200)
        .map_while(Result::ok)
        .find_map(
            |line| match serde_json::from_str::<HistoryLine>(line.trim()).ok()?.event {
                WireEvent::User { text, .. } if !text.trim().is_empty() => Some(text),
                _ => None,
            },
        )
}

/// 消息常是 Markdown：标题、引用、列表记号、分隔线、代码围栏、成对的加粗、
/// 行内代码记号不进标题。
pub(crate) fn title_from_text(text: &str) -> Option<String> {
    text.lines().find_map(|line| {
        let mut t = line.trim();
        if t.starts_with("```") || t.starts_with("~~~") || is_thematic_break(t) {
            return None;
        }
        loop {
            let before = t;
            if let Some(rest) = t.strip_prefix('>') {
                t = rest.trim_start();
            }
            let hashes = t.len() - t.trim_start_matches('#').len();
            if (1..=6).contains(&hashes) {
                let rest = &t[hashes..];
                if rest.is_empty() || rest.starts_with([' ', '\t']) {
                    t = rest.trim_start();
                }
            }
            for marker in ["- ", "* ", "+ "] {
                if let Some(rest) = t.strip_prefix(marker) {
                    t = rest.trim_start();
                }
            }
            // 有序列表最多认三位数：「2026. 年度复盘」是年份不是列表。
            let digits = t.len() - t.trim_start_matches(|c: char| c.is_ascii_digit()).len();
            if (1..=3).contains(&digits) {
                if let Some(rest) = t[digits..]
                    .strip_prefix(". ")
                    .or_else(|| t[digits..].strip_prefix(") "))
                {
                    t = rest.trim_start();
                }
            }
            for task in ["[ ] ", "[x] ", "[X] "] {
                if let Some(rest) = t.strip_prefix(task) {
                    t = rest.trim_start();
                }
            }
            if t == before {
                break;
            }
        }
        // `__` 不剥：`__init__.py` 这种名字比下划线加粗常见得多。
        let t = strip_bold_pairs(t).replace('`', "");
        let t = t.trim();
        (!t.is_empty()).then(|| t.chars().take(40).collect())
    })
}

/// `---` / `***` / `___`（可带空格）这种分隔线。
fn is_thematic_break(line: &str) -> bool {
    let marks: Vec<char> = line.chars().filter(|c| !c.is_whitespace()).collect();
    marks.len() >= 3 && ['-', '*', '_'].contains(&marks[0]) && marks.iter().all(|c| *c == marks[0])
}

/// 只剥成对、贴着字的 `**…**`；落单的（`src/**/*.rs`）不动。
fn strip_bold_pairs(s: &str) -> String {
    let mut out = String::new();
    let mut rest = s;
    while let Some(open) = rest.find("**") {
        let after = &rest[open + 2..];
        match after.find("**") {
            Some(close)
                if close > 0
                    && !after.starts_with(char::is_whitespace)
                    && !after[..close].ends_with(char::is_whitespace) =>
            {
                out.push_str(&rest[..open]);
                out.push_str(&after[..close]);
                rest = &after[close + 2..];
            }
            _ => {
                out.push_str(&rest[..open + 2]);
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

fn tool_image_blob_dir() -> PathBuf {
    dock_home().join("tool-images")
}

/// Write in-memory tool images to `$DOCK_HOME/tool-images/<call>-N.ext` and
/// return those paths for the JSONL wire. Skips when empty.
fn persist_tool_images(call_id: &str, images: &[dock_base::types::UserImage]) -> Vec<String> {
    if images.is_empty() {
        return Vec::new();
    }
    let dir = tool_image_blob_dir();
    let _ = fs::create_dir_all(&dir);
    let safe: String = call_id
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let mut paths = Vec::with_capacity(images.len());
    for (i, img) in images.iter().enumerate() {
        let ext = match img.mime.as_str() {
            "image/jpeg" => "jpg",
            "image/gif" => "gif",
            "image/webp" => "webp",
            _ => "png",
        };
        let path = dir.join(format!("{safe}-{i}.{ext}"));
        if fs::write(&path, img.data.as_ref()).is_ok() {
            paths.push(path.display().to_string());
        }
    }
    paths
}

/// Only reload images whose paths resolve under `$DOCK_HOME/tool-images/`.
/// Out-of-bounds / missing paths are skipped (fail-open).
fn load_tool_images(paths: &[String]) -> Vec<dock_base::types::UserImage> {
    let root = tool_image_blob_dir();
    let root_canon = root.canonicalize().unwrap_or(root);
    paths
        .iter()
        .filter_map(|p| {
            let path = Path::new(p);
            let canon = path.canonicalize().ok()?;
            if !canon.starts_with(&root_canon) {
                return None;
            }
            crate::tools::tool_images::user_image_from_path(&canon)
        })
        .collect()
}

fn to_wire(event: &LogEvent) -> Option<WireEvent> {
    Some(match event {
        LogEvent::User(msg) => WireEvent::User {
            text: msg.text.clone(),
            // 像素落进 blob 库，日志里只留摘要：同样的字节只存一份。
            images: msg
                .images
                .iter()
                .filter_map(crate::session::attachments::store)
                .collect(),
        },
        LogEvent::PreStep => WireEvent::PreStep,
        LogEvent::Prompt(text) => WireEvent::Prompt { text: text.clone() },
        LogEvent::SystemReminder(text) => WireEvent::SystemReminder { text: text.clone() },
        LogEvent::Notice { kind, title, body } => WireEvent::Notice {
            notice_kind: kind.as_str().to_string(),
            title: title.clone(),
            body: body.clone(),
        },
        LogEvent::LlmStream(out) => WireEvent::Llm {
            text: out.text.clone(),
            // 只落展示摘要：旧路径会把 `AQEA…</signature>\n摘要` 写进 reasoning；
            // 签名回放靠 thinking_blocks，不依赖 reasoning 里的标签。
            reasoning: out.display_reasoning(),
            reasoning_ms: out.reasoning_ms,
            reasoning_items: out.reasoning_items.clone(),
            thinking_blocks: out.thinking_blocks.clone(),
            error: out.error.clone(),
            stopped_by_loop: out.stopped_by_loop,
            tool_calls: out
                .tool_calls
                .iter()
                .map(|c| WireToolCall {
                    id: c.id.clone(),
                    name: c.name.clone(),
                    arguments: c.arguments.clone(),
                })
                .collect(),
        },
        LogEvent::ToolExecute {
            id,
            name,
            arguments,
            content,
            images,
            is_error,
        } => WireEvent::Tool {
            id: id.clone(),
            name: name.clone(),
            arguments: arguments.clone(),
            content: content.clone(),
            image_paths: persist_tool_images(id, images),
            is_error: Some(*is_error),
        },
        LogEvent::TurnEnd(status) => WireEvent::TurnEnd {
            status: status.as_str().to_string(),
            error: match status {
                TurnEndStatus::Failed(error) => Some(error.clone()),
                _ => None,
            },
        },
    })
}

fn from_wire(event: WireEvent) -> LogEvent {
    match event {
        WireEvent::User { text, images } => LogEvent::User(dock_base::types::UserMessage {
            text,
            // 只留引用（懒加载）：启动时读整个 cwd 的归档不读图、不算哈希。
            // 恢复成活会话 / 取图时再按摘要读（`attachments::hydrate`）。
            images: images
                .iter()
                .filter_map(crate::session::attachments::placeholder)
                .collect(),
        }),
        WireEvent::PreStep => LogEvent::PreStep,
        WireEvent::Prompt { text } => LogEvent::Prompt(text),
        WireEvent::SystemReminder { text } => LogEvent::SystemReminder(text),
        WireEvent::Notice {
            notice_kind,
            title,
            body,
        } => LogEvent::Notice {
            kind: dock_base::types::NoticeKind::from_str_lenient(&notice_kind),
            title,
            body,
        },
        WireEvent::Llm {
            text,
            reasoning,
            reasoning_ms,
            tool_calls,
            reasoning_items,
            thinking_blocks,
            error,
            stopped_by_loop,
        } => LogEvent::LlmStream(LlmOutput {
            text,
            reasoning,
            reasoning_ms,
            reasoning_items,
            thinking_blocks,
            error,
            stopped_by_loop,
            tool_calls: tool_calls
                .into_iter()
                .map(|c| ToolCall {
                    id: c.id,
                    name: c.name,
                    arguments: c.arguments,
                })
                .collect(),
            ..LlmOutput::default()
        }),
        WireEvent::Tool {
            id,
            name,
            arguments,
            content,
            image_paths,
            is_error,
        } => LogEvent::ToolExecute {
            id,
            name,
            arguments,
            is_error: is_error
                .unwrap_or_else(|| dock_base::types::tool_output_looks_failed(&content)),
            content,
            images: load_tool_images(&image_paths),
        },
        WireEvent::TurnEnd { status, error } => LogEvent::TurnEnd(match status.as_str() {
            "cancelled" => TurnEndStatus::Cancelled,
            "failed" => TurnEndStatus::Failed(error.unwrap_or_default()),
            _ => TurnEndStatus::Completed,
        }),
    }
}

fn unix(t: SystemTime) -> u64 {
    t.duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn from_unix(secs: u64) -> SystemTime {
    UNIX_EPOCH + std::time::Duration::from_secs(secs)
}

fn atomic_write(path: &Path, bytes: impl AsRef<[u8]>) -> std::io::Result<()> {
    let tmp = path.with_extension("tmp");
    fs::write(&tmp, bytes)?;
    fs::rename(tmp, path)
}

/// 这份记录里有没有「对话」：用户消息、模型输出、工具结果、通知卡。只有后台
/// 记账（开场提醒、提示词组装、轮次结束）的会话不落盘——比如刚开页就收到
/// 「MCP 已连接」，没人说过话，写下来只会在会话列表里多一个空会话。
pub fn has_conversation(events: &[LogEvent]) -> bool {
    events.iter().any(|e| match e {
        LogEvent::User(_) | LogEvent::ToolExecute { .. } | LogEvent::Notice { .. } => true,
        LogEvent::LlmStream(out) => !out.text.is_empty() || !out.tool_calls.is_empty(),
        LogEvent::PreStep
        | LogEvent::Prompt(_)
        | LogEvent::SystemReminder(_)
        | LogEvent::TurnEnd(_) => false,
    })
}

pub fn empty_llm_placeholder(events: &[LogEvent]) -> bool {
    matches!(
        events.last(),
        Some(LogEvent::LlmStream(out))
            if out.text.is_empty() && out.reasoning.is_empty() && out.tool_calls.is_empty()
    )
}

fn is_false(b: &bool) -> bool {
    !*b
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::log::ArchivedSession;
    use dock_base::types::LogEvent;

    /// 记忆笔记里的会话引用来自 frontmatter（谁都能写）：只认普通路径段，`..`、绝对路径、
    /// `.` 都不认，读不到 `sessions/` 外面去；主会话和子代理的写法都找得到。
    /// 来源会话的写法找回会话本身（标题、id）；子代理的写法回它所在的会话和 agent id。
    #[test]
    fn find_session_resolves_main_and_subagent_refs() {
        let _home = dock_base::test_env::scoped().home();
        let main = dock_home().join("sessions").join("proj").join("abc");
        let child = main.join(SUBAGENTS).join("agent-1");
        for dir in [&main, &child] {
            fs::create_dir_all(dir).unwrap();
            fs::write(history_path(dir), "{}\n").unwrap();
        }
        fs::write(
            main.join(META),
            r#"{"id":"abc","title":"登录排查","cwd":"/tmp/p","updated_unix":1}"#,
        )
        .unwrap();
        let (entry, agent) = find_session("abc").unwrap();
        assert_eq!(
            (entry.id.as_str(), entry.title.as_str(), agent),
            ("abc", "登录排查", None)
        );
        let (entry, agent) = find_session("abc/subagents/agent-1").unwrap();
        assert_eq!(entry.id, "abc");
        assert_eq!(agent.as_deref(), Some("agent-1"));
        assert!(find_session("gone").is_none());
        assert!(find_session("abc/elsewhere/x").is_none());
        assert!(find_session("../abc").is_none());
    }

    #[test]
    fn find_transcript_stays_under_the_sessions_dir() {
        let _home = dock_base::test_env::scoped().home();
        let sessions = dock_home().join("sessions");
        let main = sessions.join("proj").join("abc");
        let child = main.join(SUBAGENTS).join("agent-1");
        for dir in [&main, &child] {
            fs::create_dir_all(dir).unwrap();
            fs::write(history_path(dir), "{}\n").unwrap();
        }
        // sessions/ 旁边放一份，看 `..` 能不能摸过去。
        let outside = dock_home().join("leak");
        fs::create_dir_all(&outside).unwrap();
        fs::write(history_path(&outside), "{}\n").unwrap();

        assert_eq!(find_transcript("abc"), Some(history_path(&main)));
        assert_eq!(
            find_transcript("abc/subagents/agent-1"),
            Some(history_path(&child))
        );
        for bad in [
            "../leak",
            "abc/../../leak",
            "./abc",
            "",
            "  ",
            &outside.display().to_string(),
            &main.display().to_string(),
        ] {
            assert_eq!(find_transcript(bad), None, "{bad:?} 不该认");
        }
    }

    #[test]
    fn subagent_transcripts_round_trip_under_the_session_dir() {
        let dir = tempfile::tempdir().unwrap();
        let session = dir.path().join("sess");
        let a = subagent_dir(&session, "agent-a");
        let b = subagent_dir(&session, "agent-b");
        let events = vec![LogEvent::User("看一眼 store".into())];
        save_child(&a, &events, &[SystemTime::now()], None, 0).unwrap();
        let meta = |id: &str, started: u64| SubagentMeta {
            id: id.into(),
            description: "看一眼".into(),
            subagent_type: "explore".into(),
            tool_call_id: Some("call-1".into()),
            status: "idle".into(),
            started_ms: started,
            ..SubagentMeta::default()
        };
        save_subagent_meta(&a, &meta("agent-a", 20)).unwrap();
        save_subagent_meta(&b, &meta("agent-b", 10)).unwrap();
        // 只有对话、没有抬头的目录不算。
        std::fs::create_dir_all(subagent_dir(&session, "half")).unwrap();

        let listed = load_subagents(&session);
        assert_eq!(
            listed.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
            ["agent-b", "agent-a"],
            "先启动的在前"
        );
        assert_eq!(count_subagents(&session), 2);
        let (m, back, times) = load_subagent(&session, "agent-a").unwrap();
        assert_eq!(m, meta("agent-a", 20));
        assert_eq!(back.len(), 1);
        assert_eq!(times.len(), 1);
        assert!(matches!(&back[0], LogEvent::User(t) if t == "看一眼 store"));
        // 组名随抬头落盘、读得回来；没分组的不写这一项（旧文件读出来是 `None`）。
        let grouped = SubagentMeta {
            team: Some("review".into()),
            ..meta("agent-a", 20)
        };
        save_subagent_meta(&a, &grouped).unwrap();
        assert_eq!(load_subagent(&session, "agent-a").unwrap().0, grouped);
        let raw = std::fs::read_to_string(b.join("subagent.json")).unwrap();
        assert!(!raw.contains("team"), "{raw}");
        // 子代理的对话不写会话抬头：不会被当成一条会话列出来。
        assert!(!a.join(META).exists());
        // 路径穿越、不存在的都读不到。
        assert!(load_subagent(&session, "../sess").is_none());
        assert!(load_subagent(&session, "nope").is_none());
        assert_eq!(count_subagents(&dir.path().join("none")), 0);
    }

    #[test]
    fn title_drops_markdown_markers_and_keeps_first_line() {
        let title = |text: &str| first_user_title(&[LogEvent::User(text.into())]);
        assert_eq!(
            title("## 会话历史改成懒加载: 首屏 50 条\n\n正文第二行").as_deref(),
            Some("会话历史改成懒加载: 首屏 50 条")
        );
        assert_eq!(
            title("> **注意**：先看日志").as_deref(),
            Some("注意：先看日志")
        );
        assert_eq!(title("- [ ] 写迁移脚本").as_deref(), Some("写迁移脚本"));
        assert_eq!(title("1. 修 `load_page`").as_deref(), Some("修 load_page"));
        assert_eq!(
            title("```rust\nfn main() {}\n```").as_deref(),
            Some("fn main() {}")
        );
        assert_eq!(
            title("#hashtag 不是标题").as_deref(),
            Some("#hashtag 不是标题")
        );
        assert_eq!(title("  \n###\n").as_deref(), None);
        // 不是 Markdown 记号的别误剥。
        assert_eq!(
            title("__init__.py 报错").as_deref(),
            Some("__init__.py 报错")
        );
        assert_eq!(title("2026. 年度复盘").as_deref(), Some("2026. 年度复盘"));
        assert_eq!(title("改 src/**/*.rs").as_deref(), Some("改 src/**/*.rs"));
        assert_eq!(title("---\n真正的第一行").as_deref(), Some("真正的第一行"));
        assert_eq!(
            title("* * *\n真正的第一行").as_deref(),
            Some("真正的第一行")
        );
        assert_eq!(title(&"长".repeat(50)).map(|t| t.chars().count()), Some(40));
    }

    /// 旧规则（原文前 40 字）算出来、落进 meta.json 的标题，读盘时按新规则重算；
    /// 用户改过的名对不上旧规则，原样保留。会话列表和整份读盘两条路都要。
    #[test]
    fn old_derived_titles_are_recomputed_but_renames_are_kept() {
        let _home = dock_base::test_env::scoped().home();
        let cwd = Path::new("/tmp/dock-persist-title-upgrade");
        let write = |id: &str, title: &str, user: &str| {
            let dir = sessions_cwd_dir(cwd).join(id);
            fs::create_dir_all(&dir).unwrap();
            let meta = serde_json::json!({"id": id, "title": title, "cwd": cwd, "updated_unix": 1});
            fs::write(dir.join(META), meta.to_string()).unwrap();
            let row = serde_json::json!({"ts": 1, "kind": "user", "text": user});
            fs::write(dir.join(HISTORY), format!("{row}\n")).unwrap();
        };
        let msg = "## 会话历史改成懒加载\n\n正文第二行";
        let legacy: String = msg.trim().chars().take(40).collect();
        write("auto", &legacy, msg);
        write("renamed", "## 我自己起的名", msg);

        let loaded = load_cwd(cwd);
        let title = |id: &str| loaded.iter().find(|s| s.id == id).unwrap().title.clone();
        assert_eq!(title("auto"), "会话历史改成懒加载");
        assert_eq!(title("renamed"), "## 我自己起的名");

        let roster = load_roster();
        let title = |id: &str| roster.iter().find(|r| r.id == id).unwrap().title.clone();
        assert_eq!(title("auto"), "会话历史改成懒加载");
        assert_eq!(title("renamed"), "## 我自己起的名");

        remove("auto", cwd).unwrap();
        remove("renamed", cwd).unwrap();
    }

    #[test]
    fn encode_collapses_path_separators() {
        let p = Path::new("/Users/polar/Desktop/AILab/dock");
        let enc = encode_cwd_dirname(p);
        assert!(enc.starts_with("Users-polar"), "{enc}");
        assert!(!enc.contains('/'), "{enc}");
    }

    /// 来源跟着 `meta.json` 存取（docs/SUBAGENT-FORK.md 第 4 节）；名册也读得到；
    /// 老会话没有这个字段 = 根会话。
    #[test]
    fn roundtrip_lineage_and_old_meta_is_a_root() {
        use crate::session::lineage::{ForkPoint, Lineage, Origin, Seed};
        let _home = dock_base::test_env::scoped().home();
        let cwd = Path::new("/tmp/dock-persist-lineage-test");
        let lineage = Lineage {
            parent: "src".into(),
            root: "src".into(),
            at: ForkPoint {
                events: 4,
                turn: Some(1),
            },
            context: Seed::Fork,
            agent: "self".into(),
            by: Origin::User,
            task: None,
            time: 42,
            from: None,
            promoted: None,
            base: None,
        };
        let item = ArchivedSession {
            id: "forked".into(),
            title: "分叉".into(),
            events: vec![LogEvent::User("hi".into())],
            times: vec![SystemTime::now()],
            compact_prefix: None,
            compact_from: 0,
            preset_id: None,
            sampling: None,
            place: None,
            sandbox_enabled: None,
            lineage: Some(lineage.clone()),
        };
        save(&item, cwd).unwrap();
        let meta: serde_json::Value = serde_json::from_str(
            &fs::read_to_string(sessions_cwd_dir(cwd).join("forked").join(META)).unwrap(),
        )
        .unwrap();
        assert_eq!(meta["lineage"]["parent"], "src", "{meta}");
        assert_eq!(
            load_session("forked", cwd).unwrap().lineage,
            Some(lineage.clone())
        );
        let roster = load_roster();
        assert_eq!(
            roster.iter().find(|r| r.id == "forked").unwrap().lineage,
            Some(lineage)
        );

        let root = ArchivedSession {
            id: "root".into(),
            lineage: None,
            ..item
        };
        save(&root, cwd).unwrap();
        let meta: serde_json::Value = serde_json::from_str(
            &fs::read_to_string(sessions_cwd_dir(cwd).join("root").join(META)).unwrap(),
        )
        .unwrap();
        assert!(meta.get("lineage").is_none(), "根会话不写这个字段：{meta}");
        assert_eq!(load_session("root", cwd).unwrap().lineage, None);
        remove("forked", cwd).unwrap();
        remove("root", cwd).unwrap();
    }

    #[test]
    fn roundtrip_preset_id_and_old_meta_without_field() {
        let _home = dock_base::test_env::scoped().home();
        let cwd = Path::new("/tmp/dock-persist-preset-test");
        let _ = remove("p1", cwd);
        let _ = remove("old", cwd);
        let item = ArchivedSession {
            id: "p1".into(),
            title: "with preset".into(),
            events: vec![LogEvent::User("hi".into())],
            times: vec![SystemTime::now()],
            compact_prefix: None,
            compact_from: 0,
            preset_id: Some("warden".into()),
            sampling: None,
            place: None,
            sandbox_enabled: None,
            lineage: None,
        };
        save(&item, cwd).unwrap();
        let loaded = load_cwd(cwd);
        assert_eq!(loaded[0].preset_id.as_deref(), Some("warden"));

        let dir = sessions_cwd_dir(cwd).join("old");
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join(META),
            br#"{"id":"old","title":"legacy","cwd":"/tmp","updated_unix":1}"#,
        )
        .unwrap();
        fs::write(
            dir.join(HISTORY),
            "{\"ts\":1,\"kind\":\"user\",\"text\":\"legacy\"}\n",
        )
        .unwrap();
        let loaded = load_cwd(cwd);
        let old = loaded.iter().find(|s| s.id == "old").expect("old session");
        assert_eq!(old.preset_id, None, "missing field must stay None");
        remove("p1", cwd).unwrap();
        remove("old", cwd).unwrap();
    }

    #[test]
    fn roundtrip_user_and_tool() {
        let _home = dock_base::test_env::scoped().home();
        let cwd = Path::new("/tmp/dock-persist-test");
        let item = ArchivedSession {
            id: "abc123".into(),
            title: "hello persist".into(),
            events: vec![
                LogEvent::User("hello persist".into()),
                LogEvent::ToolExecute {
                    id: "c1".into(),
                    name: "bash".into(),
                    arguments: "{\"cmd\":\"pwd\"}".into(),
                    content: "/tmp".into(),

                    images: Vec::new(),
                    is_error: false,
                },
            ],
            times: vec![SystemTime::now(), SystemTime::now()],
            compact_prefix: None,
            compact_from: 0,
            preset_id: None,
            sampling: None,
            place: None,
            sandbox_enabled: None,
            lineage: None,
        };
        save(&item, cwd).unwrap();
        let loaded = load_cwd(cwd);
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].id, "abc123");
        assert_eq!(loaded[0].title, "hello persist");
        assert_eq!(loaded[0].events, item.events);
        remove("abc123", cwd).unwrap();
        assert!(load_cwd(cwd).is_empty());
    }

    /// 采样失败详情要跟着会话落盘，`/resume` 之后还看得见「上次为什么断的」；
    /// 旧文件没有这个字段也得照常读。
    #[test]
    fn roundtrip_llm_error_and_reads_old_rows() {
        let _home = dock_base::test_env::scoped().home();
        let cwd = Path::new("/tmp/dock-persist-llm-error-test");
        let detail = "[连接失败] error sending request ← connection reset by peer";
        let item = ArchivedSession {
            id: "e1".into(),
            title: "err".into(),
            events: vec![LogEvent::LlmStream(LlmOutput {
                error: Some(detail.into()),
                ..LlmOutput::default()
            })],
            times: vec![SystemTime::now()],
            compact_prefix: None,
            compact_from: 0,
            preset_id: None,
            sampling: None,
            place: None,
            sandbox_enabled: None,
            lineage: None,
        };
        save(&item, cwd).unwrap();
        let loaded = load_cwd(cwd);
        assert_eq!(loaded[0].events, item.events);
        remove("e1", cwd).unwrap();

        let old: WireEvent = serde_json::from_str(r#"{"kind":"llm","text":"hi"}"#).unwrap();
        let LogEvent::LlmStream(out) = from_wire(old) else {
            panic!("expected llm row");
        };
        assert_eq!(out.error, None);
    }

    /// 循环自己停下这一轮的说明（`stopped_by_loop`）要跟着会话落盘，`/resume` 之后
    /// 仍标「已停下」而不是「请求失败」。只在为真时写这个键；旧行没有它就是 `false`。
    #[test]
    fn loop_stop_flag_round_trips_and_is_omitted_when_false() {
        let stop = LogEvent::LlmStream(LlmOutput {
            error: Some("连续 8 步原样重复，已停下。".into()),
            stopped_by_loop: true,
            ..LlmOutput::default()
        });
        let line = serde_json::to_string(&to_wire(&stop).unwrap()).unwrap();
        assert!(line.contains(r#""stopped_by_loop":true"#), "{line}");
        assert_eq!(from_wire(serde_json::from_str(&line).unwrap()), stop);

        let failed = LogEvent::LlmStream(LlmOutput {
            error: Some("HTTP 429".into()),
            ..LlmOutput::default()
        });
        let line = serde_json::to_string(&to_wire(&failed).unwrap()).unwrap();
        assert!(!line.contains("stopped_by_loop"), "{line}");

        let old: WireEvent =
            serde_json::from_str(r#"{"kind":"llm","text":"","error":"HTTP 429"}"#).unwrap();
        let LogEvent::LlmStream(out) = from_wire(old) else {
            panic!("expected llm row");
        };
        assert!(!out.stopped_by_loop);
    }

    /// 工具的 `is_error` 原样落盘、读回；旧行没有这个字段时按兜底规则推断，
    /// 新行里工具明确的 false 不能被规则改掉。
    #[test]
    fn tool_error_flag_round_trips_and_old_rows_are_inferred() {
        let tool = |content: &str, is_error: bool| LogEvent::ToolExecute {
            id: "c1".into(),
            name: "bash".into(),
            arguments: "{}".into(),
            content: content.into(),
            images: Vec::new(),
            is_error,
        };
        for event in [
            tool("ok", false),
            tool("boom", true),
            tool("Error: 但工具说没事", false),
        ] {
            let back = from_wire(to_wire(&event).unwrap());
            assert_eq!(back, event);
        }
        let old = |content: &str| {
            let row =
                serde_json::json!({"kind": "tool", "id": "c1", "name": "bash", "content": content});
            match from_wire(serde_json::from_value(row).unwrap()) {
                LogEvent::ToolExecute { is_error, .. } => is_error,
                other => panic!("expected tool row, got {other:?}"),
            }
        };
        assert!(old("exit status: 1\nboom"));
        assert!(old("Error: nope"));
        assert!(!old("fine"));
    }

    /// 一轮的结果落盘、读回（停止、出错带原文）；名册摘要跳过这一行，还是对话
    /// 的末条；认不得的状态读成完成。
    #[test]
    fn turn_end_rows_round_trip_and_stay_out_of_the_roster_summary() {
        let _home = dock_base::test_env::scoped().home();
        let cwd = Path::new("/tmp/dock-persist-turn-end-test");
        let item = ArchivedSession {
            id: "te1".into(),
            title: "turn end".into(),
            events: vec![
                LogEvent::User("hi".into()),
                LogEvent::LlmStream(LlmOutput {
                    text: "answer".into(),
                    ..LlmOutput::default()
                }),
                LogEvent::TurnEnd(TurnEndStatus::Cancelled),
                LogEvent::User("again".into()),
                LogEvent::TurnEnd(TurnEndStatus::Failed("HTTP 404".into())),
            ],
            times: vec![SystemTime::now(); 5],
            compact_prefix: None,
            compact_from: 0,
            preset_id: None,
            sampling: None,
            place: None,
            sandbox_enabled: None,
            lineage: None,
        };
        save(&item, cwd).unwrap();
        assert_eq!(load_cwd(cwd)[0].events, item.events);
        let entry = roster_entry(&sessions_cwd_dir(cwd).join("te1")).unwrap();
        assert_eq!(entry.summary, "again");
        remove("te1", cwd).unwrap();

        let row: WireEvent =
            serde_json::from_str(r#"{"kind":"turn-end","status":"paused"}"#).unwrap();
        assert_eq!(from_wire(row), LogEvent::TurnEnd(TurnEndStatus::Completed));
    }

    /// Responses 的推理链要跨会话活下来；旧文件没有这个字段也得读得出来。
    #[test]
    fn roundtrip_reasoning_items_and_reads_old_rows() {
        let _home = dock_base::test_env::scoped().home();
        let cwd = Path::new("/tmp/dock-persist-reasoning-test");
        let item = ArchivedSession {
            id: "rs1".into(),
            title: "reasoning".into(),
            events: vec![LogEvent::LlmStream(LlmOutput {
                text: "answer".into(),
                reasoning: "plan".into(),
                reasoning_items: vec![serde_json::json!({
                    "type": "reasoning",
                    "id": "rs_1",
                    "summary": [{"type": "summary_text", "text": "plan"}],
                })],
                ..LlmOutput::default()
            })],
            times: vec![SystemTime::now()],
            compact_prefix: None,
            compact_from: 0,
            preset_id: None,
            sampling: None,
            place: None,
            sandbox_enabled: None,
            lineage: None,
        };
        save(&item, cwd).unwrap();
        let loaded = load_cwd(cwd);
        assert_eq!(loaded[0].events, item.events);
        remove("rs1", cwd).unwrap();

        // 旧格式（没有 reasoning_items）照常读，只是没推理链可回放。
        let old: WireEvent =
            serde_json::from_str(r#"{"kind":"llm","text":"hi","reasoning":"plan"}"#).unwrap();
        let LogEvent::LlmStream(out) = from_wire(old) else {
            panic!("expected llm row");
        };
        assert_eq!(out.text, "hi");
        assert!(out.reasoning_items.is_empty());
        assert!(out.thinking_blocks.is_empty());
    }

    #[test]
    fn roundtrip_thinking_blocks_and_reads_old_rows() {
        let _home = dock_base::test_env::scoped().home();
        let cwd = Path::new("/tmp/dock-persist-thinking-test");
        let item = ArchivedSession {
            id: "tb1".into(),
            title: "thinking".into(),
            events: vec![LogEvent::LlmStream(LlmOutput {
                text: "answer".into(),
                reasoning: "plan".into(),
                thinking_blocks: vec![ThinkingBlock::Thinking {
                    thinking: "plan".into(),
                    signature: "sig".into(),
                }],
                ..LlmOutput::default()
            })],
            times: vec![SystemTime::now()],
            compact_prefix: None,
            compact_from: 0,
            preset_id: None,
            sampling: None,
            place: None,
            sandbox_enabled: None,
            lineage: None,
        };
        save(&item, cwd).unwrap();
        let loaded = load_cwd(cwd);
        assert_eq!(loaded[0].events, item.events);
        remove("tb1", cwd).unwrap();
    }

    /// 用户消息里的图：落盘只留摘要（JSONL 里没有 base64、也没有路径），
    /// 像素在 `$DOCK_HOME/user-images/` 里按内容寻址存着，读回来还在。
    #[test]
    fn roundtrip_user_message_images_bytes() {
        use crate::tools::tool_images::user_image_from_bytes;
        let _home = dock_base::test_env::scoped().home();
        let cwd = Path::new("/tmp/dock-persist-user-image-test");
        let png = vec![
            0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48,
            0x44, 0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x02, 0x00, 0x00,
            0x00, 0x90, 0x77, 0x53, 0xde, 0x00, 0x00, 0x00, 0x0c, 0x49, 0x44, 0x41, 0x54, 0x08,
            0xd7, 0x63, 0xf8, 0xff, 0xff, 0x3f, 0x00, 0x05, 0xfe, 0x02, 0xfe, 0xa7, 0x35, 0x81,
            0x84, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
        ];
        let img = user_image_from_bytes(png.clone(), Some("image/png")).expect("png");
        let digest = crate::session::attachments::digest_of(&png);
        let item = ArchivedSession {
            id: "uimg1".into(),
            title: "user image persist".into(),
            events: vec![LogEvent::User(dock_base::types::UserMessage {
                text: "[Image #1] 这是什么".into(),
                images: vec![img.clone()],
            })],
            times: vec![SystemTime::now()],
            compact_prefix: None,
            compact_from: 0,
            preset_id: None,
            sampling: None,
            place: None,
            sandbox_enabled: None,
            lineage: None,
        };
        save(&item, cwd).unwrap();

        // 像素在 blob 库里，按内容寻址。
        let blob = dock_base::config::dock_home()
            .join("user-images")
            .join(&digest[..2])
            .join(&digest);
        assert!(blob.is_file(), "{blob:?}");

        // JSONL 里只有摘要：没有 base64、没有本机路径。
        let history = std::fs::read_to_string(
            dock_base::config::dock_home()
                .join("sessions")
                .join(crate::session::persist::encode_cwd_dirname(cwd))
                .join("uimg1")
                .join("chat_history.jsonl"),
        )
        .unwrap();
        assert!(history.contains(&digest), "{history}");
        assert!(!history.contains("base64"), "{history}");
        assert!(!history.contains("/user-images/"), "{history}");

        // 读归档只留引用（懒加载：启动时不读图、不算哈希）；按摘要读回来像素还在。
        let loaded = load_cwd(cwd);
        assert_eq!(loaded.len(), 1);
        match &loaded[0].events[0] {
            LogEvent::User(msg) => {
                assert_eq!(msg.text, "[Image #1] 这是什么");
                assert_eq!(msg.images.len(), 1, "{msg:?}");
                assert!(msg.images[0].data.is_empty(), "归档里不该已经读了像素");
                assert_eq!(msg.images[0].digest.as_deref(), Some(digest.as_str()));
                let full = crate::session::attachments::hydrate(&msg.images[0]).expect("hydrate");
                assert_eq!(full.data.as_ref(), png.as_slice());
            }
            other => panic!("expected User, got {other:?}"),
        }
        remove("uimg1", cwd).unwrap();
    }

    #[test]
    fn roundtrip_tool_images_bytes() {
        use crate::tools::tool_images::user_image_from_bytes;
        let _home = dock_base::test_env::scoped().home();
        let cwd = Path::new("/tmp/dock-persist-image-test");
        let png = vec![
            0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48,
            0x44, 0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x02, 0x00, 0x00,
            0x00, 0x90, 0x77, 0x53, 0xde, 0x00, 0x00, 0x00, 0x0c, 0x49, 0x44, 0x41, 0x54, 0x08,
            0xd7, 0x63, 0xf8, 0xff, 0xff, 0x3f, 0x00, 0x05, 0xfe, 0x02, 0xfe, 0xa7, 0x35, 0x81,
            0x84, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
        ];
        let img = user_image_from_bytes(png.clone(), Some("image/png")).expect("png");
        let item = ArchivedSession {
            id: "img123".into(),
            title: "image persist".into(),
            events: vec![
                LogEvent::User("see shot".into()),
                LogEvent::ToolExecute {
                    id: "shot1".into(),
                    name: "browser_screenshot".into(),
                    arguments: "{}".into(),
                    content: "Image content included inline".into(),
                    images: vec![img.clone()],
                    is_error: false,
                },
            ],
            times: vec![SystemTime::now(), SystemTime::now()],
            compact_prefix: None,
            compact_from: 0,
            preset_id: None,
            sampling: None,
            place: None,
            sandbox_enabled: None,
            lineage: None,
        };
        save(&item, cwd).unwrap();
        // image_paths should land under DOCK_HOME/tool-images/
        let blob_dir = dock_base::config::dock_home().join("tool-images");
        assert!(blob_dir.is_dir(), "{blob_dir:?}");
        let loaded = load_cwd(cwd);
        assert_eq!(loaded.len(), 1);
        match &loaded[0].events[1] {
            LogEvent::ToolExecute { images, .. } => {
                assert_eq!(images.len(), 1, "{images:?}");
                assert_eq!(images[0].mime, "image/png");
                assert_eq!(images[0].data.as_ref(), img.data.as_ref());
                assert_eq!(images[0].data.as_ref(), png.as_slice());
            }
            other => panic!("expected ToolExecute, got {other:?}"),
        }
        remove("img123", cwd).unwrap();
    }

    #[test]
    fn load_tool_images_skips_out_of_bounds_paths() {
        let _home = dock_base::test_env::scoped().home();
        let outside = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(outside.path(), b"not an image under tool-images").unwrap();
        let loaded = load_tool_images(&[outside.path().display().to_string()]);
        assert!(
            loaded.is_empty(),
            "must skip paths outside tool-images: {loaded:?}"
        );
    }

    /// 回归：只收到一条后台提醒（如「MCP 已连接」）、没人说过话的会话也被写了盘，
    /// 在会话列表里多出一个空会话。只有真有内容（用户消息、模型输出、工具结果、
    /// 通知卡）才落盘；有了之后照常写。
    #[tokio::test]
    async fn a_session_with_only_bookkeeping_is_not_saved() {
        let _home = dock_base::test_env::scoped().home();
        let saved = || {
            walk_files(&dock_home().join("sessions"))
                .into_iter()
                .filter(|p| p.ends_with(HISTORY))
                .count()
        };
        let sessions = crate::session::log::Sessions::new(cordis::Context::new());
        sessions.attach_disk();
        sessions.append(LogEvent::SystemReminder(
            "<mcp_servers>\n## probe (1 tools)\n</mcp_servers>".into(),
        ));
        sessions.append(LogEvent::PreStep);
        assert_eq!(saved(), 0, "只有后台提醒的会话不该落盘");

        sessions.append(LogEvent::User("hi".into()));
        assert_eq!(saved(), 1, "有了用户消息就该落盘");
    }

    /// 会话的工作区和当前目录跟着落盘、恢复：在工作树里聊过的会话，下次打开还在工作树里、
    /// 还在原来那个子目录。就在归档目录原地的会话不写这两个字段，`meta.json` 和以前一样；
    /// 工作树已经删了的，打开时回归档目录。
    #[tokio::test]
    async fn the_workspace_and_cwd_round_trip_through_meta() {
        let _home = dock_base::test_env::scoped().home();
        let proj = tempfile::tempdir().unwrap();
        let proj = proj.path().canonicalize().unwrap();
        let tree = tempfile::tempdir().unwrap();
        let tree = tree.path().canonicalize().unwrap();
        std::fs::create_dir_all(tree.join("sub")).unwrap();
        let meta_of = |sessions: &crate::session::log::Sessions| -> serde_json::Value {
            let dir = sessions.existing_session_dir().unwrap();
            serde_json::from_str(&fs::read_to_string(dir.join(META)).unwrap()).unwrap()
        };

        let sessions = crate::session::log::Sessions::new(cordis::Context::new());
        sessions.pin_workspace_cwd(&proj);
        sessions.attach_disk();
        sessions.append(LogEvent::User("hi".into()));
        let meta = meta_of(&sessions);
        assert!(
            meta.get("sandbox").is_none() && meta.get("workdir").is_none(),
            "原地的会话不另记：{meta}"
        );

        let space = dock_sandbox::space::Space {
            root: tree.clone(),
            home: proj.clone(),
            mode: dock_sandbox::space::Mode::Worktree {
                branch: "dock/t".into(),
                git_dir: proj.join(".git"),
            },
        };
        sessions.pin_space(space.clone());
        sessions.pin_workspace_cwd(tree.join("sub"));
        sessions.persist_place();
        let meta = meta_of(&sessions);
        assert_eq!(meta["cwd"], proj.display().to_string(), "cwd 仍是归档目录");
        assert_eq!(meta["sandbox"]["mode"], "worktree");
        assert_eq!(meta["sandbox"]["branch"], "dock/t");
        assert_eq!(meta["workdir"], tree.join("sub").display().to_string());
        let id = sessions.live_session_id();

        let open = |id: &str| {
            let page = crate::session::log::Sessions::new(cordis::Context::new());
            page.pin_workspace_cwd(&proj);
            page.attach_disk();
            assert!(page.adopt_archived(id), "按项目找得到这份会话");
            page
        };
        let again = open(&id);
        assert_eq!(again.space(), space);
        assert_eq!(again.workspace_cwd(), Some(tree.join("sub")));

        fs::remove_dir_all(&tree).unwrap();
        let gone = open(&id);
        assert_eq!(gone.space(), dock_sandbox::space::Space::in_place(&proj));
        assert_eq!(gone.workspace_cwd(), Some(proj.clone()));
    }

    /// 回归：开着沙箱的会话，Dock 重启后打开还要开着。以前开关不落盘，重开就按配置默认
    /// （默认关），审计和限制悄悄没了。关着的照样记关；老会话没记这个字段，按配置默认。
    #[tokio::test]
    async fn the_sandbox_switch_round_trips_through_meta() {
        use crate::host::settings::AppSettings;
        let _home = dock_base::test_env::scoped().home();
        let proj = tempfile::tempdir().unwrap();
        let proj = proj.path().canonicalize().unwrap();
        // 一页 = 带 `settings` 的上下文（沙箱开关在那里）+ 这一页的会话。
        async fn page(proj: &Path) -> (std::sync::Arc<AppSettings>, crate::session::log::Sessions) {
            let ctx = cordis::Context::new();
            ctx.plugin(crate::host::settings::settings(), ())
                .unwrap()
                .wait()
                .await
                .unwrap();
            let settings = ctx.require::<AppSettings>(crate::names::SETTINGS).unwrap();
            let sessions = crate::session::log::Sessions::new(ctx);
            sessions.pin_workspace_cwd(proj);
            sessions.attach_disk();
            (settings, sessions)
        }
        let meta_path = |sessions: &crate::session::log::Sessions| {
            sessions.existing_session_dir().unwrap().join(META)
        };

        let (settings, sessions) = page(&proj).await;
        sessions.append(LogEvent::User("hi".into()));
        settings.set_sandbox(true);
        sessions.persist_sandbox();
        let raw = fs::read_to_string(meta_path(&sessions)).unwrap();
        let meta: serde_json::Value = serde_json::from_str(&raw).unwrap();
        assert_eq!(meta["sandbox_enabled"], true, "{meta}");
        let id = sessions.live_session_id();

        // 「重启」：新的一页，配置默认关。
        let (settings, again) = page(&proj).await;
        assert!(!settings.sandbox());
        assert!(again.adopt_archived(&id));
        assert!(settings.sandbox(), "开着沙箱的会话，重开还是开着");

        // 关了也记：配置默认开时，关过的会话重开还是关。
        std::fs::write(
            dock_home().join("config.toml"),
            "[sandbox]\nenabled = true\n",
        )
        .unwrap();
        settings.set_sandbox(false);
        again.persist_sandbox();
        let (settings, third) = page(&proj).await;
        settings.set_sandbox(true);
        assert!(third.adopt_archived(&id));
        assert!(!settings.sandbox(), "关过的会话不被配置默认打开");

        // 老会话：meta.json 没有这个字段，按配置默认（这里是开）。
        let mut meta: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(meta_path(&third)).unwrap()).unwrap();
        meta.as_object_mut().unwrap().remove("sandbox_enabled");
        fs::write(meta_path(&third), meta.to_string()).unwrap();
        let (settings, old) = page(&proj).await;
        assert!(!settings.sandbox());
        assert!(old.adopt_archived(&id));
        assert!(settings.sandbox(), "老会话按配置默认");
    }

    fn walk_files(dir: &Path) -> Vec<PathBuf> {
        let Ok(entries) = fs::read_dir(dir) else {
            return Vec::new();
        };
        entries
            .flatten()
            .flat_map(|e| {
                let p = e.path();
                if p.is_dir() {
                    walk_files(&p)
                } else {
                    vec![p]
                }
            })
            .collect()
    }

    #[tokio::test]
    async fn attach_disk_reloads_archived_session() {
        let _home = dock_base::test_env::scoped().home();
        let sessions = crate::session::log::Sessions::new(cordis::Context::new());
        sessions.attach_disk();
        sessions.append(LogEvent::User("disk hello".into()));
        let id = sessions
            .archive_current()
            .expect("archive writes a folder")
            .id;
        let again = crate::session::log::Sessions::new(cordis::Context::new());
        again.attach_disk();
        assert!(
            again.archived().iter().any(|s| s.id == id),
            "{:?}",
            again
                .archived()
                .iter()
                .map(|s| s.id.as_str())
                .collect::<Vec<_>>()
        );
        assert!(again.restore(&id));
        assert!(matches!(
            again.events().first(),
            Some(LogEvent::User(t)) if t == "disk hello"
        ));
    }

    /// 会话选的模型 + 推理强度随 `meta.json` 落盘，别的页开这个会话时切回来。
    /// 模型已经不在目录里：留着开页那一页原来的，不换成一个没端点的名字。
    #[tokio::test]
    async fn sampling_is_saved_in_meta_and_restored_on_open() {
        use crate::host::settings::AppSettings;
        use crate::names::SETTINGS;

        let home = tempfile::tempdir().unwrap();
        let cwd = tempfile::tempdir().unwrap();
        fs::write(
            home.path().join("config.toml"),
            r#"
[model.fast]
api_base_url = "https://example.test/v1"
reasoning_effort = "low"

[model.deep]
api_base_url = "https://example.test/v1"
reasoning_effort = "medium"
"#,
        )
        .unwrap();
        let _env = dock_base::test_env::scoped()
            .set("DOCK_HOME", home.path())
            .cwd(cwd.path());
        let page = |model: &str| {
            let ctx = cordis::Context::new();
            let guard = ctx.provide(SETTINGS, AppSettings::new(model)).unwrap();
            let settings = ctx.get::<AppSettings>(SETTINGS).unwrap();
            let sessions = crate::session::log::Sessions::new(ctx);
            sessions.attach_disk();
            (sessions, settings, guard)
        };

        let (sessions, settings, _g1) = page("fast");
        sessions.append(LogEvent::User("hi".into()));
        settings.set_model("deep");
        settings.set_effort("high");
        // 只切设置、没有新事件：也要写进 meta。
        sessions.persist_sampling();
        let id = sessions.live_session_id();
        // 会话按进程 cwd 落盘（macOS 上临时目录会解析成 /private/...）。
        let here = std::env::current_dir().unwrap();
        let meta = fs::read_to_string(sessions_cwd_dir(&here).join(&id).join(META)).unwrap();
        assert!(meta.contains(r#""model": "deep""#), "{meta}");
        assert!(meta.contains(r#""effort": "high""#), "{meta}");

        let (again, other, _g2) = page("fast");
        assert_eq!(other.model(), "fast");
        assert!(again.restore(&id));
        assert_eq!(other.model(), "deep");
        assert_eq!(other.effort(), "high");
        assert!(other.thinking());

        // 思考关着记成 none，开回来也关着。
        other.set_thinking(false);
        again.persist_sampling();
        let (third, closed, _g3) = page("fast");
        assert!(third.restore(&id));
        assert_eq!(closed.model(), "deep");
        assert!(!closed.thinking());

        // 目录里删掉 deep：开页那一页原来的模型不动。
        fs::write(
            home.path().join("config.toml"),
            "[model.fast]\napi_base_url = \"https://example.test/v1\"\n",
        )
        .unwrap();
        let (fourth, kept, _g4) = page("fast");
        assert!(fourth.restore(&id));
        assert_eq!(kept.model(), "fast");
    }

    /// A blank tab adopts the folder and later turns land back in it.
    /// Archiving the empty log first would mint another id and drop this one.
    #[tokio::test]
    async fn adopt_archived_continues_the_same_folder() {
        let _home = dock_base::test_env::scoped().home();
        let sessions = crate::session::log::Sessions::new(cordis::Context::new());
        sessions.attach_disk();
        sessions.append(LogEvent::User("keep me".into()));
        let id = sessions
            .archive_current()
            .expect("archive writes a folder")
            .id;

        let tab = crate::session::log::Sessions::tab(cordis::Context::new(), 2);
        assert!(tab.adopt_archived(&id), "empty tab should adopt {id}");
        assert_eq!(tab.live_session_id(), id);
        assert!(tab.on_disk());
        assert!(matches!(
            tab.events().first(),
            Some(LogEvent::User(t)) if t == "keep me"
        ));
        tab.append(LogEvent::User("and this".into()));

        let again = crate::session::log::Sessions::new(cordis::Context::new());
        again.attach_disk();
        assert!(again.restore(&id));
        let texts: Vec<String> = again
            .events()
            .iter()
            .filter_map(|e| match e {
                LogEvent::User(t) => Some(t.text.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(texts, ["keep me", "and this"]);

        let busy = crate::session::log::Sessions::tab(cordis::Context::new(), 3);
        busy.append(LogEvent::User("already talking".into()));
        assert!(
            !busy.adopt_archived(&id),
            "a page that already has a log must not be replaced"
        );
        assert!(!busy.adopt_archived("missing"), "unknown id");
        assert_eq!(busy.live_session_id(), "");
    }

    fn reload() -> crate::session::log::Sessions {
        let sessions = crate::session::log::Sessions::new(cordis::Context::new());
        sessions.attach_disk();
        sessions
    }

    #[tokio::test]
    async fn clear_drops_live_folder_so_attach_disk_does_not_resurrect() {
        let _home = dock_base::test_env::scoped().home();
        let sessions = reload();
        sessions.append(LogEvent::User("gone after clear".into()));
        sessions.clear();
        let again = reload();
        assert!(
            again.archived().is_empty(),
            "clear must delete the live folder, got {:?}",
            again
                .archived()
                .iter()
                .map(|s| s.title.as_str())
                .collect::<Vec<_>>()
        );
    }

    #[tokio::test]
    async fn rewind_persists_truncated_log() {
        let _home = dock_base::test_env::scoped().home();
        let sessions = reload();
        sessions.append(LogEvent::User("keep".into()));
        sessions.append(LogEvent::LlmStream(dock_base::types::LlmOutput {
            text: "reply".into(),
            ..dock_base::types::LlmOutput::default()
        }));
        sessions.append(LogEvent::User("undo me".into()));
        sessions.begin_llm();
        sessions
            .rewind_inflight_user()
            .expect("no-output user rewinds");
        let again = reload();
        let item = again.archived().into_iter().next().expect("rewound live");
        assert!(again.restore(&item.id));
        let events = again.events();
        assert_eq!(events.len(), 2, "{events:?}");
        assert!(
            !events
                .iter()
                .any(|e| matches!(e, LogEvent::User(t) if t == "undo me")),
            "{events:?}"
        );
    }

    /// 撤回中间一条：它和它之后的对话从落盘里一起消失，重开会话看到的是截断后的。
    #[tokio::test]
    async fn rewind_to_user_persists_truncated_log() {
        let _home = dock_base::test_env::scoped().home();
        let sessions = reload();
        for (user, reply) in [("one", "r1"), ("two", "r2"), ("three", "r3")] {
            sessions.append(LogEvent::User(user.into()));
            sessions.append(LogEvent::LlmStream(dock_base::types::LlmOutput {
                text: reply.into(),
                ..dock_base::types::LlmOutput::default()
            }));
        }
        let (text, _) = sessions.rewind_to_user(1).expect("第 2 条能撤");
        assert_eq!(text, "two");
        let again = reload();
        let item = again.archived().into_iter().next().expect("rewound live");
        assert!(again.restore(&item.id));
        let users: Vec<String> = again
            .events()
            .iter()
            .filter_map(|e| match e {
                LogEvent::User(t) => Some(t.text.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(users, ["one"], "{:?}", again.events());
    }

    #[tokio::test]
    async fn seal_persists_interrupted_tool_stub() {
        let _home = dock_base::test_env::scoped().home();
        let sessions = reload();
        sessions.append(LogEvent::User("hi".into()));
        sessions.append(LogEvent::LlmStream(dock_base::types::LlmOutput {
            tool_calls: vec![dock_base::types::ToolCall {
                id: "c1".into(),
                name: "bash".into(),
                arguments: "{}".into(),
            }],
            ..dock_base::types::LlmOutput::default()
        }));
        sessions.seal_incomplete_tool_calls();
        let again = reload();
        let item = again.archived().into_iter().next().expect("sealed live");
        assert!(again.restore(&item.id));
        assert!(
            again.events().iter().any(|e| matches!(
                e,
                LogEvent::ToolExecute { content, .. }
                    if content == dock_base::types::INTERRUPTED_TOOL_RESULT
            )),
            "{:?}",
            again.events()
        );
    }

    #[tokio::test]
    async fn compact_keeps_transcript_and_restores_model_prefix() {
        let _home = dock_base::test_env::scoped().home();
        let sessions = reload();
        sessions.append(LogEvent::User("keep visible".into()));
        sessions.append(LogEvent::ToolExecute {
            id: "c1".into(),
            name: "read_file".into(),
            arguments: "{}".into(),
            content: "full tool body".into(),

            images: Vec::new(),
            is_error: false,
        });
        sessions.replace_compacted(vec![
            LogEvent::User("keep visible".into()),
            LogEvent::SystemReminder("compacted earlier turns".into()),
            LogEvent::LlmStream(dock_base::types::LlmOutput {
                text: dock_base::types::COMPACT_NOTICE.into(),
                ..dock_base::types::LlmOutput::default()
            }),
        ]);
        let id = sessions
            .archive_current()
            .expect("archive writes a folder")
            .id;
        let again = reload();
        assert!(again.restore(&id));
        assert!(
            again.events().iter().any(|e| matches!(
                e,
                LogEvent::ToolExecute { content, .. } if content.contains("full tool body")
            )),
            "resume must keep the pager transcript: {:?}",
            again.events()
        );
        assert!(!again.model_history().iter().any(|e| matches!(
            e,
            LogEvent::ToolExecute { content, .. } if content.contains("full tool body")
        )));
        assert!(again.model_history().iter().any(|e| matches!(
            e,
            LogEvent::SystemReminder(t) if t.contains("compacted earlier")
        )));
    }

    #[tokio::test]
    async fn notice_round_trips_and_stays_out_of_model_history() {
        let _home = dock_base::test_env::scoped().home();
        let sessions = reload();
        sessions.append(LogEvent::User("hi".into()));
        sessions.append(LogEvent::Notice {
            kind: dock_base::types::NoticeKind::WorkflowDone,
            title: "工作流 deep-research · 完成".into(),
            body: "report.md".into(),
        });
        let id = sessions
            .archive_current()
            .expect("archive writes a folder")
            .id;
        let again = reload();
        assert!(again.restore(&id));
        assert!(
            again.events().iter().any(|e| matches!(
                e,
                LogEvent::Notice { title, body, .. }
                    if title.contains("deep-research") && body == "report.md"
            )),
            "{:?}",
            again.events()
        );
        assert!(
            !again
                .model_history()
                .iter()
                .any(|e| matches!(e, LogEvent::Notice { .. })),
            "{:?}",
            again.model_history()
        );
    }
}
