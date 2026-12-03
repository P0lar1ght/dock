//! 后台任务跑完的通知（`job-notify`）：跑完进起它的那一页的信箱，闲着就叫醒那一页；
//! 模型已经拿到结果的不再通知。
//!
//! 以前模型只能拿 `job` 加长 `timeout_ms` 干等：本机 276 个会话里 436 次带等待的
//! `job` 调用，timeout 中位数 240s，124 次等到点还没跑完。有了通知之后它照样主要拿来
//! 干等，所以 `job` 删了：完整输出读 bash 返回的文件，进展用 `monitor` 的逐行事件。

use std::sync::Arc;
use std::time::{Duration, Instant};

use cordis::Context;
use cordis_spine::{
    agent_loop, install_core, job_notify, jobs, tool_jobs, tool_monitor, tool_task, turn,
    workspace_tools, AgentPresets, BoxFuture, JobEnd, JobFinished, Jobs, Llm, LlmOutput, LogEvent,
    LoopHandle, PromptRequest, Sampler, Sessions, StreamDelta, Subagents, TaskConfig, ToolCall,
    Tools, AGENT_LOOP, AGENT_PRESETS, JOBS, JOB_FINISHED, LLM, SESSIONS, SUBAGENTS, TOOLS,
};

/// 什么都不调、只回一句话的模型：这里只看信箱有没有进历史。
struct Quiet;

impl Sampler for Quiet {
    fn sample<'a>(
        &'a self,
        _request: PromptRequest,
        mut on_delta: Box<dyn FnMut(StreamDelta) + Send + 'a>,
    ) -> BoxFuture<'a, LlmOutput> {
        Box::pin(async move {
            on_delta(StreamDelta::Text("ok".into()));
            LlmOutput {
                text: "ok".into(),
                ..LlmOutput::default()
            }
        })
    }
}

struct Harness {
    root: Context,
    tools: Arc<Tools>,
    sub: Arc<Subagents>,
    jobs: Arc<Jobs>,
    _home: tempfile::TempDir,
    _env: cordis_base::test_env::EnvScope,
}

async fn boot() -> Harness {
    // 后台任务一起就写输出文件：别写进本机真的 `~/.dock/tool-output`。
    let env = cordis_base::test_env::scoped().home();
    let root = Context::new();
    install_core(&root).await.unwrap();
    // 带工作区工具（bash）的那张工具表，同 `install_app`。
    root.plugin(workspace_tools(), ())
        .unwrap()
        .wait()
        .await
        .unwrap();
    root.plugin(turn(), ()).unwrap().wait().await.unwrap();
    let home = tempfile::tempdir().unwrap();
    root.provide(AGENT_PRESETS, AgentPresets::load(home.path().to_path_buf()))
        .unwrap();
    root.plugin(tool_task(), TaskConfig::default())
        .unwrap()
        .wait()
        .await
        .unwrap();
    root.plugin(jobs(), ()).unwrap().wait().await.unwrap();
    root.plugin(tool_jobs(), ()).unwrap().wait().await.unwrap();
    root.plugin(tool_monitor(), ())
        .unwrap()
        .wait()
        .await
        .unwrap();
    root.plugin(job_notify(), ()).unwrap().wait().await.unwrap();
    root.provide(LLM, Llm::from_sampler(root.clone(), Arc::new(Quiet)))
        .unwrap();
    root.plugin(agent_loop(), ()).unwrap().wait().await.unwrap();
    Harness {
        tools: root.require::<Tools>(TOOLS).unwrap(),
        sub: root.require::<Subagents>(SUBAGENTS).unwrap(),
        jobs: root.require::<Jobs>(JOBS).unwrap(),
        root,
        _home: home,
        _env: env,
    }
}

/// 一页（`main#N` 或子代理），有自己的会话、这一轮和循环。
async fn page(root: &Context, sessions: impl FnOnce(Context) -> Sessions) -> Context {
    let page = root.isolate(SESSIONS).isolate("turn").isolate(AGENT_LOOP);
    page.provide(SESSIONS, sessions(page.clone())).unwrap();
    page.plugin(turn(), ()).unwrap().wait().await.unwrap();
    page.plugin(agent_loop(), ()).unwrap().wait().await.unwrap();
    page
}

