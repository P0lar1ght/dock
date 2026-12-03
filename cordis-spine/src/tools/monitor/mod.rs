//! `monitor` — 盯一条长命令的 stdout，每一行是一个事件，推给起它的那一页。
//!
//! 同 Claude Code 的 Monitor：事件走子代理信箱（和后台任务的完成通知同一个），那一页
//! 在跑就在下一步带上，闲着就叫醒它开一轮。200ms 内的行攒成一条；一分钟超过
//! [`FLOOD_LINES`] 行就停掉，让模型收窄过滤再起。每个 monitor 都会到期
//! （`timeout_ms`，默认 5 分钟、最长 30 分钟），到期发一条通知，要接着盯就重新起。
//! 生命周期复用 `"jobs"`：`kill_task` 停、完整输出写进文件。

use std::collections::VecDeque;
use std::time::Duration;

use cordis::{plugin, Context, Inject, Plugin};
use tokio::sync::mpsc::UnboundedReceiver;
use tokio::time::Instant;

use crate::names::{JOBS, SUBAGENTS, TOOLS};
use crate::tools::jobs::{calling_page, route, JobRoute, Jobs};
use crate::tools::registry::{own_registered, tool_result, ToolBody, Tools};
use crate::tools::task::Subagents;
use cordis_base::types::{ToolCall, ToolResult, ToolSpec};

const PARAMS: &str = r#"{"type":"object","properties":{"command":{"type":"string","description":"Shell command or script. Each stdout line is an event; exit ends the watch."},"description":{"type":"string","description":"What you are watching; shown in every event notice, so be specific (\"errors in deploy.log\")."},"timeout_ms":{"type":"integer","description":"Stop the monitor after this many ms. Default 300000 (5 min); capped at 1800000 (30 min). You are notified at expiry and can re-arm."},"sandbox":{"type":"boolean","description":"Same as bash: leave unset; set false only to rerun a command the sandbox blocked, which asks the user first."}},"required":["command","description"]}"#;

const DESC: &str = "Start a background monitor: each stdout line of the command becomes an event delivered to you as a notification while you keep working. Events are not messages from the user.\n\
- For one notification (\"tell me when the build finishes / the server is ready\"), use bash is_background with a command that exits when the condition holds (e.g. `until grep -q Ready dev.log; do sleep 1; done`) instead.\n\
- Filter to the lines you would act on, and cover failures too (`grep -E --line-buffered \"Ready|Error|FAILED|Traceback\"`): a filter that only matches success stays silent through a crash. Never stream raw logs: a monitor printing too many lines is stopped.\n\
- Every pipe stage must flush per line (`grep --line-buffered`, awk `fflush()`); `| head` delivers nothing until it ends. Only stdout is events; merge stderr with `2>&1` when you need its failures.\n\
- Exit ends the watch and reports the exit status. Every monitor expires at timeout_ms; re-arm it if you still need it. Stop it early with kill_task.";

/// 不传 `timeout_ms` 时的期限。
const DEFAULT_TIMEOUT_MS: u64 = 300_000;
/// `timeout_ms` 的上限。超过的按上限算，返回里说清楚。
const MAX_TIMEOUT_MS: u64 = 1_800_000;
/// `timeout_ms` 的下限：再短的 monitor 还没起来就到期了。
const MIN_TIMEOUT_MS: u64 = 1_000;
/// 第一行到了之后再等这么久，把这段时间里的行攒成一条事件（多行的一次输出不拆开）。
const BATCH_WINDOW: Duration = Duration::from_millis(200);
/// 一条事件里最多列这么多行，多的只报条数。
const MAX_LINES_PER_EVENT: usize = 40;
/// 一行最多带这么多字节，多的截掉。
const MAX_LINE_BYTES: usize = 400;
/// [`FLOOD_WINDOW`] 里超过这么多行就算刷屏，停掉这个 monitor。
const FLOOD_LINES: usize = 120;
const FLOOD_WINDOW: Duration = Duration::from_secs(60);

pub fn tool_monitor() -> Plugin {
    plugin(
        "tool-monitor",
        Inject::from([TOOLS, JOBS]),
        |ctx, _: &()| {
            let tools = ctx.require::<Tools>(TOOLS)?;
            let body: ToolBody = {
                let ctx = ctx.clone();
                std::sync::Arc::new(move |call| {
                    let ctx = ctx.clone();
                    Box::pin(async move { start_monitor(&ctx, call) })
                })
            };
            own_registered(
                ctx,
                vec![tools.register(
                    ToolSpec {
                        name: "monitor".into(),
                        description: DESC.into(),
                        parameters_json: PARAMS.into(),
                    },
                    body,
                )?],
            )?;
            Ok(None)
        },
    )
}

