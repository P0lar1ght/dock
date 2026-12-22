//! `bash` workspace tool (alias `run_terminal_cmd`).

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::tools::fs_common::{bool_field, int_field, parse_args, resolve, str_field};
use crate::tools::jobs::{Jobs, LiveOutput};
use dock_base::types::ToolSpec;

const BASH_PARAMS: &str = r#"{"type":"object","properties":{"command":{"type":"string","description":"The bash command to run."},"description":{"type":"string","description":"5-10 word active-voice summary shown to the user, e.g. \"Show working tree status\"."},"workdir":{"type":"string","description":"Directory to run in, instead of a leading cd. Defaults to the session cwd; relative paths resolve against it, and paths in command then resolve against workdir."},"timeout_ms":{"type":"integer","description":"Foreground wait in ms. Default and cap 300000 (5 min)."},"is_background":{"type":"boolean","description":"Return a job id immediately (dev servers, long builds). You are notified when it exits, so do not poll it."},"sandbox":{"type":"boolean","description":"Leave unset. Set false only to rerun a command the result says the sandbox blocked; that asks the user first."}},"required":["command"]}"#;

const BASH_DESC: &str = "Run a bash command in the workspace and return its output.\n\
- Read-only commands (`ls`, `rg --files`, `git ls-files`, `find`, `git status`/`log`/`diff`, no redirection) run without a permission prompt. Use them to list and find files; `rg --files -g '*.rs'` respects .gitignore, while `find` also walks build output like `target/`.\n\
- For file contents use the dedicated tools: `cat`/`head`/`sed -n` → read_file, `grep`/`rg` content search → grep (skips build output like `target/`), `sed -i` → search_replace. Piping command output into `grep` is fine.\n\
- Each call is a fresh shell: cwd and variables do not persist. Pass workdir instead of `cd`.\n\
- A command that outlives timeout_ms is not killed: it moves to the background and returns a job id plus output so far. Never re-run it. Background jobs notify you when they exit with the exit status and the end of the output; their full output is in a file read_file can read, even while they run. For a notification per matching output line, use monitor. Stop one with kill_task.\n\
- Output over 20KB is saved to a file and only the first 2KB is shown, so the end (exit status, errors) is not. The notice gives the path and the read_file offsets for the rest and for the last lines.";

/// 前台 bash 的阻塞预算。到点把命令**转入后台**并带回已产出的输出
/// （见 [`detach_to_background`]），不是杀掉。
///
/// Grok 这里是 30s（`block_until_ms` 的省略默认值），用意是催模型把长命令交后台。
/// 在本仓库太短：一条 `cargo clippy -p dock-spine` 就 1 分多钟，`cargo test` 全量
/// 更久，30s 到点必然被收掉——模型只能反复「起后台 + 轮询」，多花
/// 的回合比省下的等待贵。放宽到 5 分钟：仍有上限（这一轮挂不死）。覆盖用的 env
/// 对齐 Grok 的 `GROK_MAX_FOREGROUND_BLOCK_MS`。
pub(crate) const FOREGROUND_MS_ENV: &str = "DOCK_BASH_FOREGROUND_MS";
const DEFAULT_FOREGROUND_MS: u64 = 300_000;

fn foreground_budget() -> Duration {
    std::env::var(FOREGROUND_MS_ENV)
        .ok()
        .and_then(|s| s.parse::<u64>().ok())
        .filter(|ms| *ms > 0)
        .map(Duration::from_millis)
        .unwrap_or(Duration::from_millis(DEFAULT_FOREGROUND_MS))
}

/// 本次调用的前台预算：模型传的 `timeout_ms` 优先，但**只能收紧不能放宽**。
///
/// 放宽会让一条命令把整轮挂住；收紧是有用的——模型知道 `cargo check` 该 30s
/// 内回来，超了就是卡住了，早点拿到部分输出比干等五分钟强。
fn call_budget(v: &Value) -> Duration {
    let ceiling = foreground_budget();
    match int_field(v, "timeout_ms").filter(|ms| *ms > 0) {
        Some(ms) => Duration::from_millis(ms as u64).min(ceiling),
        None => ceiling,
    }
}

/// 解析 `workdir`：不传就是会话 cwd，相对路径按会话 cwd 展开；必须是已存在的目录。
///
/// 不传也要显式给出目录：子进程默认继承的是**进程** cwd，而同一进程里的两页
/// 可能在不同项目。
///
/// 不存在就直接报错，而不是让 bash 在一个意外的目录里把命令跑掉——后者会产生
/// 「命令看起来成功了但作用在错误的地方」这种最难查的失败。
fn resolve_workdir(v: &Value) -> Result<Option<PathBuf>, String> {
    let Some(raw) = str_field(v, &["workdir", "cwd"]) else {
        return Ok(Some(crate::session::cwd::current_cwd()));
    };
    let path = resolve(&raw);
    if !path.is_dir() {
        return Err(format!(
            "Error: workdir {} 不是一个已存在的目录",
            path.display()
        ));
    }
    Ok(Some(path))
}

