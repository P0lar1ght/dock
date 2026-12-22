//! Workspace tools suite: `specs` / `handles` / `execute_with` dispatch.
//!
//! One capability per sibling dir (`read_file/`, `bash/`, …). Shared arg/path
//! helpers live in [`crate::tools::fs_common`]. Registration stays here so
//! permissions / plan gate / preset allowlists keep using `workspace_tools`.

use crate::tools::bash;
use crate::tools::grep;
use crate::tools::jobs::Jobs;
use crate::tools::read_file;
use crate::tools::search_replace;
use crate::tools::write_file;
use dock_base::types::{ToolCall, ToolResult, ToolSpec};

pub fn specs() -> Vec<ToolSpec> {
    vec![
        read_file::spec(),
        grep::spec(),
        search_replace::spec(),
        bash::spec(),
        write_file::spec(),
    ]
}

pub fn handles(name: &str) -> bool {
    matches!(
        name,
        "read_file" | "grep" | "search_replace" | "bash" | "run_terminal_cmd" | "write_file"
    )
}

#[allow(dead_code)]
pub async fn execute(call: ToolCall) -> ToolResult {
    execute_with(call, || false, || false, None).await
}

pub async fn execute_with(
    call: ToolCall,
    is_cancelled: impl Fn() -> bool + Send + Sync,
    should_yield: impl Fn() -> bool + Send + Sync,
    jobs: Option<&Jobs>,
) -> ToolResult {
    if call.name == "read_file" {
        let (content, images) = read_file::execute(&call.arguments).await;
        return ToolResult {
            call_id: call.id,
            name: call.name,
            content,
            images: crate::tools::tool_images::cap_images(images),
            is_error: false,
        };
    }
    let content = match call.name.as_str() {
        "grep" => grep::run(&call.id, &call.arguments).await,
        "search_replace" => search_replace::run(&call.arguments),
        "bash" | "run_terminal_cmd" => {
            // 哪一页的哪次调用在跑：输出按它推给界面。子代理的页不推（见 `push_tool_output`）。
            let sessions = crate::tools::registry::exec_ctx()
                .and_then(|ctx| ctx.get::<crate::Sessions>(crate::SESSIONS));
            let push = |chunk: u32, delta: String, skipped: u64| {
                if let Some(sessions) = &sessions {
                    sessions.push_tool_output(&call.id, &call.name, chunk, delta, skipped);
                }
            };
            let live = Some(bash::LiveSink { push: &push });
            bash::run_with_yield(&call.arguments, &is_cancelled, &should_yield, jobs, live).await
        }
        "write_file" => write_file::run(&call.arguments),
        other => {
            return ToolResult {
                content: format!("unknown tool: {other}"),
                is_error: true,
                call_id: call.id,
                name: call.name,
                ..Default::default()
            }
        }
    };
    ToolResult {
        call_id: call.id,
        name: call.name,
        content,
        ..Default::default()
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::execute;
    use crate::tools::bash::{self, FOREGROUND_MS_ENV};
    use crate::tools::jobs::Jobs;
    use dock_base::types::ToolCall;

    async fn replace(path: &std::path::Path, old: &str, new: &str, all: bool) -> String {
        let call = ToolCall {
            id: "1".into(),
            name: "search_replace".into(),
            arguments: serde_json::json!({
                "file_path": path,
                "old_string": old,
                "new_string": new,
                "replace_all": all,
            })
            .to_string(),
        };
        execute(call).await.content
    }

    #[tokio::test]
    async fn search_replace_unique_match_succeeds() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("f.txt");
        std::fs::write(&path, "alpha beta gamma").unwrap();
        let out = replace(&path, "alpha", "AAA", false).await;
        assert!(out.contains("updated"), "{out}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "AAA beta gamma");
    }

    /// 原缺陷：`replace_all: false` 且 `old_string` 多处命中时，旧实现
    /// `replacen(..., 1)` **静默改掉第一处**——模型以为改的是自己瞄准的那处，
    /// 实际可能是文件里另一处同名代码。必须报错并回报命中数，且**一个字节都
    /// 不许写**。
    #[tokio::test]
    async fn search_replace_refuses_ambiguous_match_and_leaves_file_untouched() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("f.txt");
        let before = "alpha beta alpha";
        std::fs::write(&path, before).unwrap();
        let out = replace(&path, "alpha", "AAA", false).await;
        assert!(out.contains("Error"), "多处命中必须报错：{out}");
        assert!(
            out.contains("2 次"),
            "要回报命中数，模型才知道该补多少上下文：{out}"
        );
        assert!(out.contains("replace_all"), "要给出逃生舱：{out}");
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            before,
            "报错路径上文件必须原封不动"
        );
    }

    /// 多处命中时 `replace_all: true` 是明示的逃生舱，要全改并说清改了几处。
    #[tokio::test]
    async fn search_replace_all_changes_every_occurrence() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("f.txt");
        std::fs::write(&path, "alpha beta alpha").unwrap();
        let out = replace(&path, "alpha", "AAA", true).await;
        assert!(out.contains("2 处"), "{out}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "AAA beta AAA");
    }

    #[tokio::test]
    async fn search_replace_missing_old_string_errors() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("f.txt");
        std::fs::write(&path, "alpha").unwrap();
        let out = replace(&path, "zzz", "AAA", false).await;
        assert!(out.contains("未在"), "{out}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "alpha");
    }

    /// `workdir` 让模型不必写 `cd x && ...`。
    #[tokio::test]
    async fn bash_runs_in_workdir() {
        let _env = dock_base::test_env::scoped()
            .home()
            .set(FOREGROUND_MS_ENV, "30000");
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("marker.txt"), "x").unwrap();
        let out = bash::run(
            &serde_json::json!({"command": "ls", "workdir": dir.path()}).to_string(),
            &|| false,
            None,
        )
        .await;
        assert!(out.contains("marker.txt"), "{out}");
    }

    /// 不存在的 `workdir` 要直接报错，而不是让命令在一个意外的目录里跑掉。
    #[tokio::test]
    async fn bash_rejects_missing_workdir() {
        let out = bash::run(
            r#"{"command":"echo hi","workdir":"/definitely/not/here"}"#,
            &|| false,
            None,
        )
        .await;
        assert!(out.contains("不是一个已存在的目录"), "{out}");
        assert!(!out.contains("hi"), "命令不该被执行：{out}");
    }

    /// `timeout_ms` 只能收紧：传一个很短的值应该提前收掉并带回已有输出。
    #[tokio::test]
    async fn bash_timeout_ms_tightens_the_budget() {
        let _env = dock_base::test_env::scoped()
            .home()
            .set(FOREGROUND_MS_ENV, "60000");
        let start = std::time::Instant::now();
        let out = bash::run(
            r#"{"command":"echo early; sleep 30","timeout_ms":600}"#,
            &|| false,
            None,
        )
        .await;
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "应按 timeout_ms 收紧，实际 {:?}",
            start.elapsed()
        );
        assert!(out.contains("early"), "超时也要带回已产出的输出：{out}");
    }

    /// `timeout_ms` 不能放宽超过前台预算上限，否则一条命令能把整轮挂住。
    #[tokio::test]
    async fn bash_timeout_ms_cannot_exceed_the_ceiling() {
        let _env = dock_base::test_env::scoped()
            .home()
            .set(FOREGROUND_MS_ENV, "500");
        let start = std::time::Instant::now();
        let jobs = Jobs::new();
        let out = bash::run(
            r#"{"command":"sleep 30","timeout_ms":600000}"#,
            &|| false,
            Some(&jobs),
        )
        .await;
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "不该被放宽到 10 分钟，实际 {:?}",
            start.elapsed()
        );
        assert!(out.contains("转入后台"), "预算到点要转后台：{out}");
    }

    #[tokio::test]
    async fn write_file_creates() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("out.txt");
        let call = ToolCall {
            id: "1".into(),
            name: "write_file".into(),
            arguments: serde_json::json!({
                "target_file": path,
                "contents": "hello",
            })
            .to_string(),
        };
        let out = execute(call).await;
        assert!(out.content.contains("wrote"), "{}", out.content);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "hello");
    }

    #[tokio::test]
    async fn read_file_omitted_limit_caps_at_default() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("big.txt");
        let body: String = (1..=1_050).map(|i| format!("L{i}\n")).collect();
        std::fs::write(&path, &body).unwrap();
        let call = ToolCall {
            id: "1".into(),
            name: "read_file".into(),
            arguments: serde_json::json!({ "target_file": path }).to_string(),
        };
        let out = execute(call).await;
        assert!(
            out.content.contains("1→L1\n"),
            "{}",
            &out.content[..80.min(out.content.len())]
        );
        assert!(
            out.content.contains("truncated"),
            "should note truncation: {}",
            out.content.lines().last().unwrap_or("")
        );
        assert!(
            out.content.contains("offset=1001"),
            "hint next offset: {}",
            out.content.lines().last().unwrap_or("")
        );
        assert!(!out.content.contains("L1050\n"), "must not dump past cap");
    }

    #[tokio::test]
    async fn read_file_explicit_limit_respected() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("f.txt");
        std::fs::write(&path, "a\nb\nc\nd\ne\n").unwrap();
        let call = ToolCall {
            id: "1".into(),
            name: "read_file".into(),
            arguments: serde_json::json!({
                "target_file": path,
                "offset": 2,
                "limit": 2,
            })
            .to_string(),
        };
        let out = execute(call).await;
        assert!(out.content.contains("b\n"), "{}", out.content);
        assert!(out.content.contains("c\n"), "{}", out.content);
        assert!(!out.content.contains("d\n"), "{}", out.content);
        assert!(out.content.contains("offset=4"), "{}", out.content);
    }

    #[tokio::test]
    async fn read_file_small_file_no_truncation_note() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tiny.txt");
        std::fs::write(&path, "only\n").unwrap();
        let call = ToolCall {
            id: "1".into(),
            name: "read_file".into(),
            arguments: serde_json::json!({ "target_file": path }).to_string(),
        };
        let out = execute(call).await;
        assert!(out.content.contains("1→only"), "{}", out.content);
        assert!(!out.content.contains("truncated"), "{}", out.content);
    }

    #[tokio::test]
    async fn read_file_returns_image_for_png() {
        use image::{ImageBuffer, ImageFormat, Rgba};
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("shot.png");
        let img = ImageBuffer::from_pixel(32, 32, Rgba([1u8, 2, 3, 255]));
        let mut buf = std::io::Cursor::new(Vec::new());
        img.write_to(&mut buf, ImageFormat::Png).unwrap();
        std::fs::write(&path, buf.into_inner()).unwrap();
        let args = serde_json::json!({"target_file": path}).to_string();
        let call = ToolCall {
            id: "1".into(),
            name: "read_file".into(),
            arguments: args,
        };
        let result = execute(call).await;
        assert!(
            result.content.contains("Image content included inline"),
            "{}",
            result.content
        );
        assert_eq!(result.images.len(), 1);
        assert_eq!(result.images[0].mime, "image/png");
    }

    /// 前台 bash 的管道死锁：输出超过管道缓冲（64KB）就会把子进程堵死，
    /// 一条 0.1s 的命令要等满整个前台预算再被杀，输出还全丢。
    #[tokio::test]
    async fn bash_large_output_does_not_deadlock() {
        let _env = dock_base::test_env::scoped()
            .home()
            .set(FOREGROUND_MS_ENV, "3000");
        let start = std::time::Instant::now();
        let out = bash::run(
            r#"{"command":"yes OUTLINE0123456789 | head -20000; echo finished"}"#,
            &|| false,
            None,
        )
        .await;
        assert!(
            start.elapsed() < Duration::from_secs(3),
            "0.1s 的命令不该耗满前台预算，实际 {:?}",
            start.elapsed()
        );
        // 200KB 超预算：给模型的只有开头预览（#174），收尾行在落盘的全文里。
        assert!(
            out.len() < 4 * 1024,
            "落盘后只该内联预览：{} 字节",
            out.len()
        );
        let mark = "完整输出已写入：";
        let at = out.find(mark).expect("要给出落盘路径") + mark.len();
        let path = &out[at..at + out[at..].find('。').unwrap()];
        let full = std::fs::read_to_string(path).unwrap();
        assert!(
            full.trim_end().ends_with("finished"),
            "收尾行应保留在全文里：{}",
            &full[full.len().saturating_sub(200)..]
        );
    }

    /// 到了前台预算要把已经产出的输出带回来。旧实现直接 `child.kill()` 后返回
    /// 一句错误字符串，从不读管道，模型什么都拿不到。
    #[tokio::test]
    async fn bash_timeout_keeps_partial_output() {
        let _env = dock_base::test_env::scoped()
            .home()
            .set(FOREGROUND_MS_ENV, "700");
        let jobs = Jobs::new();
        let out = bash::run(
            r#"{"command":"echo early-line; sleep 30"}"#,
            &|| false,
            Some(&jobs),
        )
        .await;
        assert!(
            out.contains("early-line"),
            "超时也要带回已产出的输出：{out}"
        );
        assert!(out.contains("转入后台"), "要说明去向：{out}");
    }

    /// 前台预算到点**不杀进程**，转后台接着跑。
    ///
    /// 旧行为是 kill + 「需要跑完就用 is_background: true 重跑」：那条命令已经跑了
    /// 几分钟，杀掉等于把这几分钟扔了，重跑还要再花同样的时间、大概率再超时一次。
    #[tokio::test]
    async fn bash_timeout_backgrounds_instead_of_killing() {
        let _env = dock_base::test_env::scoped()
            .home()
            .set(FOREGROUND_MS_ENV, "500");
        let jobs = Jobs::new();
        let out = bash::run(
            r#"{"command":"echo before-budget; sleep 1.2; echo after-budget"}"#,
            &|| false,
            Some(&jobs),
        )
        .await;

        // 返回的不是错误：模型看到 `Error:` 会重试或换路子，而它什么都没做错。
        assert!(!out.contains("Error:"), "超时转后台不是错误：{out}");
        assert!(out.contains("before-budget"), "已产出的输出要带回：{out}");
        assert!(out.contains("不要重跑"), "要明说别重跑：{out}");

        // job_id 必须能对上一条还活着的任务，否则这条提示是空头支票。
        let id = out
            .lines()
            .find_map(|l| l.strip_prefix("job_id: "))
            .expect("要给出 job_id")
            .trim()
            .to_string();
        let snap = jobs.snapshot(&id).expect("任务还在表里");
        assert!(!snap.foreground, "转后台后不该再算前台：{id}");

        // 关键：进程没被杀，预算之后的那一行照样产出。
        let mut tail = String::new();
        for _ in 0..60 {
            tokio::time::sleep(Duration::from_millis(100)).await;
            tail = jobs.snapshot(&id).map(|s| s.output).unwrap_or_default();
            if tail.contains("after-budget") {
                break;
            }
        }
        assert!(
            tail.contains("after-budget"),
            "转后台后命令应继续跑完，实际：{tail}"
        );
    }

    /// 模型跑的命令拿得到 `$DOCK_BIN`（Dock 自己这个二进制）：技能脚本靠它调 `dock check`。
    #[tokio::test]
    async fn commands_see_the_dock_binary() {
        let _env = dock_base::test_env::scoped().home();
        crate::tools::jobs::set_dock_bin(std::path::PathBuf::from("/opt/dock/bin/dock"));
        let jobs = Jobs::new();
        let out = bash::run(
            r#"{"command":"echo bin=$DOCK_BIN"}"#,
            &|| false,
            Some(&jobs),
        )
        .await;
        assert!(out.contains("bin=/opt/dock/bin/dock"), "{out}");
    }

    /// 取消（用户按 Esc）仍然是**杀掉**，不是转后台——那是明确要它停。
    #[tokio::test]
    async fn bash_cancel_still_kills() {
        let _env = dock_base::test_env::scoped()
            .home()
            .set(FOREGROUND_MS_ENV, "30000");
        let jobs = Jobs::new();
        // 等命令真的产出了 `started` 再取消。以前按固定 400ms 取消，CI 并行负载下
        // bash 还没跑到 echo 就被杀，带回的输出是空的。
        let out = bash::run(
            r#"{"command":"echo started; sleep 30"}"#,
            &|| jobs.list().iter().any(|s| s.output.contains("started")),
            Some(&jobs),
        )
        .await;
        assert!(
            out.starts_with(dock_base::types::INTERRUPTED_TOOL_RESULT),
            "取消要说明自己是被中断的：{out}"
        );
        assert!(out.contains("可能已经部分执行"), "{out}");
        assert!(out.contains("started"), "已产出的输出仍要带回：{out}");
        assert!(!out.contains("job_id"), "取消不该留下后台任务：{out}");
        assert!(jobs.list().is_empty(), "取消后任务要摘掉");
    }

    /// 插话在等：长命令过了宽限期转后台（不杀），让插话尽快送达。旧实现里插话
    /// 等于取消，这条命令会被杀掉、已做的工作全丢。
    #[tokio::test]
    async fn bash_yields_to_a_steer_by_backgrounding() {
        let _env = dock_base::test_env::scoped()
            .home()
            .set(FOREGROUND_MS_ENV, "30000");
        let jobs = Jobs::new();
        let start = std::time::Instant::now();
        let out = bash::run_with_yield(
            r#"{"command":"echo started; sleep 4; echo after-yield"}"#,
            &|| false,
            &|| true,
            Some(&jobs),
            None,
        )
        .await;
        assert!(
            start.elapsed() < Duration::from_secs(4),
            "过了宽限期就该让路，实际 {:?}",
            start.elapsed()
        );
        assert!(
            out.contains("用户发来了新消息"),
            "要说明为什么转后台：{out}"
        );
        assert!(out.contains("started"), "已产出的输出要带回：{out}");
        let id = out
            .lines()
            .find_map(|l| l.strip_prefix("job_id: "))
            .expect("要给出 job_id")
            .trim()
            .to_string();
        let mut tail = String::new();
        for _ in 0..60 {
            tokio::time::sleep(Duration::from_millis(100)).await;
            tail = jobs.snapshot(&id).map(|s| s.output).unwrap_or_default();
            if tail.contains("after-yield") {
                break;
            }
        }
        assert!(tail.contains("after-yield"), "命令要接着跑完：{tail}");
    }

    /// 宽限期内跑完的命令照常带回结果，不为插话转后台。
    #[tokio::test]
    async fn bash_short_command_finishes_despite_a_steer() {
        let _env = dock_base::test_env::scoped()
            .home()
            .set(FOREGROUND_MS_ENV, "30000");
        let jobs = Jobs::new();
        let out = bash::run_with_yield(
            r#"{"command":"sleep 0.3; echo quick-done"}"#,
            &|| false,
            &|| true,
            Some(&jobs),
            None,
        )
        .await;
        assert!(out.contains("quick-done"), "{out}");
        assert!(!out.contains("job_id"), "短命令不该转后台：{out}");
    }

    /// 没挂 `"jobs"` 服务时不能转后台：本地表随调用一起析构，那个 job_id 没人
    /// 查得到。宁可退回 kill + 诚实报错，也不发空头支票。
    #[tokio::test]
    async fn bash_timeout_without_a_jobs_service_still_kills() {
        let _env = dock_base::test_env::scoped()
            .home()
            .set(FOREGROUND_MS_ENV, "500");
        let out = bash::run(r#"{"command":"echo only-line; sleep 30"}"#, &|| false, None).await;
        assert!(out.contains("only-line"), "已产出的输出要带回：{out}");
        assert!(
            out.contains("超时"),
            "没有可查的任务表就该照实报超时：{out}"
        );
        assert!(!out.contains("job_id"), "不该发无处可查的 job_id：{out}");
    }

    /// 命令跑着时输出一段段推出来（给界面看），按 `chunk` 从 0 起；stderr 也推。结果不变。
    #[tokio::test]
    async fn bash_pushes_output_while_the_command_runs() {
        let _env = dock_base::test_env::scoped()
            .home()
            .set(FOREGROUND_MS_ENV, "30000");
        let jobs = Jobs::new();
        let start = std::time::Instant::now();
        let seen = std::sync::Mutex::new(Vec::<(u32, String, Duration)>::new());
        let push = |chunk: u32, delta: String, _: u64| {
            seen.lock().unwrap().push((chunk, delta, start.elapsed()));
        };
        let out = bash::run_with_yield(
            r#"{"command":"echo ok-1; sleep 0.6; echo ok-2 >&2; sleep 0.6; echo ok-3"}"#,
            &|| false,
            &|| false,
            Some(&jobs),
            Some(bash::LiveSink { push: &push }),
        )
        .await;
        let done = start.elapsed();
        let seen = seen.into_inner().unwrap();
        let chunks: Vec<u32> = seen.iter().map(|s| s.0).collect();
        assert_eq!(chunks, (0..seen.len() as u32).collect::<Vec<_>>());
        let at = |needle: &str| seen.iter().find(|s| s.1.contains(needle)).map(|s| s.2);
        let (first, second) = (at("ok-1").expect("ok-1"), at("ok-2").expect("stderr 也推"));
        assert!(second > first && second < done, "跑着的时候就推：{seen:?}");
        for line in ["ok-1", "ok-2", "ok-3"] {
            assert!(out.contains(line), "结果照常完整：{out}");
        }
    }

    /// 前台命令必须在 `jobs` 里现身，否则 TUI 无处读它的实时输出；
    /// 结束后要摘掉，不能常驻。
    #[tokio::test]
    async fn bash_foreground_shows_live_progress_in_jobs() {
        // 同一进程里别的用例会改 DOCK_BASH_FOREGROUND_MS；不拿这把锁就会被它们的
        // 短预算污染，表现为本用例随机超时。
        let _env = dock_base::test_env::scoped()
            .home()
            .set(FOREGROUND_MS_ENV, "30000");
        let jobs = Jobs::new();
        let run = bash::run(
            r#"{"command":"for i in 1 2 3 4 5 6; do echo tick-$i; sleep 0.2; done"}"#,
            &|| false,
            Some(&jobs),
        );
        let watch = async {
            for _ in 0..60 {
                tokio::time::sleep(Duration::from_millis(50)).await;
                if jobs
                    .list()
                    .iter()
                    .any(|j| j.foreground && j.output.contains("tick-1"))
                {
                    return true;
                }
            }
            false
        };
        let (out, seen) = tokio::join!(run, watch);
        assert!(seen, "前台命令运行期间应能在 jobs 里看到它的实时输出");
        assert!(out.contains("tick-6"), "最终结果要完整：{out}");
        assert!(jobs.list().is_empty(), "前台任务结束后应从表里摘掉");
    }
}