/// 模型给的 `timeout_ms` 收进 [`MIN_TIMEOUT_MS`]..=[`MAX_TIMEOUT_MS`]；第二个值是
/// 被收过的原值（返回里要说清楚，不能悄悄改）。
fn clamp_timeout(v: &serde_json::Value) -> (u64, Option<u64>) {
    let Some(asked) = v.get("timeout_ms").and_then(|x| x.as_u64()) else {
        return (DEFAULT_TIMEOUT_MS, None);
    };
    let ms = asked.clamp(MIN_TIMEOUT_MS, MAX_TIMEOUT_MS);
    (ms, (ms != asked).then_some(asked))
}

fn start_monitor(ctx: &Context, call: ToolCall) -> ToolResult {
    let v: serde_json::Value = serde_json::from_str(&call.arguments).unwrap_or_default();
    let command = v
        .get("command")
        .and_then(|x| x.as_str())
        .unwrap_or("")
        .trim();
    if command.is_empty() {
        return tool_result(call, "Error: command is required");
    }
    let description = v
        .get("description")
        .and_then(|x| x.as_str())
        .map(str::trim)
        .filter(|d| !d.is_empty())
        .unwrap_or("monitor")
        .to_string();
    let (timeout_ms, capped_from) = clamp_timeout(&v);
    let Some(jobs) = ctx.get::<Jobs>(JOBS) else {
        return tool_result(call, "Error: jobs is not mounted");
    };
    // 显式给会话 cwd：不给的话子进程继承进程 cwd，多页时会跑错项目。
    let cwd = Some(crate::session::cwd::current_cwd());
    // 关卡判了「沙箱里跑」的（见 `host::sandbox`）：包不上就不跑。
    let sandbox = match crate::host::sandbox::granted_access() {
        Some(access) => match crate::host::sandbox::prepare_command(access, command) {
            Ok(run) => Some(run),
            Err(e) => return tool_result(call, e),
        },
        None => None,
    };
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    let id = jobs.start_monitor(
        command,
        Some(description.clone()),
        cwd,
        sandbox,
        Duration::from_millis(timeout_ms),
        tx,
    );
    tokio::spawn(relay(
        ctx.clone(),
        Watch {
            id: id.clone(),
            description: description.clone(),
            page: calling_page(),
        },
        rx,
    ));
    let mut text = format!(
        "Monitor started.\njob_id: {id}\ndescription: {description}\ntimeout_ms: {timeout_ms}"
    );
    if let Some(asked) = capped_from {
        text.push_str(&format!(
            " (you asked for {asked}; allowed range is {MIN_TIMEOUT_MS}-{MAX_TIMEOUT_MS})"
        ));
    }
    if v.get("persistent").and_then(|x| x.as_bool()) == Some(true) {
        text.push_str("\npersistent is not supported: re-arm the monitor when it expires.");
    }
    if let Some(path) = jobs.output_path(&id) {
        text.push_str(&format!("\noutput: {path}"));
    }
    text.push_str(
        "\n\nEach stdout line arrives as a notification while you keep working; do not wait on it. \
         You are also notified when it exits or expires. Stop it with kill_task.",
    );
    tool_result(call, text)
}

/// 一个 monitor 的事件往哪送、怎么称呼。
struct Watch {
    id: String,
    description: String,
    /// 起它的那一页；不是在哪一页的一轮里起的就没人可送。
    page: Option<String>,
}

/// 收 stdout 的块，切成行，攒一个 [`BATCH_WINDOW`] 送一次；刷屏就停掉。读端关了
/// （命令结束）时冲掉残行再退出。
async fn relay(root: Context, watch: Watch, mut rx: UnboundedReceiver<Vec<u8>>) {
    let Some(page) = watch.page.clone() else {
        while rx.recv().await.is_some() {}
        return;
    };
    let mut lines = Lines::default();
    let mut recent: VecDeque<Instant> = VecDeque::new();
    loop {
        let Some(chunk) = rx.recv().await else {
            let batch = lines.finish();
            if !batch.is_empty() {
                deliver(&root, &watch, &page, &batch);
            }
            return;
        };
        let mut batch = lines.feed(&chunk);
        let deadline = Instant::now() + BATCH_WINDOW;
        let mut closed = false;
        loop {
            match tokio::time::timeout_at(deadline, rx.recv()).await {
                Ok(Some(chunk)) => batch.extend(lines.feed(&chunk)),
                Ok(None) => {
                    batch.extend(lines.finish());
                    closed = true;
                    break;
                }
                Err(_) => break,
            }
        }
        if !batch.is_empty() {
            let now = Instant::now();
            recent.extend(std::iter::repeat_n(now, batch.len()));
            while recent.front().is_some_and(|t| now - *t > FLOOD_WINDOW) {
                recent.pop_front();
            }
            if recent.len() > FLOOD_LINES && !closed {
                stop_flooding(&root, &watch, &page).await;
                return;
            }
            deliver(&root, &watch, &page, &batch);
        }
        if closed {
            return;
        }
    }
}