/// 有插话在等（[`crate::TurnControl::request_yield`]）之后，前台命令再给这么久：
/// 一两秒就完的命令照常带回结果，真正的长命令转后台，让插话尽快送达。
pub(crate) const STEER_GRACE: Duration = Duration::from_secs(2);

#[cfg(test)]
pub(crate) async fn run(
    args: &str,
    is_cancelled: &(dyn Fn() -> bool + Send + Sync),
    jobs: Option<&Jobs>,
) -> String {
    run_with_yield(args, is_cancelled, &|| false, jobs, None).await
}

/// 命令跑着时，输出推给界面的间隔。
const LIVE_EVERY: Duration = Duration::from_millis(100);

/// 把前台命令刚产出的输出推给界面（[`crate::SESSION_TOOL_OUTPUT`]）。只推不记：结果照常
/// 由工具返回。
pub(crate) struct LiveSink<'a> {
    /// 收 `(第几段, 正文, 它前面丢了多少字节)`。
    pub push: &'a (dyn Fn(u32, String, u64) + Send + Sync),
}

/// 一次前台命令推输出的进度。
struct LivePush<'a> {
    sink: LiveSink<'a>,
    held: Arc<LiveOutput>,
    chunk: u32,
    last: Option<Instant>,
}

impl LivePush<'_> {
    fn tick(&mut self) {
        if self.last.is_some_and(|t| t.elapsed() < LIVE_EVERY) {
            return;
        }
        if let Some((text, skipped)) = self.held.take() {
            (self.sink.push)(self.chunk, text, skipped);
            self.chunk += 1;
            self.last = Some(Instant::now());
        }
    }
}