async fn call_on(tools: &Tools, ctx: &Context, name: &str, args: serde_json::Value) -> String {
    tools
        .execute_on(
            ctx,
            ToolCall {
                id: format!("c-{name}"),
                name: name.into(),
                arguments: args.to_string(),
            },
        )
        .await
        .content
}

/// 起一条后台 bash，返回 job id。
async fn background(tools: &Tools, ctx: &Context, command: &str) -> String {
    let out = call_on(
        tools,
        ctx,
        "bash",
        serde_json::json!({ "command": command, "is_background": true }),
    )
    .await;
    assert!(out.contains("notified when it exits"), "{out}");
    job_id(&out)
}

fn job_id(out: &str) -> String {
    out.lines()
        .find_map(|l| l.strip_prefix("job_id: "))
        .unwrap_or_else(|| panic!("没有 job_id：{out}"))
        .trim()
        .to_string()
}

async fn until(what: &str, timeout: Duration, mut cond: impl FnMut() -> bool) {
    let deadline = Instant::now() + timeout;
    while !cond() {
        assert!(Instant::now() < deadline, "等不到：{what}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

async fn finished(jobs: &Jobs, id: &str) {
    until(&format!("{id} 跑完"), Duration::from_secs(10), || {
        jobs.snapshot(id).is_some_and(|s| s.done)
    })
    .await;
}

/// 等过一个攒批窗口（1s）再多给一点：该送的都送进信箱了。
async fn past_the_batch_window() {
    tokio::time::sleep(Duration::from_millis(1600)).await;
}

/// 后台任务跑完：通知进起它的那一页的信箱，并且叫醒那一页（闲着就开一轮）；正文带
/// 退出码和输出结尾，不用模型再去等。
#[tokio::test]
async fn a_finished_background_job_wakes_the_page_that_started_it() {
    let h = boot().await;
    let id = background(&h.tools, &h.root, "echo first-line; echo last-line; exit 3").await;
    until("通知叫醒第 1 页", Duration::from_secs(10), || {
        h.sub.has_parent_notices("main")
    })
    .await;
    let notices = h.sub.drain_parent_notices("main");
    assert_eq!(notices.len(), 1, "{notices:?}");
    let text = &notices[0];
    assert!(
        text.contains(&format!("后台任务 {id} 结束了：exit 3（失败）")),
        "{text}"
    );
    assert!(text.contains("last-line"), "要带输出结尾：{text}");
    assert!(text.contains("不是用户发的消息"), "{text}");
    assert!(text.starts_with("<system-reminder>"), "{text}");
}

/// 后台命令一起就有输出文件：bash 的返回给出路径，跑到一半就能用 read_file 读到已经
/// 产出的部分（`job` 删了，这是看进度的途径）；读了不影响跑完的通知。
#[tokio::test]
async fn a_background_commands_output_file_is_readable_while_it_runs() {
    let h = boot().await;
    let out = call_on(
        &h.tools,
        &h.root,
        "bash",
        serde_json::json!({ "command": "echo early; sleep 0.8; echo late", "is_background": true }),
    )
    .await;
    let path = out
        .lines()
        .find_map(|l| l.strip_prefix("output: "))
        .and_then(|l| l.split(" (").next())
        .unwrap_or_else(|| panic!("没给输出文件：{out}"))
        .to_string();
    until("文件里出现 early", Duration::from_secs(5), || {
        std::fs::read_to_string(&path).is_ok_and(|s| s.contains("early"))
    })
    .await;
    assert!(!std::fs::read_to_string(&path).unwrap().contains("late"));
    until("跑完的通知", Duration::from_secs(10), || {
        h.sub.has_parent_notices("main")
    })
    .await;
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "early\nlate\n");
}

/// 起一个 monitor，返回 job id。
async fn monitor(h: &Harness, command: &str, timeout_ms: Option<u64>) -> String {
    let mut args = serde_json::json!({ "command": command, "description": "test watch" });
    if let Some(ms) = timeout_ms {
        args["timeout_ms"] = ms.into();
    }
    let out = call_on(&h.tools, &h.root, "monitor", args).await;
    assert!(out.contains("Monitor started"), "{out}");
    job_id(&out)
}

/// 收 `main` 的信箱直到 `done` 满足或超时，返回收到的全部正文。
async fn collect_until(
    h: &Harness,
    timeout: Duration,
    done: impl Fn(&[String]) -> bool,
) -> Vec<String> {
    let deadline = Instant::now() + timeout;
    let mut got = Vec::new();
    while !done(&got) {
        assert!(Instant::now() < deadline, "等不到想要的通知：{got:?}");
        got.extend(h.sub.drain_parent_notices("main"));
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    got
}

/// monitor 的 stdout 每一行是一个事件，边跑边送、叫醒那一页；退出通知只说怎么结束的，
/// 不再把这些行贴一遍。以前每行只记在任务上，跑完才通知一次。
#[tokio::test]
async fn a_monitor_pushes_each_line_as_it_happens() {
    let h = boot().await;
    let id = monitor(
        &h,
        "echo ready; sleep 0.6; echo 'ERROR boom' >&1; echo hidden >&2",
        None,
    )
    .await;
    let first = collect_until(&h, Duration::from_secs(5), |got| !got.is_empty()).await;
    assert!(
        first[0].contains(&format!("monitor {id}（test watch）的事件"))
            && first[0].contains("ready"),
        "{first:?}"
    );
    assert!(!first[0].contains("ERROR"), "第二行还没打出来：{first:?}");
    let rest = collect_until(&h, Duration::from_secs(10), |got| {
        got.iter().any(|t| t.contains("后台 monitor"))
    })
    .await;
    let event = rest
        .iter()
        .find(|t| t.contains("ERROR boom"))
        .expect("第二行的事件");
    assert!(!event.contains("hidden"), "stderr 不是事件：{event}");
    let exit = rest.iter().find(|t| t.contains("后台 monitor")).unwrap();
    assert!(exit.contains("exit 0"), "{exit}");
    assert!(
        exit.contains("已经作为事件送过") && !exit.contains("\nERROR boom"),
        "事件不该在退出通知里重贴：{exit}"
    );
}

/// 每个 monitor 都会到期：到点停掉，发一条「到了 timeout_ms」的通知。以前 `timeout_ms`
/// 只印在返回里，从来没生效。
#[tokio::test]
async fn a_monitor_expires_at_its_timeout() {
    let h = boot().await;
    let started = Instant::now();
    let id = monitor(&h, "sleep 30", Some(1_000)).await;
    let got = collect_until(&h, Duration::from_secs(8), |got| !got.is_empty()).await;
    assert!(
        got[0].contains(&format!("后台 monitor {id} 到了 timeout_ms")),
        "{got:?}"
    );
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "{:?}",
        started.elapsed()
    );
    finished(&h.jobs, &id).await;
}

/// 刷屏的 monitor 被停掉，并说清楚为什么、怎么改；不再另发一条「被停掉了」。
#[tokio::test]
async fn a_flooding_monitor_is_stopped() {
    let h = boot().await;
    let id = monitor(&h, "while true; do echo spam; sleep 0.002; done", None).await;
    let got = collect_until(&h, Duration::from_secs(10), |got| {
        got.iter().any(|t| t.contains("已经停掉"))
    })
    .await;
    finished(&h.jobs, &id).await;
    past_the_batch_window().await;
    let later = h.sub.drain_parent_notices("main");
    assert!(
        !later.iter().chain(&got).any(|t| t.contains("被停掉了")),
        "停它的那条就是交代：{got:?} {later:?}"
    );
}

/// 模型自己 `kill_task` 停的：它知道，不发通知。
#[tokio::test]
async fn a_job_the_model_killed_is_not_announced() {
    let h = boot().await;
    let id = background(&h.tools, &h.root, "sleep 30").await;
    let out = call_on(
        &h.tools,
        &h.root,
        "kill_task",
        serde_json::json!({ "job_id": id }),
    )
    .await;
    assert!(out.contains("killed"), "{out}");
    finished(&h.jobs, &id).await;
    past_the_batch_window().await;
    assert!(h.sub.drain_parent_notices("main").is_empty());
}

/// 别处停掉的（任务面板）：模型不知道，送进信箱，但不为它叫醒这一页。
#[tokio::test]
async fn a_job_stopped_elsewhere_is_delivered_without_waking() {
    let h = boot().await;
    let id = background(&h.tools, &h.root, "sleep 30").await;
    assert!(h.jobs.kill(&id).await.contains("killed"));
    finished(&h.jobs, &id).await;
    past_the_batch_window().await;
    assert!(!h.sub.has_parent_notices("main"), "被停掉的不该叫醒");
    let notices = h.sub.drain_parent_notices("main");
    assert_eq!(notices.len(), 1, "{notices:?}");
    assert!(notices[0].contains("被停掉了"), "{}", notices[0]);
}

/// 前台等到点转入后台的命令：模型拿到的只是半截输出，跑完要通知它剩下的。
#[tokio::test]
async fn a_command_moved_to_the_background_announces_its_end() {
    let h = boot().await;
    let out = call_on(
        &h.tools,
        &h.root,
        "bash",
        serde_json::json!({ "command": "echo before; sleep 1; echo after-detach", "timeout_ms": 300 }),
    )
    .await;
    assert!(out.contains("已转入后台"), "{out}");
    assert!(out.contains("跑完会通知你"), "{out}");
    let id = job_id(&out);
    until("跑完的通知", Duration::from_secs(10), || {
        h.sub.has_parent_notices("main")
    })
    .await;
    let notices = h.sub.drain_parent_notices("main");
    assert!(notices[0].contains(&id), "{notices:?}");
    assert!(notices[0].contains("after-detach"), "{notices:?}");
}

/// 前台命令照常跑完：结果已经随调用交回，不再通知。
#[tokio::test]
async fn a_foreground_command_is_not_announced() {
    let h = boot().await;
    let out = call_on(
        &h.tools,
        &h.root,
        "bash",
        serde_json::json!({ "command": "echo fg" }),
    )
    .await;
    assert!(out.contains("fg"), "{out}");
    past_the_batch_window().await;
    assert!(h.sub.drain_parent_notices("main").is_empty());
}

/// 前后脚跑完的几条攒成一次：叫醒时信箱里两条都在，那一页只开一轮。没有攒批时
/// 第一条一到就叫醒，第二条要么夹在那一轮中间、要么再叫醒一轮。
#[tokio::test]
async fn jobs_finishing_close_together_arrive_together() {
    let h = boot().await;
    let a = background(&h.tools, &h.root, "sleep 0.1; echo a").await;
    let b = background(&h.tools, &h.root, "sleep 0.5; echo b").await;
    until("叫醒", Duration::from_secs(10), || {
        h.sub.has_parent_notices("main")
    })
    .await;
    let notices = h.sub.drain_parent_notices("main");
    assert_eq!(notices.len(), 2, "两条要一起到：{notices:?}");
    assert!(notices.iter().any(|n| n.contains(&a)), "{notices:?}");
    assert!(notices.iter().any(|n| n.contains(&b)), "{notices:?}");
}

/// 分页（`main#2`）起的：通知进那一页，第 1 页看不到；那一页的信箱轮把它写进历史。
#[tokio::test]
async fn a_tabs_job_reports_to_that_tab() {
    let h = boot().await;
    let tab = page(&h.root, |ctx| Sessions::tab(ctx, 2)).await;
    let id = background(&h.tools, &tab, "echo from-tab").await;
    until("通知进第 2 页", Duration::from_secs(10), || {
        h.sub.has_parent_notices("main#2")
    })
    .await;
    assert!(!h.sub.has_parent_notices("main"), "不该落到第 1 页");

    let handle = tab.require::<LoopHandle>(AGENT_LOOP).unwrap();
    handle.continue_mailbox().await.unwrap();
    let reminded = |ctx: &Context| {
        ctx.require::<Sessions>(SESSIONS)
            .unwrap()
            .events()
            .iter()
            .any(|e| matches!(e, LogEvent::SystemReminder(t) if t.contains(&id)))
    };
    assert!(reminded(&tab), "要进第 2 页的历史");
    assert!(!reminded(&h.root), "第 1 页的历史里不该有");
}

/// 子代理起的：通知按它的身份进信箱、不叫醒（子代理只由父级叫醒），它下一次采样带上。
#[tokio::test]
async fn a_subagents_job_waits_for_its_next_step() {
    let h = boot().await;
    let child = page(&h.root, |ctx| Sessions::isolated_as(ctx, "child-jobtest")).await;
    let id = background(&h.tools, &child, "echo from-child").await;
    finished(&h.jobs, &id).await;
    past_the_batch_window().await;
    assert!(
        !h.sub.has_parent_notices("child-jobtest"),
        "子代理不该被叫醒"
    );
    assert!(!h.sub.has_parent_notices("main"), "也不该落到第 1 页");

    let handle = child.require::<LoopHandle>(AGENT_LOOP).unwrap();
    handle.run("go on").await.unwrap();
    let got = child
        .require::<Sessions>(SESSIONS)
        .unwrap()
        .events()
        .iter()
        .any(|e| matches!(e, LogEvent::SystemReminder(t) if t.contains(&id)));
    assert!(got, "子代理下一次采样要带上它起的任务的通知");
}

/// 不是在哪一页的一轮里起的任务（没有归属）：没有哪个模型在等它，不通知。
#[tokio::test]
async fn a_job_without_a_page_is_not_announced() {
    let h = boot().await;
    let id = h.jobs.start("echo orphan");
    finished(&h.jobs, &id).await;
    past_the_batch_window().await;
    assert!(h.sub.drain_parent_notices("main").is_empty());
}

/// 跑完事件本身（别的插件也能听）：带归属和怎么结束的。
#[tokio::test]
async fn the_finished_event_carries_the_page_and_the_end() {
    let h = boot().await;
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let _listen = h
        .root
        .on(JOB_FINISHED, move |done: &JobFinished| {
            let _ = tx.send(done.clone());
        })
        .unwrap();
    let id = background(&h.tools, &h.root, "exit 0").await;
    let done = tokio::time::timeout(Duration::from_secs(10), rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(done.id, id);
    assert_eq!(done.owner.as_deref(), Some("main"));
    assert_eq!(done.end, JobEnd::Exited(0));
}

/// 后台任务跟着会话走：起它的那段会话换走了，它跑完的通知不进这一页的信箱（这一页现在是
/// 别的会话）；那段会话恢复回来时，替它收着的通知再送进来。以前按页投递，旧会话的任务
/// 结果会串进新会话。
#[tokio::test]
async fn a_finished_job_reports_to_its_own_session_after_a_switch() {
    let h = boot().await;
    let sessions = h.root.require::<Sessions>(SESSIONS).unwrap();
    sessions.attach_disk();
    sessions.append(cordis_spine::LogEvent::User("会话 A".into()));
    let session_a = sessions.live_session_id();
    assert!(!session_a.is_empty(), "落盘会话要有 id");
    let id = background(&h.tools, &h.root, "sleep 0.3; echo from-session-a").await;

    // 换到会话 B：A 归档、这一页清空成新会话。
    sessions.archive_current();
    sessions.clear();
    assert_ne!(sessions.live_session_id(), session_a);
    finished(&h.jobs, &id).await;
    past_the_batch_window().await;
    let leaked = h.sub.drain_parent_notices("main");
    assert!(
        !leaked.iter().any(|t| t.contains(&id)),
        "会话 A 的任务结果串进了会话 B：{leaked:?}"
    );

    // 回到会话 A：替它收着的那条送进来。
    assert!(sessions.restore(&session_a), "会话 A 恢复得回来");
    let delivered = h.sub.drain_parent_notices("main");
    assert!(
        delivered
            .iter()
            .any(|t| t.contains(&id) && t.contains("from-session-a")),
        "回到会话 A 时该收到它的任务结果：{delivered:?}"
    );
}

/// 判成「会话不在场、先收着」到真的收下之间，那段会话正好被换回了这一页（`restore`
/// 已经送过一遍收着的通知）。收下时要再认一次，当场送进来；以前它会一直收着，
/// 直到下一次换会话才送到。
#[tokio::test]
async fn a_notice_held_just_after_its_session_came_back_is_delivered() {
    let h = boot().await;
    let sessions = h.root.require::<Sessions>(SESSIONS).unwrap();
    sessions.attach_disk();
    sessions.append(cordis_spine::LogEvent::User("会话 A".into()));
    let session_a = sessions.live_session_id();
    assert!(!session_a.is_empty(), "落盘会话要有 id");
    // 会话 A 正显示在 main 上（restore 已经跑完）；这时才轮到把通知收下。
    h.sub.hold_job_notice(
        &h.root,
        &session_a,
        "job-late",
        "后台任务 job-late 跑完了".into(),
    );
    let delivered = h.sub.drain_parent_notices("main");
    assert!(
        delivered.iter().any(|t| t.contains("job-late")),
        "会话已经回到 main，这条该当场送到：{delivered:?}"
    );
}