/// 刷屏：停掉它，告诉模型为什么停、该怎么改。它的退出通知不再另发（这条就是交代）。
async fn stop_flooding(root: &Context, watch: &Watch, page: &str) {
    if let Some(jobs) = root.get::<Jobs>(JOBS) {
        jobs.mark_reported(&watch.id);
        let _ = jobs.kill(&watch.id).await;
    }
    let text = format!(
        "monitor {}（{}）一分钟输出超过 {FLOOD_LINES} 行，已经停掉。这是 monitor 自动发的，\
         不是用户发的消息。要接着盯就收窄过滤（只留你会据此行动的行，包括失败信号）再起一个。",
        watch.id, watch.description
    );
    push(root, watch, page, text);
}

fn deliver(root: &Context, watch: &Watch, page: &str, batch: &[String]) {
    push(root, watch, page, render_event(watch, batch));
}

/// 跟着会话走（同跑完通知，见 [`route`]）：送给显示着这条 monitor 那段会话的页。那段会话
/// 眼下哪一页都没显示就丢掉这一批——逐行事件是看现场用的，跑完通知会替它收着，里面有
/// 完整输出文件。
fn push(root: &Context, watch: &Watch, page: &str, text: String) {
    let session = root
        .get::<Jobs>(JOBS)
        .and_then(|jobs| jobs.info(&watch.id))
        .and_then(|info| info.session);
    let JobRoute::Page(target) = route(root, Some(page), session.as_deref()) else {
        return;
    };
    if let Some(sub) = root.get::<Subagents>(SUBAGENTS) {
        let wakes = cordis_base::types::is_main_identity(&target);
        sub.notify_job_event(&target, text, wakes);
    }
}

/// 一条事件的正文：哪个 monitor、它的描述，再列出这一批的行（太多只列最后几行）。
fn render_event(watch: &Watch, batch: &[String]) -> String {
    let mut text = format!(
        "monitor {}（{}）的事件，monitor 自动发的，不是用户发的消息：",
        watch.id, watch.description
    );
    let skip = batch.len().saturating_sub(MAX_LINES_PER_EVENT);
    if skip > 0 {
        text.push_str(&format!(
            "\n（这一批共 {} 行，前 {skip} 行没列出）",
            batch.len()
        ));
    }
    for line in &batch[skip..] {
        text.push('\n');
        text.push_str(line);
    }
    text
}

/// 一行在内存里最多攒这么多字节。行本来就只带 [`MAX_LINE_BYTES`]，多留几个字节给
/// 截断时找字符边界。
const MAX_PARTIAL_BYTES: usize = MAX_LINE_BYTES + 4;

/// 把 stdout 的字节块切成行：跨块的残行留到下一块，`\r\n` 当一个换行，空行不算事件。
///
/// 残行有上限（[`MAX_PARTIAL_BYTES`]）：没有换行的输出（单行大文件、二进制、
/// `/dev/zero`）一行都切不出来，刷屏计数不会触发，不设上限就会一直堆到把 Dock 的内存
/// 顶上去。攒满就把这一截当一行发出去（`push_line` 截成 400 字节加 `…`），这一行剩下的
/// 部分丢掉，直到下一个换行。
#[derive(Default)]
struct Lines {
    partial: Vec<u8>,
    /// 当前这一行已经截断发过了，丢到下一个换行为止。
    skipping: bool,
}

impl Lines {
    fn feed(&mut self, mut chunk: &[u8]) -> Vec<String> {
        let mut out = Vec::new();
        while !chunk.is_empty() {
            let newline = chunk.iter().position(|b| *b == b'\n');
            let (piece, rest, ended) = match newline {
                Some(pos) => (&chunk[..pos], &chunk[pos + 1..], true),
                None => (chunk, &[][..], false),
            };
            chunk = rest;
            if !self.skipping {
                let room = MAX_PARTIAL_BYTES - self.partial.len();
                self.partial
                    .extend_from_slice(&piece[..piece.len().min(room)]);
                if piece.len() > room {
                    push_line(&mut out, &self.partial);
                    self.partial.clear();
                    self.skipping = true;
                }
            }
            if ended {
                if !self.skipping {
                    push_line(&mut out, &self.partial);
                }
                self.partial.clear();
                self.skipping = false;
            }
        }
        out
    }