/// `should_yield`：插话在等下一个步骤边界。不杀命令——过了 [`STEER_GRACE`] 还没
/// 跑完就转后台（和前台预算到点同一条路），没有可查的任务表就照常等它跑完。
/// `live`：命令跑着时把输出一段段推出去；转后台、停止之后不再推。
pub(crate) async fn run_with_yield(
    args: &str,
    is_cancelled: &(dyn Fn() -> bool + Send + Sync),
    should_yield: &(dyn Fn() -> bool + Send + Sync),
    jobs: Option<&Jobs>,
    live: Option<LiveSink<'_>>,
) -> String {
    let v = parse_args(args);
    let Some(command) = str_field(&v, &["command"]) else {
        return "Error: command is required".into();
    };
    let description = str_field(&v, &["description"]);
    let workdir = match resolve_workdir(&v) {
        Ok(w) => w,
        Err(e) => return e,
    };
    let background = bool_field(&v, "is_background")
        || bool_field(&v, "background")
        || int_field(&v, "block_until_ms") == Some(0);
    // 关卡判了「沙箱里跑」的命令（见 `host::sandbox`）：先包好，包不上就不跑——绝不退回
    // 沙箱外，它是没经过用户确认就放行的。
    let mut sandbox = match crate::host::sandbox::granted_access() {
        Some(access) => match crate::host::sandbox::prepare_command(access, &command) {
            Ok(run) => Some(run),
            Err(e) => return e,
        },
        None => None,
    };
    if background {
        if let Some(jobs) = jobs {
            let id = match sandbox.take() {
                Some(run) => jobs.start_sandboxed(command, description, false, false, workdir, run),
                None => jobs.start_ex_in(command, description, false, workdir),
            };
            return format!(
                "[Command moved to background]\n\n\
                 job_id: {id}\n\
                 {}\n\n\
                 The command is still running in the background. You will be notified when it exits, \
                 so do not poll it: continue with other tasks or end your turn. Stop it with kill_task.",
                output_line(jobs, &id)
            );
        }
    }
    // 前台也走 `Jobs`：同一套并发抽干 + 增量累积 + 输出上限，且 TUI 能在命令
    // 还在跑的时候就读到它的输出（tasks pane / scrollback 都读 JobSnapshot）。
    // 没挂 `"jobs"` 服务时（单测、精简装配）临时起一张本地表，行为完全一致，
    // 只是没人能查它 —— 所以后台请求仍然退回前台执行，不发无处可查的 job_id。
    let local;
    // 有没有**别人能查**的任务表，决定了超时能不能转后台：本地表随本次调用一起
    // 析构，往外发它的 job_id 等于发一张空头支票。
    let collectable = jobs.is_some();
    let jobs = match jobs {
        Some(jobs) => jobs,
        None => {
            local = Jobs::new();
            &local
        }
    };
    let held = Arc::new(LiveOutput::default());
    let id = jobs.start_live(&command, description, workdir, sandbox.take(), held.clone());
    let mut live = live.map(|sink| LivePush {
        sink,
        held,
        chunk: 0,
        last: None,
    });
    let budget = call_budget(&v);
    let start = Instant::now();
    let mut yield_seen: Option<Instant> = None;
    loop {
        // 轮询只读完成位；输出只在真正要返回时取一次，避免每 20ms 白拼一个
        // 最大 20KB 的 String。
        match jobs.is_done(&id) {
            Some(true) => {
                let out = jobs
                    .model_snapshot(&id)
                    .map(|s| s.output)
                    .unwrap_or_default();
                jobs.forget(&id);
                return out;
            }
            // 任务凭空消失：只有我们自己会 forget，正常不会走到。
            None => return "(no output)".into(),
            Some(false) => {}
        }
        if let Some(live) = &mut live {
            live.tick();
        }
        if is_cancelled() {
            // 用户停止了这一轮：杀掉（这是明确要它停），带回已产出的输出。
            let partial = finish_early(jobs, &id, String::new()).await;
            return dock_base::types::interrupted_tool_result(start.elapsed(), &partial);
        }
        if collectable && should_yield() {
            let seen = *yield_seen.get_or_insert_with(Instant::now);
            if seen.elapsed() >= STEER_GRACE {
                return detach_to_background(
                    jobs,
                    &id,
                    format!("用户发来了新消息，已运行 {}", human_budget(start.elapsed())),
                );
            }
        }
        if start.elapsed() >= budget {
            if collectable {
                return detach_to_background(
                    jobs,
                    &id,
                    format!("前台等待 {} 到点", human_budget(budget)),
                );
            }
            // 没有可查的任务表：转后台就成了「还在跑，但你永远拿不到」。退回旧的
            // kill + 说明，宁可诚实地失败。
            return finish_early(
                jobs,
                &id,
                format!(
                    "Error: 命令超时（前台等待 {}）已被终止。\
                     下面是终止前已产出的输出。",
                    human_budget(budget)
                ),
            )
            .await;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// 预算的人读形式。秒级预算用 `{:.0}s` 会把 500ms 印成「0s」，那看着像个 bug。
fn human_budget(budget: Duration) -> String {
    if budget < Duration::from_secs(1) {
        format!("{}ms", budget.as_millis())
    } else {
        format!("{:.0}s", budget.as_secs_f64())
    }
}

/// 前台预算到点、或插话在等：**不杀命令**，把它转成后台任务，带回已产出的
/// 输出与 job_id。`why` 写进抬头的括号里。
///
/// 杀掉再让模型重跑是双重浪费：那几分钟的工作扔了，重跑还要再花同样的时间，
/// 而且大概率再超时一次——`cargo build` 不会因为重跑就变快。命令已经过了权限门、
/// 进程还活着，留着它比杀掉严格更优。
///
/// 这里**不是错误**，所以开头不写 `Error:`：模型看到 `Error:` 的第一反应是重试或
/// 换路子，而这次它什么都没做错，只是命令比预算长。
///
/// 取消（用户按 Esc）仍然走 [`finish_early`] 杀掉——那是明确要它停。
fn detach_to_background(jobs: &Jobs, id: &str, why: String) -> String {
    // 转不动只有一种情况：这一瞬间它自己跑完了。那就当正常完成，别报超时——也
    // 不会有跑完通知（它是在前台跑完的），所以这里必须把完整结果交回。
    if !jobs.detach(id) {
        let out = jobs
            .model_snapshot(id)
            .map(|s| s.output)
            .unwrap_or_default();
        jobs.forget(id);
        return out;
    }
    let out = jobs
        .model_snapshot(id)
        .map(|s| s.output)
        .unwrap_or_default();
    let head = format!(
        "[命令仍在运行，已转入后台]（{why}）\n\n\
         job_id: {id}\n\n\
         {}\n\n\
         进程没有被终止，还在继续跑。不要重跑这条命令。它跑完会通知你（退出码和输出结尾），\
         不用干等：先做别的，或者结束这一轮。要停就用 kill_task。\n\
         下面是转入后台前已产出的输出。",
        output_line(jobs, id)
    );
    if out.trim().is_empty() || out.trim() == "(no output)" {
        head
    } else {
        format!("{head}\n{out}")
    }
}

/// 后台任务的完整输出去哪读：一起就落盘的那个文件，写盘失败时如实说。
fn output_line(jobs: &Jobs, id: &str) -> String {
    match jobs.output_path(id) {
        Some(path) => format!("output: {path} (complete output so far; read it with read_file)"),
        None => "output: the output file could not be created; only the exit notice will show the end of it.".into(),
    }
}

/// 取消的收尾：杀掉命令，把已经产出的输出带回来，再把任务摘掉。
///
/// 旧实现在这里直接 `kill` 后返回一句错误字符串，从不读管道，模型拿不到任何
/// 已完成的工作。
async fn finish_early(jobs: &Jobs, id: &str, reason: String) -> String {
    let _ = jobs.kill(id).await;
    // kill 是发信号，run 任务还要收尾；给它一小段时间把尾巴写完。
    for _ in 0..25 {
        if jobs.is_done(id) != Some(false) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let out = jobs
        .model_snapshot(id)
        .map(|s| s.output)
        .unwrap_or_default();
    jobs.forget(id);
    if out.trim().is_empty() || out.trim() == "(no output)" {
        reason
    } else {
        format!("{reason}\n{out}")
    }
}

pub fn spec() -> ToolSpec {
    ToolSpec {
        name: "bash".into(),
        description: BASH_DESC.into(),
        parameters_json: BASH_PARAMS.into(),
    }
}