    /// 读端关了：没有换行收尾的最后一截也算一行。
    fn finish(&mut self) -> Vec<String> {
        let rest = std::mem::take(&mut self.partial);
        let mut out = Vec::new();
        push_line(&mut out, &rest);
        out
    }
}

fn push_line(out: &mut Vec<String>, raw: &[u8]) {
    let raw = raw.strip_suffix(b"\r").unwrap_or(raw);
    let line = String::from_utf8_lossy(raw);
    let line = line.trim_end();
    if line.trim().is_empty() {
        return;
    }
    if line.len() <= MAX_LINE_BYTES {
        out.push(line.to_string());
        return;
    }
    let mut cut = MAX_LINE_BYTES;
    while !line.is_char_boundary(cut) {
        cut -= 1;
    }
    out.push(format!("{}…", &line[..cut]));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_split_across_chunks_and_skip_blanks() {
        let mut lines = Lines::default();
        assert!(lines.feed(b"buil").is_empty());
        assert_eq!(lines.feed(b"d ok\r\n\n  \nERR"), vec!["build ok"]);
        assert_eq!(lines.feed(b"OR x\n"), vec!["ERROR x"]);
        assert!(lines.feed(b"tail").is_empty());
        assert_eq!(lines.finish(), vec!["tail"]);
        assert!(lines.finish().is_empty());
    }

    /// 评审 #322：没有换行的大输出不能把内存顶上去。攒满一截就发出去，剩下的丢到下一个
    /// 换行，之后照常切行。
    #[test]
    fn output_without_newlines_stays_bounded() {
        let mut lines = Lines::default();
        let mut out = Vec::new();
        let chunk = vec![b'x'; 8192];
        for _ in 0..1280 {
            // 10MB，一个换行都没有
            out.extend(lines.feed(&chunk));
            assert!(
                lines.partial.len() <= MAX_PARTIAL_BYTES,
                "{}",
                lines.partial.len()
            );
        }
        assert_eq!(out.len(), 1, "一整行只发一次");
        assert!(out[0].ends_with('…') && out[0].len() <= MAX_LINE_BYTES + '…'.len_utf8());
        assert_eq!(lines.feed(b"tail of it\nnext\n"), vec!["next"]);
        assert!(lines.finish().is_empty());
    }

    #[test]
    fn a_long_line_is_cut_on_a_char_boundary() {
        let mut out = Vec::new();
        push_line(&mut out, "错".repeat(300).as_bytes());
        assert!(out[0].ends_with('…'));
        assert!(out[0].len() <= MAX_LINE_BYTES + '…'.len_utf8());
    }

    /// 期限收在 1s..=30min 之内，收过要报原值；不传是 5 分钟。
    #[test]
    fn the_timeout_is_clamped_and_says_so() {
        let t = |s: &str| clamp_timeout(&serde_json::from_str(s).unwrap());
        assert_eq!(t("{}"), (DEFAULT_TIMEOUT_MS, None));
        assert_eq!(t(r#"{"timeout_ms":60000}"#), (60_000, None));
        assert_eq!(
            t(r#"{"timeout_ms":36000000}"#),
            (MAX_TIMEOUT_MS, Some(36_000_000))
        );
        assert_eq!(t(r#"{"timeout_ms":5}"#), (MIN_TIMEOUT_MS, Some(5)));
    }

    /// 一批太多行只列最后 [`MAX_LINES_PER_EVENT`] 行，并说清楚省了几行；还要说明不是用户的话。
    #[test]
    fn an_event_lists_the_latest_lines() {
        let watch = Watch {
            id: "job-4".into(),
            description: "errors in deploy.log".into(),
            page: Some("main".into()),
        };
        let batch: Vec<String> = (1..=45).map(|i| format!("line {i}")).collect();
        let text = render_event(&watch, &batch);
        assert!(
            text.starts_with("monitor job-4（errors in deploy.log）的事件"),
            "{text}"
        );
        assert!(text.contains("不是用户发的消息"), "{text}");
        assert!(text.contains("共 45 行，前 5 行没列出"), "{text}");
        assert!(!text.contains("line 5\n"), "{text}");
        assert!(text.ends_with("line 45"), "{text}");
    }
}
