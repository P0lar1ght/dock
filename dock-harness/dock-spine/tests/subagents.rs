//! Mode-directory roster + one continuable spawn tool: a child runs a turn,
//! parks idle, accepts `send_message`, and pushes a turn-end notice to the
//! parent.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use cordis::Context;
use dock_spine::{
    agent_loop, blocked_tool_message, install_without_llm, tool_task, turn, AgentPresets,
    BoxFuture, ChildLogEvent, Llm, LlmOutput, LogEvent, PromptRequest, Sampler, Sessions,
    StreamDelta, SubagentChanged, Subagents, TaskConfig, ToolCall, Tools, AGENT_LOOP,
    AGENT_PRESETS, COMPACT, LLM, SESSIONS, SESSION_CHILD_EVENT, SETTINGS, STEER_REMINDER,
    SUBAGENTS, SUBAGENT_CHANGED, TOOLS,
};
use tokio::sync::Notify;

struct Harness {
    root: Context,
    _home: tempfile::TempDir,
}

struct LastUser;

impl Sampler for LastUser {
    fn sample<'a>(
        &'a self,
        request: PromptRequest,
        mut on_delta: Box<dyn FnMut(StreamDelta) + Send + 'a>,
    ) -> BoxFuture<'a, LlmOutput> {
        Box::pin(async move {
            let text = last_user(&request.history);
            if !text.is_empty() {
                on_delta(StreamDelta::Text(text.clone()));
            }
            LlmOutput {
                text,
                ..LlmOutput::default()
            }
        })
    }
}

/// 每轮回一长段（历史攒起来才有压缩的意义），压缩摘要回一段够门槛但更短的。
struct ChattySummary;

impl Sampler for ChattySummary {
    fn sample<'a>(
        &'a self,
        request: PromptRequest,
        mut on_delta: Box<dyn FnMut(StreamDelta) + Send + 'a>,
    ) -> BoxFuture<'a, LlmOutput> {
        Box::pin(async move {
            let raw = last_user(&request.history);
            // 摘要请求的最后一条用户消息是那段很长的摘要提示 ⇒ 回一段摘要（要够
            // 500 字符的门槛，但比原文短 —— 真模型写出来的摘要就是这样）。
            let text = if raw.len() > 200 {
                "摘要".repeat(300)
            } else {
                "回".repeat(2000)
            };
            on_delta(StreamDelta::Text(text.clone()));
            LlmOutput {
                text,
                ..LlmOutput::default()
            }
        })
    }
}

struct Gate {
    started: AtomicBool,
    release: Notify,
}

struct GatedLastUser {
    gate: Arc<Gate>,
    first: AtomicBool,
}

impl Sampler for GatedLastUser {
    fn sample<'a>(
        &'a self,
        request: PromptRequest,
        mut on_delta: Box<dyn FnMut(StreamDelta) + Send + 'a>,
    ) -> BoxFuture<'a, LlmOutput> {
        let gate = self.gate.clone();
        let wait = self.first.swap(false, Ordering::SeqCst);
        Box::pin(async move {
            if wait {
                let notified = gate.release.notified();
                gate.started.store(true, Ordering::SeqCst);
                notified.await;
            }
            let text = last_user(&request.history);
            if !text.is_empty() {
                on_delta(StreamDelta::Text(text.clone()));
            }
            LlmOutput {
                text,
                ..LlmOutput::default()
            }
        })
    }
}

fn last_user(history: &[LogEvent]) -> String {
    history
        .iter()
        .rev()
        .find_map(|e| match e {
            LogEvent::User(text) => Some(text.text.clone()),
            _ => None,
        })
        .unwrap_or_default()
}

async fn boot(sampler: Arc<dyn Sampler>) -> Harness {
    boot_with(sampler, TaskConfig::default()).await
}

async fn boot_with(sampler: Arc<dyn Sampler>, cfg: TaskConfig) -> Harness {
    let root = Context::new();
    install_without_llm(&root).await.unwrap();
    root.plugin(turn(), ()).unwrap().wait().await.unwrap();
    let home = tempfile::tempdir().unwrap();
    root.provide(AGENT_PRESETS, AgentPresets::load(home.path().to_path_buf()))
        .unwrap();
    root.plugin(tool_task(), cfg).unwrap().wait().await.unwrap();
    root.provide(LLM, Llm::from_sampler(root.clone(), sampler))
        .unwrap();
    root.plugin(agent_loop(), ()).unwrap().wait().await.unwrap();
    let _ = root.require::<dock_spine::LoopHandle>(AGENT_LOOP).unwrap();
    Harness { root, _home: home }
}

fn parse_id(text: &str) -> String {
    text.lines()
        .find_map(|l| l.trim().strip_prefix("agent_id:"))
        .map(|s| s.trim().to_string())
        .unwrap_or_else(|| panic!("no agent_id in {text}"))
}

async fn spawn_bg(tools: &Tools, prompt: &str, subagent_type: &str) -> String {
    let started = tools
        .execute(ToolCall {
            id: "t0".into(),
            name: "task".into(),
            arguments: serde_json::json!({
                "prompt": prompt,
                "description": "spawn test",
                "subagent_type": subagent_type,
                "run_in_background": true,
            })
            .to_string(),
        })
        .await;
    assert!(
        started.content.contains("Subagent started in background")
            && started.content.contains("send_message")
            && started.content.contains("do not poll")
            && !started.content.contains("job_ids"),
        "{}",
        started.content
    );
    parse_id(&started.content)
}

async fn wait_idle(sub: &Subagents, id: &str) -> dock_spine::SubagentSnap {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        if let Some(s) = sub.snapshot(id) {
            if !s.running() {
                return s;
            }
        }
        if tokio::time::Instant::now() >= deadline {
            panic!("subagent {id} still running");
        }
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
}

async fn wait_running(sub: &Subagents, id: &str) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        if sub.snapshot(id).is_some_and(|s| s.running()) {
            return;
        }
        if tokio::time::Instant::now() >= deadline {
            panic!("subagent {id} never started");
        }
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
}

async fn wait_output_contains(sub: &Subagents, id: &str, needle: &str) -> String {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        if let Some(s) = sub.snapshot(id) {
            if s.output.contains(needle) && !s.running() {
                return s.output;
            }
        }
        if tokio::time::Instant::now() >= deadline {
            let got = sub.snapshot(id).map(|s| s.output).unwrap_or_default();
            panic!("timeout waiting for {needle:?} in {got:?}");
        }
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
}

#[tokio::test]
async fn unknown_type_lists_roster() {
    let h = boot(Arc::new(LastUser)).await;
    let tools = h.root.require::<Tools>(TOOLS).unwrap();
    let out = tools
        .execute(ToolCall {
            id: "bad".into(),
            name: "task".into(),
            arguments: r#"{"prompt":"x","description":"bad type","subagent_type":"not-a-type"}"#
                .into(),
        })
        .await;
    assert!(
        out.content.contains("Unknown subagent type") && out.content.contains("explore"),
        "{}",
        out.content
    );
}

/// 页面用的是 warden（9 个汉字角色），根还是默认的 code —— 磁盘上没有
/// `roster.yml` 时根就停在默认预设（`load_inner` 的 `current` 回落）。
///
/// `task` 的 enum 按**页面**给（`reload_roster` 也一样），但 spawn 的校验跑在
/// 协调器的后台 task 里：tokio 的 task-local 传不进那个 task，于是退回根，
/// 根的 code 只剩三个通用角色 —— 汉字角色一律 "Unknown subagent type"。
#[tokio::test]
async fn spawn_validates_against_the_calling_pages_roster() {
    let h = boot(Arc::new(LastUser)).await;
    // 页面按**服务名**隔离（`Tabs::mount_page` 就是这么做的），于是它有自己那份
    // `agentPresets`：根是 code，页面是 warden。
    let page = h.root.isolate(AGENT_PRESETS);
    let page_presets = h
        .root
        .require::<AgentPresets>(AGENT_PRESETS)
        .unwrap()
        .fork();
    page_presets.pin("warden").unwrap();
    page.provide(AGENT_PRESETS, page_presets).unwrap();

    let tools = h.root.require::<Tools>(TOOLS).unwrap();
    let out = tools
        .execute_on(
            &page,
            ToolCall {
                id: "t0".into(),
                name: "task".into(),
                arguments: serde_json::json!({
                    "prompt": "观察",
                    "description": "观 观察",
                    "subagent_type": "观",
                    "run_in_background": true,
                })
                .to_string(),
            },
        )
        .await;
    assert!(
        !out.content.contains("Unknown subagent type"),
        "spawn must validate against the calling page's roster: {}",
        out.content
    );
}

/// 空闲满 TTL 的角色会被回收（`list_agents` 不再列它，`send_message` 报 is done），
/// 对话留在盘上，可以 `resume_from` 复活。
#[tokio::test]
async fn an_idle_role_is_swept_after_the_ttl() {
    let h = boot(Arc::new(LastUser)).await;
    let tools = h.root.require::<Tools>(TOOLS).unwrap();
    let sub = h.root.require::<Subagents>(SUBAGENTS).unwrap();
    let id = spawn_bg(&tools, "hello child", "explore").await;
    wait_idle(&sub, &id).await;
    let swept = sub.sweep_idle(Duration::ZERO);
    assert_eq!(swept, vec![id.clone()], "普通角色空闲到期要回收");
    assert!(sub.snapshot(&id).unwrap().done);
}

/// `keep_alive: true` 的角色不参与回收清扫：观察者要整场会话保持可继续。
#[tokio::test]
async fn a_keep_alive_role_survives_the_idle_sweep() {
    let h = boot(Arc::new(LastUser)).await;
    let home = &h._home;
    std::fs::create_dir_all(home.path().join("solo").join("agents")).unwrap();
    std::fs::write(
        home.path().join("solo").join("agent.yml"),
        "name: 独\ntools:\n  - task\n  - send_message\n  - list_agents\n  - interrupt_agent\n",
    )
    .unwrap();
    std::fs::write(
        home.path().join("solo").join("agents").join("obs.yml"),
        "name: 观察\nkeep_alive: true\ntools:\n  - task\n",
    )
    .unwrap();
    let presets = h.root.require::<AgentPresets>(AGENT_PRESETS).unwrap();
    presets.resync();
    presets.apply("solo").unwrap();

    let tools = h.root.require::<Tools>(TOOLS).unwrap();
    let sub = h.root.require::<Subagents>(SUBAGENTS).unwrap();
    let id = spawn_bg(&tools, "hello child", "obs").await;
    wait_idle(&sub, &id).await;
    let swept = sub.sweep_idle(Duration::ZERO);
    assert!(swept.is_empty(), "keep_alive 角色不该被回收：{swept:?}");
    assert!(!sub.snapshot(&id).unwrap().done);
}

/// 子代理跑完一步之后，快照里的占用就是对它自己那份会话直接估算的结果 —— 面板上
/// 的数和真正触发压缩的那个数必须是同一个。
#[tokio::test]
async fn a_child_reports_its_own_context_usage() {
    let h = boot(Arc::new(LastUser)).await;
    let home = &h._home;
    std::fs::create_dir_all(home.path().join("solo").join("agents")).unwrap();
    std::fs::write(
        home.path().join("solo").join("agent.yml"),
        "name: 独\ntools:\n  - task\n  - send_message\n",
    )
    .unwrap();
    std::fs::write(
        home.path().join("solo").join("agents").join("obs.yml"),
        "name: 观察\ntools:\n  - task\n",
    )
    .unwrap();
    let presets = h.root.require::<AgentPresets>(AGENT_PRESETS).unwrap();
    presets.resync();
    presets.apply("solo").unwrap();

    let tools = h.root.require::<Tools>(TOOLS).unwrap();
    let sub = h.root.require::<Subagents>(SUBAGENTS).unwrap();
    let id = spawn_bg(&tools, "hello child", "obs").await;
    wait_idle(&sub, &id).await;

    let usage = sub.context_usage(&id).expect("跑完一步要算出占用");
    let base = sub.context_base(&id).expect("固定前缀");
    let sessions = sub.child_sessions(&id).expect("它自己的会话");
    // 假上游不报用量 ⇒ 没有锚点 ⇒ 占用就是「固定前缀 + 历史估算」。这里手算，
    // 不拿生产代码自己跟自己比。
    assert_eq!(dock_spine::anchor_tokens(&sessions), None, "假上游不报用量");
    let expected = base.system_tokens
        + base.tools_tokens
        + base.images_tokens
        + dock_spine::history_tokens(&sessions);
    assert_eq!(usage.used, expected, "占用 = 固定前缀 + 历史估算");
    assert_eq!(usage.window, 128_000, "窗口取模型配置的值");
    assert_eq!(usage.compact_at, 108_800, "门槛是窗口的 85%");
}

/// 子代理那行要带它实际在用的模型与推理强度：父会话的 settings，workflow 的
/// `agent(model:)` 覆写优先。
#[tokio::test]
async fn a_child_reports_its_model_and_effort() {
    let h = boot(Arc::new(LastUser)).await;
    let settings = dock_spine::AppSettings::new("test-model");
    settings.set_effort("high");
    h.root.provide(SETTINGS, settings).unwrap();
    let home = &h._home;
    std::fs::create_dir_all(home.path().join("solo").join("agents")).unwrap();
    std::fs::write(
        home.path().join("solo").join("agent.yml"),
        "name: 独\ntools:\n  - task\n",
    )
    .unwrap();
    std::fs::write(
        home.path().join("solo").join("agents").join("obs.yml"),
        "name: 观察\ntools:\n  - task\n",
    )
    .unwrap();
    let presets = h.root.require::<AgentPresets>(AGENT_PRESETS).unwrap();
    presets.resync();
    presets.apply("solo").unwrap();

    let tools = h.root.require::<Tools>(TOOLS).unwrap();
    let sub = h.root.require::<Subagents>(SUBAGENTS).unwrap();
    let id = spawn_bg(&tools, "hello child", "obs").await;
    wait_idle(&sub, &id).await;

    let snap = sub.snapshot(&id).unwrap();
    assert_eq!(
        snap.model.as_deref(),
        Some("test-model"),
        "跟着父会话的模型"
    );
    assert_eq!(snap.effort.as_deref(), Some("high"), "跟着父会话的推理强度");
}

/// 子代理压缩之后，占用确实变小，而且推了一次 `subagent/updated`。
#[tokio::test]
async fn a_compacted_child_reports_a_smaller_usage() {
    let h = boot(Arc::new(ChattySummary)).await;
    h.root
        .plugin(dock_spine::compact(), ())
        .unwrap()
        .wait()
        .await
        .unwrap();
    let home = &h._home;
    std::fs::create_dir_all(home.path().join("solo").join("agents")).unwrap();
    std::fs::write(
        home.path().join("solo").join("agent.yml"),
        "name: 独\ntools:\n  - task\n  - send_message\n",
    )
    .unwrap();
    std::fs::write(
        home.path().join("solo").join("agents").join("obs.yml"),
        "name: 观察\ntools:\n  - task\n",
    )
    .unwrap();
    let presets = h.root.require::<AgentPresets>(AGENT_PRESETS).unwrap();
    presets.resync();
    presets.apply("solo").unwrap();

    let tools = h.root.require::<Tools>(TOOLS).unwrap();
    let sub = h.root.require::<Subagents>(SUBAGENTS).unwrap();
    let (changed, _child_events) = record_subagent_events(&h.root);
    let id = spawn_bg(&tools, "hello child", "obs").await;
    wait_idle(&sub, &id).await;
    // 再聊两句：历史攒起来才有压缩的意义。
    for n in 0..2 {
        tools
            .execute(ToolCall {
                id: format!("m{n}"),
                name: "send_message".into(),
                arguments: serde_json::json!({ "agent_id": id, "message": "再说一句" }).to_string(),
            })
            .await;
        wait_idle(&sub, &id).await;
    }
    let before = sub.context_usage(&id).expect("跑完一步要算出占用").used;

    // 手动压缩它自己的会话（隔离一个 ctx，免得动到父会话）。
    let sessions = sub.child_sessions(&id).expect("它自己的会话");
    let ctx = h.root.isolate("sessions");
    ctx.provide(SESSIONS, sessions.clone()).unwrap();
    let compact = ctx.require::<dock_spine::Compact>(COMPACT).unwrap();
    compact.run_on(&ctx, None).await.unwrap();

    // 压缩之后重算：占用变小，而且推了一次 `subagent/updated`。子代理这会儿是
    // 停着的，状态没变 —— 这次推送只能来自占用变了。
    let pushed_before = changed.lock().unwrap().len();
    let usage = sub.refresh_context(&id).expect("能重算");
    assert!(
        usage.used < before,
        "压缩后占用要变小：{before} -> {}",
        usage.used
    );
    assert!(
        changed.lock().unwrap().len() > pushed_before,
        "压缩后要推一次 subagent/updated"
    );
}

/// 常驻孩子不回收，得有个数上限：同一页派太多常驻角色，超过上限的那个按普通孩子算
/// （照常回收），别让一页堆成一片。
#[tokio::test]
async fn keep_alive_children_are_capped_per_parent() {
    let h = boot(Arc::new(LastUser)).await;
    let home = &h._home;
    std::fs::create_dir_all(home.path().join("solo").join("agents")).unwrap();
    std::fs::write(
        home.path().join("solo").join("agent.yml"),
        "name: 独\ntools:\n  - task\n  - send_message\n  - list_agents\n  - interrupt_agent\n",
    )
    .unwrap();
    std::fs::write(
        home.path().join("solo").join("agents").join("obs.yml"),
        "name: 观察\nkeep_alive: true\ntools:\n  - task\n",
    )
    .unwrap();
    let presets = h.root.require::<AgentPresets>(AGENT_PRESETS).unwrap();
    presets.resync();
    presets.apply("solo").unwrap();

    let tools = h.root.require::<Tools>(TOOLS).unwrap();
    let sub = h.root.require::<Subagents>(SUBAGENTS).unwrap();
    let mut ids = Vec::new();
    for _ in 0..9 {
        let id = spawn_bg(&tools, "hello child", "obs").await;
        wait_idle(&sub, &id).await;
        ids.push(id);
    }
    let swept = sub.sweep_idle(Duration::ZERO);
    assert_eq!(
        swept,
        vec![ids[8].clone()],
        "过了上限的那个按普通孩子回收，前八个常驻留着"
    );
}

#[tokio::test]
async fn empty_roster_with_task_allowed_errors() {
    let h = boot(Arc::new(LastUser)).await;
    let home = &h._home;
    std::fs::write(
        home.path().join("solo.yml"),
        "name: 独\ntools:\n  - task\n  - send_message\n  - list_agents\n  - interrupt_agent\n",
    )
    .unwrap();
    let presets = h.root.require::<AgentPresets>(AGENT_PRESETS).unwrap();
    presets.resync();
    presets.apply("solo").unwrap();
    let tools = h.root.require::<Tools>(TOOLS).unwrap();
    let out = tools
        .execute(ToolCall {
            id: "m0".into(),
            name: "task".into(),
            arguments: r#"{"prompt":"x","description":"none"}"#.into(),
        })
        .await;
    assert!(out.content.contains("no subagents"), "{}", out.content);
}

#[tokio::test]
async fn task_schema_drops_the_unimplemented_params() {
    let h = boot(Arc::new(LastUser)).await;
    let tools = h.root.require::<Tools>(TOOLS).unwrap();
    let spec = tools
        .specs_for_model()
        .into_iter()
        .find(|s| s.name == "task")
        .expect("task spec");
    let v: serde_json::Value = serde_json::from_str(&spec.parameters_json).unwrap();
    let props = v["properties"].as_object().unwrap();
    for gone in ["cwd", "isolation", "model"] {
        assert!(!props.contains_key(gone), "{gone} should not be advertised");
    }
    for kept in [
        "prompt",
        "description",
        "subagent_type",
        "run_in_background",
        "resume_from",
        "reload_roster",
    ] {
        assert!(props.contains_key(kept), "{kept} missing from the schema");
    }
    assert_eq!(
        v["required"],
        serde_json::json!(["prompt", "description"]),
        "schema required-set must match what the tool enforces"
    );
    // The roster is closed to this mode's agents/ ids.
    assert!(
        v["properties"]["subagent_type"]["enum"].is_array(),
        "subagent_type must carry the live roster enum"
    );
}

#[tokio::test]
async fn explore_overlay_blocks_write_file() {
    let h = boot(Arc::new(LastUser)).await;
    let def = h
        .root
        .require::<AgentPresets>(AGENT_PRESETS)
        .unwrap()
        .subagent("explore")
        .expect("shipped explore");
    let child = h.root.isolate("agentPresets");
    child
        .provide(
            AGENT_PRESETS,
            AgentPresets::overlay(def.to_preset("explore")),
        )
        .unwrap();
    let tools = h.root.require::<Tools>(TOOLS).unwrap();
    let blocked = tools
        .execute_on(
            &child,
            ToolCall {
                id: "w".into(),
                name: "write_file".into(),
                arguments: r#"{"target_file":"x.rs","contents":"nope"}"#.into(),
            },
        )
        .await;
    assert_eq!(blocked.content, blocked_tool_message());
    let allowed = tools
        .execute_on(
            &child,
            ToolCall {
                id: "r".into(),
                name: "read_file".into(),
                arguments: r#"{"target_file":"README.md"}"#.into(),
            },
        )
        .await;
    assert_ne!(allowed.content, blocked_tool_message());
}

#[tokio::test]
async fn queued_followup_is_next_turn_without_envelope() {
    let h = boot(Arc::new(LastUser)).await;
    let tools = h.root.require::<Tools>(TOOLS).unwrap();
    let sub = h.root.require::<Subagents>(SUBAGENTS).unwrap();
    let id = spawn_bg(&tools, "FIRST_TURN", "general-purpose").await;
    wait_idle(&sub, &id).await;
    let ack = sub.send_message(&id, "QUEUED_FOLLOWUP", false).unwrap();
    assert!(
        ack.contains("queued") && ack.contains("idle") && ack.contains("starting now"),
        "{ack}"
    );
    let out = wait_output_contains(&sub, &id, "QUEUED_FOLLOWUP").await;
    assert!(!out.contains("主代理在你工作期间发来消息"), "{out}");
}

#[tokio::test(flavor = "multi_thread")]
async fn queued_waits_until_current_turn_ends() {
    let gate = Arc::new(Gate {
        started: AtomicBool::new(false),
        release: Notify::new(),
    });
    let h = boot(Arc::new(GatedLastUser {
        gate: gate.clone(),
        first: AtomicBool::new(true),
    }))
    .await;
    let tools = h.root.require::<Tools>(TOOLS).unwrap();
    let sub = h.root.require::<Subagents>(SUBAGENTS).unwrap();
    let id = spawn_bg(&tools, "FIRST_TURN", "general-purpose").await;
    wait_flag(&gate.started).await;
    wait_running(&sub, &id).await;
    let ack = sub.send_message(&id, "QUEUED_FOLLOWUP", false).unwrap();
    assert!(
        ack.contains("queued") && ack.contains("running") && ack.contains("next step"),
        "{ack}"
    );
    assert!(
        sub.snapshot(&id).unwrap().running(),
        "queued must not cancel the in-flight turn"
    );
    gate.release.notify_waiters();
    let out = wait_output_contains(&sub, &id, "QUEUED_FOLLOWUP").await;
    assert!(!out.contains("主代理在你工作期间发来消息"), "{out}");
}

/// 用户在子代理跑着时发话：作为插话在下一个步骤边界并进这一轮，不取消、不
/// 另起一轮。旧实现取消这一轮、再用「主代理在你工作期间发来消息」的信封重开
/// （话是用户说的，信封还说错了人）。
#[tokio::test(flavor = "multi_thread")]
async fn urgent_while_running_joins_the_turn_as_a_steer() {
    let gate = Arc::new(Gate {
        started: AtomicBool::new(false),
        release: Notify::new(),
    });
    let h = boot(Arc::new(GatedLastUser {
        gate: gate.clone(),
        first: AtomicBool::new(true),
    }))
    .await;
    let tools = h.root.require::<Tools>(TOOLS).unwrap();
    let sub = h.root.require::<Subagents>(SUBAGENTS).unwrap();
    let id = spawn_bg(&tools, "FIRST_TURN", "general-purpose").await;
    wait_flag(&gate.started).await;
    wait_running(&sub, &id).await;
    let ack = sub.send_message(&id, "STEER_NOW", true).unwrap();
    assert!(
        ack.contains("urgent") && ack.contains("running") && ack.contains("next step"),
        "{ack}"
    );
    assert!(sub.snapshot(&id).unwrap().running(), "插话不该让这一轮停下");
    gate.release.notify_waiters();
    let out = wait_output_contains(&sub, &id, "STEER_NOW").await;
    assert!(!out.contains("主代理在你工作期间发来消息"), "{out}");
    let events = sub.events(&id);
    let at = events
        .iter()
        .position(|e| matches!(e, LogEvent::User(t) if t == "STEER_NOW"))
        .expect("插话要落进孩子的日志");
    assert!(
        matches!(&events[at - 1], LogEvent::SystemReminder(t) if t == STEER_REMINDER),
        "{events:?}"
    );
    assert!(
        matches!(&events[at - 2], LogEvent::LlmStream(o) if o.text.contains("FIRST_TURN")),
        "被插话的那次采样要完整保留：{events:?}"
    );
    assert!(
        !events[at..].iter().any(|e| matches!(e, LogEvent::PreStep)),
        "插话不是新的一轮：{events:?}"
    );
}

#[tokio::test]
async fn urgent_while_idle_is_plain_next_turn() {
    let h = boot(Arc::new(LastUser)).await;
    let tools = h.root.require::<Tools>(TOOLS).unwrap();
    let sub = h.root.require::<Subagents>(SUBAGENTS).unwrap();
    let id = spawn_bg(&tools, "FIRST_TURN", "general-purpose").await;
    wait_idle(&sub, &id).await;
    let ack = sub.send_message(&id, "STEER_IDLE", true).unwrap();
    assert!(
        ack.contains("urgent") && ack.contains("idle") && ack.contains("starting now"),
        "{ack}"
    );
    assert!(
        !ack.contains("queued as the next turn"),
        "idle urgent must not reuse the queued ack: {ack}"
    );
    let out = wait_output_contains(&sub, &id, "STEER_IDLE").await;
    assert!(!out.contains("主代理在你工作期间发来消息"), "{out}");
}

#[tokio::test(flavor = "multi_thread")]
async fn interrupt_keeps_queued_inbox() {
    let gate = Arc::new(Gate {
        started: AtomicBool::new(false),
        release: Notify::new(),
    });
    let h = boot(Arc::new(GatedLastUser {
        gate: gate.clone(),
        first: AtomicBool::new(true),
    }))
    .await;
    let tools = h.root.require::<Tools>(TOOLS).unwrap();
    let sub = h.root.require::<Subagents>(SUBAGENTS).unwrap();
    let id = spawn_bg(&tools, "FIRST_TURN", "general-purpose").await;
    wait_flag(&gate.started).await;
    sub.send_message(&id, "AFTER_INTERRUPT", false).unwrap();
    let msg = sub.interrupt_agent(&id);
    assert!(msg.contains("interrupt requested"), "{msg}");
    gate.release.notify_waiters();
    let out = wait_output_contains(&sub, &id, "AFTER_INTERRUPT").await;
    assert!(!out.contains("主代理在你工作期间发来消息"), "{out}");
}

#[tokio::test]
async fn interrupt_idle_is_noop_not_a_wake() {
    let h = boot(Arc::new(LastUser)).await;
    let tools = h.root.require::<Tools>(TOOLS).unwrap();
    let sub = h.root.require::<Subagents>(SUBAGENTS).unwrap();
    let id = spawn_bg(&tools, "FIRST_TURN", "general-purpose").await;
    wait_idle(&sub, &id).await;
    let msg = sub.interrupt_agent(&id);
    assert!(msg.contains("already idle"), "{msg}");
    assert!(msg.contains("send_message"), "{msg}");
    assert!(sub.snapshot(&id).unwrap().idle);
}

/// The point of the merge: a background child's turn end reaches the parent
/// without any polling.
#[tokio::test]
async fn background_turn_end_pushes_notice_with_output() {
    let h = boot(Arc::new(LastUser)).await;
    let tools = h.root.require::<Tools>(TOOLS).unwrap();
    let sub = h.root.require::<Subagents>(SUBAGENTS).unwrap();
    let id = spawn_bg(&tools, "FIRST_TURN", "general-purpose").await;
    wait_idle(&sub, &id).await;
    let notices = sub.drain_parent_notices("main");
    assert!(
        notices.iter().any(|t| t.contains(&id)
            && t.contains("FIRST_TURN")
            && t.contains("finished its turn and is idle")),
        "{notices:?}"
    );
}

/// A foreground spawn hands the result back inline, so the same completion
/// must not also queue a notice.
#[tokio::test]
async fn foreground_spawn_consumes_its_own_notice() {
    let h = boot(Arc::new(LastUser)).await;
    let tools = h.root.require::<Tools>(TOOLS).unwrap();
    let sub = h.root.require::<Subagents>(SUBAGENTS).unwrap();
    let out = tools
        .execute(ToolCall {
            id: "fg".into(),
            name: "task".into(),
            arguments: serde_json::json!({
                "prompt": "INLINE_RESULT",
                "description": "foreground",
                "subagent_type": "general-purpose",
                "run_in_background": false,
            })
            .to_string(),
        })
        .await;
    assert!(out.content.contains("INLINE_RESULT"), "{}", out.content);
    assert!(out.content.contains("<subagent_meta>"), "{}", out.content);
    let notices = sub.drain_parent_notices("main");
    assert!(
        !notices
            .iter()
            .any(|t| t.contains("finished its turn and is idle")),
        "the inline result already carried this completion: {notices:?}"
    );
}

/// Stop cancels the session's children; the next prompt re-opens spawns.
#[tokio::test(flavor = "multi_thread")]
async fn cancel_all_stops_children() {
    let gate = Arc::new(Gate {
        started: AtomicBool::new(false),
        release: Notify::new(),
    });
    let h = boot(Arc::new(GatedLastUser {
        gate: gate.clone(),
        first: AtomicBool::new(true),
    }))
    .await;
    let tools = h.root.require::<Tools>(TOOLS).unwrap();
    let sub = h.root.require::<Subagents>(SUBAGENTS).unwrap();
    let id = spawn_bg(&tools, "FIRST_TURN", "general-purpose").await;
    wait_flag(&gate.started).await;
    wait_running(&sub, &id).await;
    sub.cancel_all();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while !sub.snapshot(&id).is_some_and(|s| s.cancelled || s.done) {
        assert!(
            tokio::time::Instant::now() < deadline,
            "cancel_all did not stop {id}"
        );
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    gate.release.notify_waiters();
}

/// `/new`（任何客户端发的）要收掉这一页还在跑的子代理，再放开派生——以前只有
/// 终端自己的 `/new` 这么做，从 GUI / 网关开新会话时旧会话的子代理接着跑。
#[tokio::test(flavor = "multi_thread")]
async fn new_session_command_stops_this_pages_children() {
    let gate = Arc::new(Gate {
        started: AtomicBool::new(false),
        release: Notify::new(),
    });
    let h = boot(Arc::new(GatedLastUser {
        gate: gate.clone(),
        first: AtomicBool::new(true),
    }))
    .await;
    for p in [dock_spine::slash(), dock_spine::session_commands()] {
        h.root.plugin(p, ()).unwrap().wait().await.unwrap();
    }
    let tools = h.root.require::<Tools>(TOOLS).unwrap();
    let sub = h.root.require::<Subagents>(SUBAGENTS).unwrap();
    let id = spawn_bg(&tools, "FIRST_TURN", "general-purpose").await;
    wait_flag(&gate.started).await;
    wait_running(&sub, &id).await;

    let slash = h
        .root
        .require::<dock_spine::Slash>(dock_spine::SLASH)
        .unwrap();
    assert_eq!(
        slash.run(&h.root, "new", "").await,
        Some(dock_spine::SlashOutcome::Applied("已开始新会话".into()))
    );
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while !sub.snapshot(&id).is_some_and(|s| s.cancelled || s.done) {
        assert!(
            tokio::time::Instant::now() < deadline,
            "/new did not stop {id}"
        );
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    gate.release.notify_waiters();
    // 新会话里还能派子代理：取消时关上的派生闸门要重新打开。
    let again = spawn_bg(&tools, "SECOND", "general-purpose").await;
    assert_ne!(again, id);
}

/// 只卡住最后一条用户消息含 `needle` 的那一次采样（只卡一次）。用来让孩子的
/// **第二轮**停在半路：第一轮就被取消的孩子直接回收、不发通知，测不到信箱。
struct GateOn {
    needle: &'static str,
    gate: Arc<Gate>,
    armed: AtomicBool,
}

impl Sampler for GateOn {
    fn sample<'a>(
        &'a self,
        request: PromptRequest,
        mut on_delta: Box<dyn FnMut(StreamDelta) + Send + 'a>,
    ) -> BoxFuture<'a, LlmOutput> {
        let gate = self.gate.clone();
        let text = last_user(&request.history);
        let wait = text.contains(self.needle) && self.armed.swap(false, Ordering::SeqCst);
        Box::pin(async move {
            if wait {
                let notified = gate.release.notified();
                gate.started.store(true, Ordering::SeqCst);
                notified.await;
            }
            if !text.is_empty() {
                on_delta(StreamDelta::Text(text.clone()));
            }
            LlmOutput {
                text,
                ..LlmOutput::default()
            }
        })
    }
}

/// 这一页现在这段会话的历史里，有没有提到孩子 `id` 的信箱提醒。
fn page_history_mentions(ctx: &Context, id: &str) -> bool {
    ctx.require::<Sessions>(SESSIONS)
        .unwrap()
        .events()
        .iter()
        .any(|e| matches!(e, LogEvent::SystemReminder(t) if t.contains(id)))
}

/// 一页上先有一段归档的会话 B、再开一段会话 A，返回落盘目录守卫。
/// `/resume` 会把 A 归档、把 B 恢复到同一页（页身份仍是 `main`）。
fn two_sessions_on_page_one(h: &Harness, home: &std::path::Path) -> dock_base::test_env::EnvScope {
    let dock_home = home.join("dock-home");
    std::fs::create_dir_all(&dock_home).unwrap();
    let env = dock_base::test_env::scoped()
        .set("DOCK_HOME", &dock_home)
        .cwd(home);
    let sessions = h.root.require::<Sessions>(SESSIONS).unwrap();
    sessions.attach_disk();
    sessions.append(LogEvent::User("会话 B".into()));
    sessions.archive_current();
    sessions.clear();
    sessions.append(LogEvent::User("会话 A".into()));
    env
}

/// `/resume` 换走了这一页的会话，旧会话派的孩子要跟 `/new` 一样收掉：不然它
/// 接着跑，结果送进的是恢复出来的那段会话。
#[tokio::test(flavor = "multi_thread")]
async fn resume_command_stops_the_old_sessions_children() {
    let gate = Arc::new(Gate {
        started: AtomicBool::new(false),
        release: Notify::new(),
    });
    let h = boot(Arc::new(GatedLastUser {
        gate: gate.clone(),
        first: AtomicBool::new(true),
    }))
    .await;
    for p in [dock_spine::slash(), dock_spine::session_commands()] {
        h.root.plugin(p, ()).unwrap().wait().await.unwrap();
    }
    let home = tempfile::tempdir().unwrap();
    let _env = two_sessions_on_page_one(&h, home.path());
    let tools = h.root.require::<Tools>(TOOLS).unwrap();
    let sub = h.root.require::<Subagents>(SUBAGENTS).unwrap();
    let id = spawn_bg(&tools, "A 派的活", "general-purpose").await;
    wait_flag(&gate.started).await;
    wait_running(&sub, &id).await;

    let slash = h
        .root
        .require::<dock_spine::Slash>(dock_spine::SLASH)
        .unwrap();
    assert_eq!(
        slash.run(&h.root, "resume", "").await,
        Some(dock_spine::SlashOutcome::Applied("已恢复上次会话".into()))
    );
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    let stopped = loop {
        if sub.snapshot(&id).is_some_and(|s| s.cancelled || s.done) {
            break true;
        }
        if tokio::time::Instant::now() >= deadline {
            break false;
        }
        tokio::time::sleep(Duration::from_millis(15)).await;
    };
    gate.release.notify_waiters();
    assert!(stopped, "/resume 换了会话，旧会话的孩子 {id} 还在跑");
}

/// 子代理认的父级是页身份（`main`），不是会话：`/resume` 之后旧会话孩子的回合
/// 结束通知会进恢复出来的会话 B 的历史。
#[tokio::test(flavor = "multi_thread")]
async fn an_old_sessions_child_does_not_report_into_the_resumed_session() {
    let gate = Arc::new(Gate {
        started: AtomicBool::new(false),
        release: Notify::new(),
    });
    let h = boot(Arc::new(GatedLastUser {
        gate: gate.clone(),
        first: AtomicBool::new(true),
    }))
    .await;
    for p in [dock_spine::slash(), dock_spine::session_commands()] {
        h.root.plugin(p, ()).unwrap().wait().await.unwrap();
    }
    let home = tempfile::tempdir().unwrap();
    let _env = two_sessions_on_page_one(&h, home.path());
    let tools = h.root.require::<Tools>(TOOLS).unwrap();
    let sub = h.root.require::<Subagents>(SUBAGENTS).unwrap();
    let id = spawn_bg(&tools, "A 派的活", "general-purpose").await;
    wait_flag(&gate.started).await;
    wait_running(&sub, &id).await;

    let slash = h
        .root
        .require::<dock_spine::Slash>(dock_spine::SLASH)
        .unwrap();
    slash.run(&h.root, "resume", "").await;
    gate.release.notify_waiters();
    // 通知在孩子停下（空闲 / 收掉）之前就写进信箱了。
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while sub.snapshot(&id).is_some_and(|s| s.running()) {
        assert!(tokio::time::Instant::now() < deadline, "{id} 没停下");
        tokio::time::sleep(Duration::from_millis(15)).await;
    }

    let page = h
        .root
        .require::<dock_spine::LoopHandle>(AGENT_LOOP)
        .unwrap();
    page.continue_mailbox().await.unwrap();
    let history = h.root.require::<Sessions>(SESSIONS).unwrap().events();
    assert!(
        history
            .iter()
            .any(|e| matches!(e, LogEvent::User(t) if t.text == "会话 B")),
        "这一页现在应是恢复出来的会话 B：{history:?}"
    );
    assert!(
        !page_history_mentions(&h.root, &id),
        "会话 A 的孩子 {id} 的通知进了会话 B：{history:?}"
    );
}

/// 旧会话里空闲的孩子：`/new` 之后新会话的 `list_agents` 看不到它、`send_message`
/// 发不到、也复活不了；`/resume` 回到派它的那段会话，从落盘的对话接着聊。
#[tokio::test]
async fn an_idle_child_stays_with_its_session_across_new_and_resume() {
    let home = tempfile::tempdir().unwrap();
    let dock_home = home.path().join("dock-home");
    std::fs::create_dir_all(&dock_home).unwrap();
    let _env = dock_base::test_env::scoped()
        .set("DOCK_HOME", &dock_home)
        .cwd(home.path());
    let h = boot(Arc::new(LastUser)).await;
    for p in [dock_spine::slash(), dock_spine::session_commands()] {
        h.root.plugin(p, ()).unwrap().wait().await.unwrap();
    }
    let sessions = h.root.require::<Sessions>(SESSIONS).unwrap();
    sessions.attach_disk();
    sessions.append(LogEvent::User("会话 A".into()));
    let tools = h.root.require::<Tools>(TOOLS).unwrap();
    let sub = h.root.require::<Subagents>(SUBAGENTS).unwrap();
    let id = spawn_bg(&tools, "A 派的活", "explore").await;
    wait_idle(&sub, &id).await;
    let listed = call_on(&tools, &h.root, "list_agents", serde_json::json!({})).await;
    assert!(listed.contains(&id), "旧会话里列得到：{listed}");

    let slash = h
        .root
        .require::<dock_spine::Slash>(dock_spine::SLASH)
        .unwrap();
    slash.run(&h.root, "new", "").await;
    let listed = call_on(&tools, &h.root, "list_agents", serde_json::json!({})).await;
    assert!(
        !listed.contains(&id),
        "新会话不该列出旧会话的孩子：{listed}"
    );
    assert!(
        !sub.list().iter().any(|s| s.id == id),
        "宿主的子代理列表里也不该有它"
    );
    let sent = call_on(
        &tools,
        &h.root,
        "send_message",
        serde_json::json!({"agent_id": id, "message": "还在吗"}),
    )
    .await;
    assert!(
        sent.contains("not delivered"),
        "新会话发不到旧会话的孩子：{sent}"
    );
    assert!(
        sub.revive(&h.root, &id, "接着说").is_err(),
        "新会话复活不了旧会话的孩子"
    );

    // 回到会话 A：从它的落盘目录接着聊同一个 id。
    sessions.append(LogEvent::User("会话 B".into()));
    assert_eq!(
        slash.run(&h.root, "resume", "").await,
        Some(dock_spine::SlashOutcome::Applied("已恢复上次会话".into()))
    );
    assert!(sessions
        .events()
        .iter()
        .any(|e| matches!(e, LogEvent::User(t) if t.text == "会话 A")));
    sub.revive(&h.root, &id, "接着说").unwrap();
    wait_output_contains(&sub, &id, "接着说").await;
    let listed = call_on(&tools, &h.root, "list_agents", serde_json::json!({})).await;
    assert!(listed.contains(&id), "回到会话 A 又列得到：{listed}");
}

/// 孩子跑完第一轮停在空闲，父级 `send_message` 把它叫起来跑第二轮，第二轮的
/// 采样卡在 `gate` 上。返回 harness、孩子 id、斜杠服务。
async fn child_in_its_second_turn(gate: Arc<Gate>) -> (Harness, String, Arc<dock_spine::Slash>) {
    let h = boot(Arc::new(GateOn {
        needle: "SECOND_TURN",
        gate: gate.clone(),
        armed: AtomicBool::new(true),
    }))
    .await;
    for p in [dock_spine::slash(), dock_spine::session_commands()] {
        h.root.plugin(p, ()).unwrap().wait().await.unwrap();
    }
    let tools = h.root.require::<Tools>(TOOLS).unwrap();
    let sub = h.root.require::<Subagents>(SUBAGENTS).unwrap();
    let id = spawn_bg(&tools, "FIRST_TURN", "general-purpose").await;
    wait_idle(&sub, &id).await;
    // 第一轮的通知旧会话自己取走了。
    h.root
        .require::<dock_spine::LoopHandle>(AGENT_LOOP)
        .unwrap()
        .continue_mailbox()
        .await
        .unwrap();
    assert!(page_history_mentions(&h.root, &id), "旧会话收到第一轮通知");

    let sent = call_on(
        &tools,
        &h.root,
        "send_message",
        serde_json::json!({"agent_id": id, "message": "SECOND_TURN"}),
    )
    .await;
    assert!(sent.contains(&id), "{sent}");
    wait_flag(&gate.started).await;
    wait_running(&sub, &id).await;
    let slash = h
        .root
        .require::<dock_spine::Slash>(dock_spine::SLASH)
        .unwrap();
    (h, id, slash)
}

/// 在 2 秒内等孩子被标成取消 / 收掉；等不到返回 false（调用方先放行采样再断言，
/// 免得卡住的采样拖住测试进程）。
async fn stops_within(sub: &Subagents, id: &str, limit: Duration) -> bool {
    let deadline = tokio::time::Instant::now() + limit;
    loop {
        if sub.snapshot(id).is_some_and(|s| s.cancelled || s.done) {
            return true;
        }
        if tokio::time::Instant::now() >= deadline {
            return false;
        }
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
}

/// `/new` 要收掉的不只是第一轮的孩子：被 `send_message` 叫起来的后续轮同样属于
/// 旧会话。原有的 `new_session_command_stops_this_pages_children` 只测了第一轮。
#[tokio::test(flavor = "multi_thread")]
async fn new_session_command_stops_a_child_in_a_later_turn() {
    let gate = Arc::new(Gate {
        started: AtomicBool::new(false),
        release: Notify::new(),
    });
    let (h, id, slash) = child_in_its_second_turn(gate.clone()).await;
    let sub = h.root.require::<Subagents>(SUBAGENTS).unwrap();
    assert_eq!(
        slash.run(&h.root, "new", "").await,
        Some(dock_spine::SlashOutcome::Applied("已开始新会话".into()))
    );
    let stopped = stops_within(&sub, &id, Duration::from_secs(2)).await;
    gate.release.notify_waiters();
    assert!(stopped, "/new 没收掉第二轮里的孩子 {id}");
}

/// 停止按钮（`cancel_session` 按页收孩子）同样要停得住后续轮的孩子。
#[tokio::test(flavor = "multi_thread")]
async fn stop_cancels_a_child_in_a_later_turn() {
    let gate = Arc::new(Gate {
        started: AtomicBool::new(false),
        release: Notify::new(),
    });
    let (h, id, _slash) = child_in_its_second_turn(gate.clone()).await;
    let sub = h.root.require::<Subagents>(SUBAGENTS).unwrap();
    sub.cancel_session("main");
    let stopped = stops_within(&sub, &id, Duration::from_secs(2)).await;
    gate.release.notify_waiters();
    assert!(stopped, "停止没收掉第二轮里的孩子 {id}");
}

/// 子代理认的父级是页身份（`main`），不是会话：`/new` 之后旧会话孩子那一轮的
/// 回合结束通知照样投进这一页，落进新会话的历史。
#[tokio::test(flavor = "multi_thread")]
async fn an_old_sessions_child_does_not_report_into_the_new_session() {
    let gate = Arc::new(Gate {
        started: AtomicBool::new(false),
        release: Notify::new(),
    });
    let (h, id, slash) = child_in_its_second_turn(gate.clone()).await;
    let sub = h.root.require::<Subagents>(SUBAGENTS).unwrap();
    slash.run(&h.root, "new", "").await;
    gate.release.notify_waiters();
    // 通知在孩子停下（空闲 / 收掉）之前就写进信箱了。
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while sub.snapshot(&id).is_some_and(|s| s.running()) {
        assert!(tokio::time::Instant::now() < deadline, "{id} 没停下");
        tokio::time::sleep(Duration::from_millis(15)).await;
    }

    h.root
        .require::<dock_spine::LoopHandle>(AGENT_LOOP)
        .unwrap()
        .continue_mailbox()
        .await
        .unwrap();
    let history = h.root.require::<Sessions>(SESSIONS).unwrap().events();
    assert!(
        !page_history_mentions(&h.root, &id),
        "旧会话的孩子 {id} 的通知进了新会话：{history:?}"
    );
}

/// An idle child frees its concurrent slot: with a limit of 1, the second
/// spawn must start once the first parks.
#[tokio::test]
async fn idle_child_does_not_hold_the_concurrency_slot() {
    let h = boot_with(
        Arc::new(LastUser),
        TaskConfig {
            limits: dock_spine::SubagentLimits {
                max_concurrent: 1,
                ..Default::default()
            },
            ..TaskConfig::default()
        },
    )
    .await;
    let tools = h.root.require::<Tools>(TOOLS).unwrap();
    let sub = h.root.require::<Subagents>(SUBAGENTS).unwrap();
    let first = spawn_bg(&tools, "FIRST", "general-purpose").await;
    wait_idle(&sub, &first).await;
    let second = spawn_bg(&tools, "SECOND", "general-purpose").await;
    wait_output_contains(&sub, &second, "SECOND").await;
}

async fn wait_flag(flag: &AtomicBool) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        if flag.load(Ordering::SeqCst) {
            return;
        }
        if tokio::time::Instant::now() >= deadline {
            panic!("sampler never started");
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

fn subagent_type_enum(tools: &Tools) -> Vec<String> {
    let spec = tools
        .specs_for_model()
        .into_iter()
        .find(|s| s.name == "task")
        .expect("task spec");
    let v: serde_json::Value = serde_json::from_str(&spec.parameters_json).unwrap();
    v["properties"]["subagent_type"]["enum"]
        .as_array()
        .cloned()
        .unwrap_or_default()
        .iter()
        .filter_map(|x| x.as_str().map(str::to_string))
        .collect()
}

#[tokio::test]
async fn reload_roster_picks_up_new_yml() {
    let h = boot(Arc::new(LastUser)).await;
    let tools = h.root.require::<Tools>(TOOLS).unwrap();
    let before = tools
        .execute(ToolCall {
            id: "r0".into(),
            name: "task".into(),
            arguments: r#"{"reload_roster":true}"#.into(),
        })
        .await;
    assert!(
        before.content.contains("explore") && !before.content.contains("- review"),
        "{}",
        before.content
    );
    assert!(
        !subagent_type_enum(&tools).iter().any(|id| id == "review"),
        "{:?}",
        subagent_type_enum(&tools)
    );

    std::fs::create_dir_all(h._home.path().join("code").join("agents")).unwrap();
    std::fs::write(
        h._home
            .path()
            .join("code")
            .join("agents")
            .join("review.yml"),
        "name: 评审\ndescription: 审 diff\ntools:\n  - read_file\n",
    )
    .unwrap();

    let after = tools
        .execute(ToolCall {
            id: "r1".into(),
            name: "task".into(),
            arguments: r#"{"reload_roster":true}"#.into(),
        })
        .await;
    assert!(
        after.content.contains("review") && after.content.contains("评审"),
        "{}",
        after.content
    );
    let ids = subagent_type_enum(&tools);
    assert!(ids.iter().any(|id| id == "review"), "{ids:?}");
    assert!(ids.iter().any(|id| id == "explore"), "{ids:?}");
}

/// A context that executes tools as child `id` would: its own isolated
/// session (so the caller identity is the child's id) and its role's preset.
fn child_ctx(h: &Harness, id: &str, role: &str) -> Context {
    let def = h
        .root
        .require::<AgentPresets>(AGENT_PRESETS)
        .unwrap()
        .subagent(role)
        .unwrap();
    let child = h.root.isolate("sessions").isolate("agentPresets");
    child
        .provide(
            SESSIONS,
            Sessions::isolated_as(child.clone(), id.to_string()),
        )
        .unwrap();
    child
        .provide(AGENT_PRESETS, AgentPresets::overlay(def.to_preset(role)))
        .unwrap();
    child
}

/// A context that executes tools as a second main page (`main#2`).
fn page_ctx(h: &Harness) -> Context {
    let tab = h.root.isolate("sessions");
    tab.provide(SESSIONS, Sessions::tab(tab.clone(), 2))
        .unwrap();
    tab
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

/// 用户消息里带 `LIST_TOOLS` 就回这一轮模型看得到的工具名，否则回声。
struct ToolNames;

impl Sampler for ToolNames {
    fn sample<'a>(
        &'a self,
        request: PromptRequest,
        mut on_delta: Box<dyn FnMut(StreamDelta) + Send + 'a>,
    ) -> BoxFuture<'a, LlmOutput> {
        Box::pin(async move {
            let last = last_user(&request.history);
            let text = if last.contains("LIST_TOOLS") {
                let names: Vec<&str> = request.tools.iter().map(|t| t.name.as_str()).collect();
                format!("TOOLS: {}", names.join(","))
            } else {
                last
            };
            on_delta(StreamDelta::Text(text.clone()));
            LlmOutput {
                text,
                ..LlmOutput::default()
            }
        })
    }
}

async fn spawn_in_team(tools: &Tools, prompt: &str, subagent_type: &str, team: &str) -> String {
    let started = tools
        .execute(ToolCall {
            id: "t0".into(),
            name: "task".into(),
            arguments: serde_json::json!({
                "prompt": prompt,
                "description": "team test",
                "subagent_type": subagent_type,
                "run_in_background": true,
                "team": team,
            })
            .to_string(),
        })
        .await;
    parse_id(&started.content)
}

/// 只占个名字的工具：这里只看它在不在模型的工具表上，不真跑。
fn stub_tool(tools: &Tools, name: &str) -> cordis::Disposable {
    let body: dock_spine::ToolBody = Arc::new(|call: ToolCall| {
        Box::pin(async move {
            dock_spine::ToolResult {
                call_id: call.id,
                name: call.name,
                ..Default::default()
            }
        })
    });
    tools
        .register(
            dock_spine::ToolSpec {
                name: name.into(),
                description: format!("stub {name}"),
                parameters_json: r#"{"type":"object","properties":{}}"#.into(),
            },
            body,
        )
        .unwrap()
}

fn tool_list(output: &str) -> Vec<String> {
    output
        .trim()
        .strip_prefix("TOOLS: ")
        .unwrap_or_else(|| panic!("not a tool list: {output}"))
        .split(',')
        .map(str::to_string)
        .collect()
}

/// 组员被叫醒的那一轮跑在「它自己那一档 ∩ 发件组员的上限」：能写的组员叫醒只读的
/// explore，explore 这一轮仍是只读。`use_tool` 能派发到 MCP / 动态包——它们绕过角色
/// 允许名单，只有能力档位挡得住——所以它在不在表上就是这一轮的档位。
#[tokio::test]
async fn a_writer_waking_a_read_only_teammate_keeps_it_read_only() {
    let h = boot(Arc::new(ToolNames)).await;
    let tools = h.root.require::<Tools>(TOOLS).unwrap();
    let sub = h.root.require::<Subagents>(SUBAGENTS).unwrap();
    let _use_tool = stub_tool(&tools, "use_tool");
    let _read_file = stub_tool(&tools, "read_file");
    let writer = spawn_in_team(&tools, "LIST_TOOLS", "general-purpose", "t").await;
    let reader = spawn_in_team(&tools, "先等着", "explore", "t").await;
    let own = tool_list(&wait_output_contains(&sub, &writer, "TOOLS:").await);
    assert!(
        own.iter().any(|n| n == "use_tool"),
        "前提：能写的组员自己那一轮看得到 use_tool：{own:?}"
    );
    wait_idle(&sub, &reader).await;

    let from_writer = child_ctx(&h, &writer, "general-purpose");
    let ack = call_on(
        &tools,
        &from_writer,
        "send_message",
        serde_json::json!({"agent_id": reader, "message": "LIST_TOOLS", "wake": true}),
    )
    .await;
    assert!(!ack.starts_with("Error"), "{ack}");
    let woken = tool_list(&wait_output_contains(&sub, &reader, "TOOLS:").await);
    assert!(
        !woken.iter().any(|n| n == "use_tool"),
        "只读组员被能写的叫醒，这一轮不该升到对方的档位：{woken:?}"
    );
    assert!(woken.iter().any(|n| n == "read_file"), "{woken:?}");
}

/// `report` 并进了 `send_message`：子代理用同一颗工具、填启动它的会话 id 回话，
/// 消息排进父信箱，等父级采样时才进历史，不改父级的现场历史。
#[tokio::test]
async fn child_send_message_reaches_the_parent_mailbox() {
    let h = boot(Arc::new(LastUser)).await;
    let tools = h.root.require::<Tools>(TOOLS).unwrap();
    let sub = h.root.require::<Subagents>(SUBAGENTS).unwrap();
    // `explore` 是只读角色：它也得能回话。
    let id = spawn_bg(&tools, "FIRST_TURN", "explore").await;
    wait_idle(&sub, &id).await;
    let child = child_ctx(&h, &id, "explore");
    let ack = call_on(
        &tools,
        &child,
        "send_message",
        serde_json::json!({"agent_id": "main", "message": "仓库只有 README"}),
    )
    .await;
    assert!(ack.contains("delivered to main"), "{ack}");
    let events = h.root.require::<Sessions>(SESSIONS).unwrap().events();
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, LogEvent::SystemReminder(_))),
        "the message must queue until the parent samples: {events:?}"
    );
    let notices = sub.drain_parent_notices("main");
    assert!(
        notices
            .iter()
            .any(|t| t.contains(&id) && t.contains("仓库只有 README")),
        "{notices:?}"
    );
    assert!(
        !tools.specs_for_model().iter().any(|s| s.name == "report"),
        "report 已并进 send_message，不该再注册"
    );
}

/// 相邻授权：父只能发给直接子，子只能发给启动它的会话；兄弟、自己、别的分页
/// 一律拒绝。`list_agents` / `interrupt_agent` 同样只看调用方自己的孩子。
#[tokio::test]
async fn send_message_follows_exactly_one_adjacent_edge() {
    let h = boot(Arc::new(LastUser)).await;
    let tools = h.root.require::<Tools>(TOOLS).unwrap();
    let sub = h.root.require::<Subagents>(SUBAGENTS).unwrap();
    let a = spawn_bg(&tools, "A_TURN", "general-purpose").await;
    let b = spawn_bg(&tools, "B_TURN", "general-purpose").await;
    wait_idle(&sub, &a).await;
    wait_idle(&sub, &b).await;
    sub.drain_parent_notices("main");

    let child_a = child_ctx(&h, &a, "general-purpose");
    let msg = |to: &str| serde_json::json!({"agent_id": to, "message": "hi"});
    let sibling = call_on(&tools, &child_a, "send_message", msg(&b)).await;
    assert!(sibling.starts_with("Error"), "兄弟之间不能发：{sibling}");
    let own = call_on(&tools, &child_a, "send_message", msg(&a)).await;
    assert!(own.starts_with("Error"), "不能发给自己：{own}");
    let other_page = call_on(&tools, &child_a, "send_message", msg("main#2")).await;
    assert!(
        other_page.starts_with("Error"),
        "只认启动它的会话：{other_page}"
    );
    assert!(
        sub.drain_parent_notices("main").is_empty(),
        "被拒的消息不该进父信箱"
    );

    let page = page_ctx(&h);
    let foreign = call_on(&tools, &page, "send_message", msg(&a)).await;
    assert!(
        foreign.starts_with("Error"),
        "别的分页不是它的父级：{foreign}"
    );
    let listed = call_on(&tools, &page, "list_agents", serde_json::json!({})).await;
    assert_eq!(listed, "(no subagents)");
    let interrupt = call_on(
        &tools,
        &page,
        "interrupt_agent",
        serde_json::json!({"agent_id": a}),
    )
    .await;
    assert!(interrupt.starts_with("Error"), "{interrupt}");

    let listed = tools
        .execute(ToolCall {
            id: "ls".into(),
            name: "list_agents".into(),
            arguments: "{}".into(),
        })
        .await
        .content;
    assert!(listed.contains(&a) && listed.contains(&b), "{listed}");
    let ok = tools
        .execute(ToolCall {
            id: "ok".into(),
            name: "send_message".into(),
            arguments: msg(&a).to_string(),
        })
        .await
        .content;
    assert!(ok.contains("delivered to idle agent"), "{ok}");
}

/// 回报指令写在子代理的初始任务里，并点名父级 id；人设里不再有上报段。
#[tokio::test]
async fn the_first_task_tells_the_child_whom_to_reply_to() {
    let h = boot(Arc::new(LastUser)).await;
    let tools = h.root.require::<Tools>(TOOLS).unwrap();
    let sub = h.root.require::<Subagents>(SUBAGENTS).unwrap();
    let id = spawn_bg(&tools, "FIRST_TURN", "explore").await;
    wait_idle(&sub, &id).await;
    let events = sub.events(&id);
    let first_user = events
        .iter()
        .find_map(|e| match e {
            LogEvent::User(t) => Some(t.text.clone()),
            _ => None,
        })
        .unwrap();
    assert!(first_user.contains("FIRST_TURN"), "{first_user}");
    assert!(
        first_user.contains(r#"agent_id 为 "main""#) && first_user.contains("send_message"),
        "{first_user}"
    );
    let prompts: Vec<_> = events
        .iter()
        .filter_map(|e| match e {
            LogEvent::Prompt(p) => Some(p.clone()),
            _ => None,
        })
        .collect();
    assert!(
        prompts.iter().all(|p| !p.contains("子代理上报")),
        "上报段不该再进系统提示：{prompts:?}"
    );
}

/// 第一步发一次工具调用（被 gate 挡住），之后把收到的父级消息原样当正文输出。
struct ToolThenEchoMessages {
    gate: Arc<Gate>,
    calls: std::sync::atomic::AtomicUsize,
}

impl Sampler for ToolThenEchoMessages {
    fn sample<'a>(
        &'a self,
        request: PromptRequest,
        mut on_delta: Box<dyn FnMut(StreamDelta) + Send + 'a>,
    ) -> BoxFuture<'a, LlmOutput> {
        let gate = self.gate.clone();
        let nth = self.calls.fetch_add(1, Ordering::SeqCst);
        Box::pin(async move {
            if nth == 0 {
                let notified = gate.release.notified();
                gate.started.store(true, Ordering::SeqCst);
                notified.await;
                return LlmOutput {
                    tool_calls: vec![ToolCall {
                        id: "step-1".into(),
                        name: "list_agents".into(),
                        arguments: "{}".into(),
                    }],
                    ..LlmOutput::default()
                };
            }
            let text: String = request
                .history
                .iter()
                .filter_map(|e| match e {
                    LogEvent::SystemReminder(t) if t.contains("sent a message") => Some(t.clone()),
                    _ => None,
                })
                .collect::<Vec<_>>()
                .join("\n");
            on_delta(StreamDelta::Text(text.clone()));
            LlmOutput {
                text,
                ..LlmOutput::default()
            }
        })
    }
}

/// 在跑的子代理在**下一步**读到父级的消息，而不是等整轮结束再开一轮。
#[tokio::test(flavor = "multi_thread")]
async fn a_running_child_reads_a_parent_message_at_its_next_step() {
    let gate = Arc::new(Gate {
        started: AtomicBool::new(false),
        release: Notify::new(),
    });
    let h = boot(Arc::new(ToolThenEchoMessages {
        gate: gate.clone(),
        calls: std::sync::atomic::AtomicUsize::new(0),
    }))
    .await;
    let tools = h.root.require::<Tools>(TOOLS).unwrap();
    let sub = h.root.require::<Subagents>(SUBAGENTS).unwrap();
    let id = spawn_bg(&tools, "FIRST_TURN", "general-purpose").await;
    wait_flag(&gate.started).await;
    wait_running(&sub, &id).await;
    let ack = tools
        .execute(ToolCall {
            id: "mid".into(),
            name: "send_message".into(),
            arguments: serde_json::json!({"agent_id": id, "message": "MID_TURN"}).to_string(),
        })
        .await
        .content;
    assert!(
        ack.contains("running") && ack.contains("next step"),
        "{ack}"
    );
    gate.release.notify_waiters();
    let out = wait_output_contains(&sub, &id, "MID_TURN").await;
    assert!(
        out.contains("Agent main sent a message:\nMID_TURN"),
        "{out}"
    );
    let notices = sub.drain_parent_notices("main");
    assert_eq!(
        notices
            .iter()
            .filter(|t| t.contains("finished its turn"))
            .count(),
        1,
        "消息在同一轮里读到，不该多开一轮：{notices:?}"
    );
}

/// 子代理不是作业：`kill_task` 列不出它，也处置不了它。
#[tokio::test]
async fn jobs_do_not_see_subagents() {
    let h = boot(Arc::new(LastUser)).await;
    let tools = h.root.require::<Tools>(TOOLS).unwrap();
    let sub = h.root.require::<Subagents>(SUBAGENTS).unwrap();
    h.root
        .plugin(dock_spine::jobs(), ())
        .unwrap()
        .wait()
        .await
        .unwrap();
    h.root
        .plugin(dock_spine::tool_jobs(), ())
        .unwrap()
        .wait()
        .await
        .unwrap();
    let id = spawn_bg(&tools, "FIRST_TURN", "general-purpose").await;
    wait_idle(&sub, &id).await;
    let run = |name: &str, args: serde_json::Value| {
        let tools = tools.clone();
        let name = name.to_string();
        async move {
            tools
                .execute(ToolCall {
                    id: "j".into(),
                    name,
                    arguments: args.to_string(),
                })
                .await
                .content
        }
    };
    let killed = run("kill_task", serde_json::json!({"job_id": id})).await;
    assert!(killed.contains("not found"), "{killed}");
    assert!(
        killed.contains("No background jobs are running"),
        "子代理不该被列成作业：{killed}"
    );
    assert!(!sub.snapshot(&id).unwrap().done, "kill_task 不该处置子代理");
}

/// 回归：预设按页之后，`task` 要读**发起调用那一页**的角色表。工具体捕获的是
/// 根 ctx，以前所有页共用根上那份预设所以没差；现在第 2 页切了模式，名册必须
/// 跟着它，而不是第 1 页的。
#[tokio::test]
async fn task_reads_the_calling_pages_presets() {
    let h = boot(Arc::new(LastUser)).await;
    let tools = h.root.require::<Tools>(TOOLS).unwrap();
    let root_presets = h.root.require::<AgentPresets>(AGENT_PRESETS).unwrap();
    let page_presets = root_presets.fork();
    page_presets.apply("warden").unwrap();
    let page = h.root.isolate("agentPresets");
    page.provide(AGENT_PRESETS, page_presets).unwrap();

    let reload = |ctx: Context| {
        let tools = tools.clone();
        async move {
            tools
                .execute_on(
                    &ctx,
                    ToolCall {
                        id: "r".into(),
                        name: "task".into(),
                        arguments: r#"{"reload_roster":true}"#.into(),
                    },
                )
                .await
                .content
        }
    };
    let on_page = reload(page).await;
    assert!(on_page.contains("for mode warden"), "{on_page}");
    let on_root = reload(h.root.clone()).await;
    assert!(
        !on_root.contains("for mode warden"),
        "根页不该跟着切：{on_root}"
    );
}

type Recorded<T> = Arc<Mutex<Vec<T>>>;

/// 记下 `subagent/changed` 与 `session/child-event`：网关的子代理投影只靠这两条。
fn record_subagent_events(root: &Context) -> (Recorded<String>, Recorded<(String, LogEvent)>) {
    let changed = Arc::new(Mutex::new(Vec::new()));
    let child_events = Arc::new(Mutex::new(Vec::new()));
    let c = changed.clone();
    std::mem::forget(root.on(SUBAGENT_CHANGED, move |e: &SubagentChanged| {
        c.lock().unwrap().push(e.id.to_string());
    }));
    let c = child_events.clone();
    std::mem::forget(root.on(SESSION_CHILD_EVENT, move |e: &ChildLogEvent| {
        c.lock()
            .unwrap()
            .push((e.child.to_string(), (*e.event).clone()));
    }));
    (changed, child_events)
}

#[tokio::test]
async fn child_reports_its_changes_and_its_own_events() {
    let h = boot(Arc::new(LastUser)).await;
    let (changed, child_events) = record_subagent_events(&h.root);
    let tools = h.root.require::<Tools>(TOOLS).unwrap();
    let sub = h.root.require::<Subagents>(SUBAGENTS).unwrap();
    let id = spawn_bg(&tools, "hello child", "explore").await;
    let snap = wait_idle(&sub, &id).await;

    assert_eq!(snap.tool_call_id.as_deref(), Some("t0"));
    assert_eq!(snap.parent, "main");
    assert!(!snap.failed);
    assert!(snap.settled_at.is_some(), "空闲后用时要停住");
    // 出现一次、空闲一次，至少两条。
    let seen = changed.lock().unwrap().iter().filter(|c| **c == id).count();
    assert!(seen >= 2, "subagent/changed 只收到 {seen} 条");
    let events = child_events.lock().unwrap();
    assert!(
        events
            .iter()
            .any(|(c, e)| c == &id && matches!(e, LogEvent::User(t) if t.contains("hello child"))),
        "子代理的任务没有作为它自己的事件发出来"
    );
    assert!(events
        .iter()
        .any(|(c, e)| c == &id && matches!(e, LogEvent::LlmStream(_))));
}

struct Failing;

impl Sampler for Failing {
    fn sample<'a>(
        &'a self,
        _request: PromptRequest,
        _on_delta: Box<dyn FnMut(StreamDelta) + Send + 'a>,
    ) -> BoxFuture<'a, LlmOutput> {
        Box::pin(async move {
            LlmOutput {
                error: Some("429 Too Many Requests".into()),
                ..LlmOutput::default()
            }
        })
    }
}

#[tokio::test]
async fn child_whose_sample_failed_is_marked_failed() {
    let h = boot(Arc::new(Failing)).await;
    let tools = h.root.require::<Tools>(TOOLS).unwrap();
    let sub = h.root.require::<Subagents>(SUBAGENTS).unwrap();
    let id = spawn_bg(&tools, "x", "explore").await;
    let snap = wait_idle(&sub, &id).await;
    assert!(snap.failed, "模型请求出错的一轮要标失败：{snap:?}");
}

/// 子代理的采样出错（循环照常收尾、不是 `Err`）：交给父级的结果也要是失败、带上
/// 原因。以前面板标了失败，`task` 的结果却是「完成」、正文为空，父级模型以为它
/// 跑完了只是没说话；后台跑的，父级收到的回合结束通知里也看不出出了错。
#[tokio::test]
async fn a_childs_failed_sample_reaches_the_parent_as_a_failure() {
    let h = boot(Arc::new(Failing)).await;
    let tools = h.root.require::<Tools>(TOOLS).unwrap();
    let sub = h.root.require::<Subagents>(SUBAGENTS).unwrap();
    let out = tools
        .execute(ToolCall {
            id: "fg".into(),
            name: "task".into(),
            arguments: serde_json::json!({
                "prompt": "x",
                "description": "foreground",
                "subagent_type": "explore",
                "run_in_background": false,
            })
            .to_string(),
        })
        .await;
    assert!(
        out.content.contains("429 Too Many Requests") && !out.content.contains("<subagent_meta>"),
        "前台子代理采样出错，父级要拿到失败和原因：{}",
        out.content
    );

    let id = spawn_bg(&tools, "x", "explore").await;
    wait_idle(&sub, &id).await;
    let notices = sub.drain_parent_notices("main");
    assert!(
        notices.iter().any(|t| t.contains("429 Too Many Requests")),
        "后台子代理的回合结束通知要带上出错原因：{notices:?}"
    );
}

/// 回归：分页（`main#2`）派的子代理，回合结束通知进**那一页**的信箱，由那一页的循环取走；
/// 第 1 页（`main`）既看不到也不会替它开一轮。以前只有 `main` 取信箱，分页派的孩子回话
/// 全落到第 1 页，第 1 页还拿着别人的回报自己跑了一轮，派活的那一页永远等不到。
#[tokio::test]
async fn a_tabs_child_reports_to_that_tab_not_page_one() {
    let h = boot(Arc::new(LastUser)).await;
    let tools = h.root.require::<Tools>(TOOLS).unwrap();
    let sub = h.root.require::<Subagents>(SUBAGENTS).unwrap();
    let page = h.root.isolate(SESSIONS).isolate("turn").isolate(AGENT_LOOP);
    page.provide(SESSIONS, Sessions::tab(page.clone(), 2))
        .unwrap();
    page.plugin(turn(), ()).unwrap().wait().await.unwrap();
    page.plugin(agent_loop(), ()).unwrap().wait().await.unwrap();

    let started = call_on(
        &tools,
        &page,
        "task",
        serde_json::json!({
            "prompt": "TAB_CHILD",
            "description": "分页派的",
            "subagent_type": "explore",
            "run_in_background": true,
        }),
    )
    .await;
    let id = parse_id(&started);
    let snap = wait_idle(&sub, &id).await;
    assert_eq!(snap.parent, "main#2");
    assert!(sub.has_parent_notices("main#2"), "通知没进派活那一页的信箱");
    assert!(!sub.has_parent_notices("main"), "通知不该落到第 1 页");

    let handle = page.require::<dock_spine::LoopHandle>(AGENT_LOOP).unwrap();
    handle.continue_mailbox().await.unwrap();
    assert!(
        !sub.has_parent_notices("main#2"),
        "那一页的循环要把信箱取空"
    );
    let reminded = |ctx: &Context| {
        ctx.require::<Sessions>(SESSIONS)
            .unwrap()
            .events()
            .iter()
            .any(|e| matches!(e, LogEvent::SystemReminder(t) if t.contains(&id)))
    };
    assert!(reminded(&page), "回合结束通知要进派活那一页的历史");
    assert!(!reminded(&h.root), "第 1 页的历史里不该有别页孩子的通知");
}

/// 重启后接着聊：父会话落盘时子代理的对话也落盘；换一个进程（另一棵树、同一个
/// `DOCK_HOME`）把父会话恢复出来，同一个 id 从盘上的对话接着起一轮。
#[tokio::test]
async fn a_settled_child_revives_from_disk_under_the_same_id() {
    let home = tempfile::tempdir().unwrap();
    let dock_home = home.path().join("dock-home");
    std::fs::create_dir_all(&dock_home).unwrap();
    let _env = dock_base::test_env::scoped()
        .set("DOCK_HOME", &dock_home)
        .cwd(home.path());

    // 第一个进程：父会话落盘，派一个孩子，跑完停在 idle。
    let first = boot(Arc::new(LastUser)).await;
    let sessions = first.root.require::<Sessions>(SESSIONS).unwrap();
    sessions.attach_disk();
    sessions.append(LogEvent::User("派个孩子".into()));
    let parent_id = sessions.live_session_id();
    let tools = first.root.require::<Tools>(TOOLS).unwrap();
    let id = spawn_bg(&tools, "第一次的任务", "explore").await;
    let sub = first.root.require::<Subagents>(SUBAGENTS).unwrap();
    wait_idle(&sub, &id).await;
    // 活着（idle）的不走复活。
    assert!(sub.revive(&first.root, &id, "x").is_err());
    let dir = sessions.existing_session_dir().unwrap();
    let saved = dock_spine::load_subagents(&dir);
    assert_eq!(saved.len(), 1);
    assert_eq!(saved[0].id, id);
    let started_ms = saved[0].started_ms;
    drop(first);

    // 第二个进程：内存里没有这个孩子，恢复父会话后从盘上接着聊。
    let second = boot(Arc::new(LastUser)).await;
    let sessions = second.root.require::<Sessions>(SESSIONS).unwrap();
    sessions.attach_disk();
    assert!(sessions.resume_id(&parent_id), "parent session restores");
    let sub = second.root.require::<Subagents>(SUBAGENTS).unwrap();
    assert!(
        sub.snapshot(&id).is_none(),
        "fresh process has no child in memory"
    );
    assert!(sub.revive(&second.root, "nope", "x").is_err());
    sub.revive(&second.root, &id, "接着说").unwrap();
    wait_output_contains(&sub, &id, "接着说").await;
    let events = sub.events(&id);
    let users: Vec<&str> = events
        .iter()
        .filter_map(|e| match e {
            LogEvent::User(t) => Some(t.as_str()),
            _ => None,
        })
        .collect();
    assert!(
        users.first().is_some_and(|t| t.contains("第一次的任务")),
        "对话从盘上接着：{users:?}"
    );
    assert_eq!(users.last().copied(), Some("接着说"), "{users:?}");
    // 还是同一份落盘：一个子代理、启动时刻不变、对话接在后面。
    let saved = dock_spine::load_subagents(&dir);
    assert_eq!(saved.len(), 1, "{saved:?}");
    assert_eq!(saved[0].started_ms, started_ms);
    let (_, disk_events, _) = dock_spine::load_subagent(&dir, &id).unwrap();
    assert!(disk_events
        .iter()
        .any(|e| matches!(e, LogEvent::User(t) if t == "接着说")));
}

/// 等到这个子代理收掉（`done`），回快照。
async fn wait_done(sub: &Subagents, id: &str) -> dock_spine::SubagentSnap {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        if let Some(s) = sub.snapshot(id).filter(|s| s.done) {
            return s;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "{id} never settled: {:?}",
            sub.snapshot(id)
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// 回归：复活被拒（角色不在当前预设里了）时子代理还在原处。以前先 `take_settled` 把槽位
/// 删了才校验，一被拒子代理就从内存里消失——没落盘的会话里就再也找不回来。
#[tokio::test]
async fn a_refused_revive_leaves_the_child_where_it_was() {
    let h = boot(Arc::new(LastUser)).await;
    let tools = h.root.require::<Tools>(TOOLS).unwrap();
    let sub = h.root.require::<Subagents>(SUBAGENTS).unwrap();
    let id = spawn_bg(&tools, "x", "explore").await;
    wait_idle(&sub, &id).await;
    sub.kill(&id);
    wait_done(&sub, &id).await;
    // 换到没有 explore 角色的预设。
    h.root
        .require::<AgentPresets>(AGENT_PRESETS)
        .unwrap()
        .pin("warden")
        .unwrap();
    let refused = sub.revive(&h.root, &id, "接着说").unwrap_err();
    assert!(refused.contains("explore"), "{refused}");
    assert!(sub.snapshot(&id).is_some(), "被拒之后子代理还得在内存里");
}

/// 回归：协调器在起跑前回绝复活（会话停了）时，这个槽位要收掉并写明原因。以前只打一条
/// 日志，槽位一直挂着 running，界面上是个半活的子代理。
#[tokio::test]
async fn a_revive_the_coordinator_rejects_is_settled_with_the_reason() {
    let h = boot(Arc::new(LastUser)).await;
    let tools = h.root.require::<Tools>(TOOLS).unwrap();
    let sub = h.root.require::<Subagents>(SUBAGENTS).unwrap();
    let id = spawn_bg(&tools, "x", "explore").await;
    wait_idle(&sub, &id).await;
    sub.kill(&id);
    wait_done(&sub, &id).await;
    // 这一页停了：协调器不再让它派的孩子起跑。
    sub.cancel_session("main");
    sub.revive(&h.root, &id, "接着说").unwrap();
    let snap = wait_done(&sub, &id).await;
    assert!(
        snap.output.contains("接着聊没起来"),
        "要写明为什么没接着聊：{snap:?}"
    );
}

/// 回归：从盘上复活时接上原来的时刻。以前事件时刻全变成「现在」，用时从复活那一刻算，
/// 界面上是「很久以前启动、用时只有几秒」。
#[tokio::test]
async fn a_revived_child_keeps_its_original_times() {
    let home = tempfile::tempdir().unwrap();
    let dock_home = home.path().join("dock-home");
    std::fs::create_dir_all(&dock_home).unwrap();
    let _env = dock_base::test_env::scoped()
        .set("DOCK_HOME", &dock_home)
        .cwd(home.path());

    let first = boot(Arc::new(LastUser)).await;
    let sessions = first.root.require::<Sessions>(SESSIONS).unwrap();
    sessions.attach_disk();
    sessions.append(LogEvent::User("派个孩子".into()));
    let parent_id = sessions.live_session_id();
    let tools = first.root.require::<Tools>(TOOLS).unwrap();
    let id = spawn_bg(&tools, "第一次的任务", "explore").await;
    let sub = first.root.require::<Subagents>(SUBAGENTS).unwrap();
    wait_idle(&sub, &id).await;
    let dir = sessions.existing_session_dir().unwrap();
    drop(first);

    // 把盘上这段对话「做旧」一小时：抬头的启动时刻和每条事件的时刻都往前拨。
    let hour_ms: u64 = 3_600_000;
    let child = dir.join("subagents").join(&id);
    let meta_path = child.join("subagent.json");
    let mut meta: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&meta_path).unwrap()).unwrap();
    let started_ms = meta["startedMs"].as_u64().unwrap() - hour_ms;
    meta["startedMs"] = serde_json::json!(started_ms);
    std::fs::write(&meta_path, meta.to_string()).unwrap();
    let log_path = child.join("chat_history.jsonl");
    let aged: Vec<String> = std::fs::read_to_string(&log_path)
        .unwrap()
        .lines()
        .map(|line| {
            let mut v: serde_json::Value = serde_json::from_str(line).unwrap();
            if let Some(ts) = v["ts"].as_u64() {
                v["ts"] = serde_json::json!(ts - 3600);
            }
            v.to_string()
        })
        .collect();
    std::fs::write(&log_path, aged.join("\n") + "\n").unwrap();
    let (_, _, before) = dock_spine::load_subagent(&dir, &id).unwrap();

    let second = boot(Arc::new(LastUser)).await;
    let sessions = second.root.require::<Sessions>(SESSIONS).unwrap();
    sessions.attach_disk();
    assert!(sessions.resume_id(&parent_id));
    let sub = second.root.require::<Subagents>(SUBAGENTS).unwrap();
    sub.revive(&second.root, &id, "接着说").unwrap();
    wait_output_contains(&sub, &id, "接着说").await;

    let snap = sub.snapshot(&id).unwrap();
    assert!(
        snap.elapsed() >= Duration::from_secs(3590),
        "用时要从第一次启动算：{:?}",
        snap.elapsed()
    );
    let (_, _, after) = dock_spine::load_subagent(&dir, &id).unwrap();
    assert_eq!(
        after[..before.len()],
        before[..],
        "原来那几条的时刻要原样保留"
    );
}

/// 脱离了但还在收尾的孩子（这一轮的采样还没回来）不能被复活：以前 `forget_detached`
/// 不看它跑没跑完就把槽位删了，它手上正在送的回报拿不到槽位、退回到第 1 页的信箱，
/// 复活也改走「从盘上接」——内存里那个还活着。现在拒绝复活、槽位留着，等它收完尾。
#[tokio::test(flavor = "multi_thread")]
async fn a_detached_child_still_winding_down_cannot_be_revived() {
    let gate = Arc::new(Gate {
        started: AtomicBool::new(false),
        release: Notify::new(),
    });
    let (h, id, slash) = child_in_its_second_turn(gate.clone()).await;
    let sub = h.root.require::<Subagents>(SUBAGENTS).unwrap();
    slash.run(&h.root, "new", "").await;
    let winding_down = sub.snapshot(&id).is_some_and(|s| !s.done);
    let revived = sub.revive(&h.root, &id, "接着说");
    let kept = sub.snapshot(&id).is_some_and(|s| !s.done);
    gate.release.notify_waiters();
    assert!(winding_down, "采样卡在 gate 上，孩子应还没收完尾");
    // 钉住是哪一种拒绝：以前先删槽、再「从盘上接」也会是 Err（新会话里找不到它），
    // 只看 is_err 拦不住那种回退。
    let err = revived.expect_err("还在收尾的孩子不能复活");
    assert!(err.contains("正在收尾"), "{err}");
    assert!(kept, "还在收尾的孩子的槽位不能被删，也还没收完尾");
}

/// 在测试的用户层写一份带分组的预设并切过去：`观`、`甲` 在组「守望」（枢纽观），`岑` 不在组里。
fn apply_team_preset(h: &Harness) {
    let dir = h._home.path().join("teamtest");
    std::fs::create_dir_all(dir.join("agents")).unwrap();
    std::fs::write(
        dir.join("agent.yml"),
        "name: 组测\npersona: 你派活。\nteams:\n  - name: 守望\n    members: [观, 甲]\n    hub: 观\n",
    )
    .unwrap();
    for role in ["观", "甲", "岑"] {
        std::fs::write(
            dir.join("agents").join(format!("{role}.yml")),
            format!("name: {role}\npersona: 你是{role}。\n"),
        )
        .unwrap();
    }
    let presets = h.root.require::<AgentPresets>(AGENT_PRESETS).unwrap();
    presets.resync();
    presets.apply("teamtest").unwrap();
}

/// 预设里声明了组：`task` 派组里的角色不用写 `team` 就进那一组（组员互相看得到）；
/// 传了别的组被拒；没声明的角色照旧不进组。
#[tokio::test]
async fn declared_teams_place_roles_without_a_team_argument() {
    let h = boot(Arc::new(LastUser)).await;
    apply_team_preset(&h);
    let tools = h.root.require::<Tools>(TOOLS).unwrap();
    let sub = h.root.require::<Subagents>(SUBAGENTS).unwrap();
    let hub = spawn_bg(&tools, "HUB", "观").await;
    let hunter = spawn_bg(&tools, "HUNT", "甲").await;
    let loner = spawn_bg(&tools, "LONE", "岑").await;
    for id in [&hub, &hunter, &loner] {
        wait_idle(&sub, id).await;
    }
    let listed = call_on(
        &tools,
        &child_ctx(&h, &hunter, "甲"),
        "list_agents",
        serde_json::json!({}),
    )
    .await;
    assert!(
        listed.contains("teammates (team 守望)") && listed.contains(&hub),
        "甲 没写 team 也该在组「守望」里：{listed}"
    );
    assert!(!listed.contains(&loner), "岑 没声明组：{listed}");

    let wrong = tools
        .execute(ToolCall {
            id: "t1".into(),
            name: "task".into(),
            arguments: serde_json::json!({
                "prompt": "x", "description": "wrong team", "subagent_type": "甲",
                "run_in_background": true, "team": "别的组",
            })
            .to_string(),
        })
        .await;
    assert!(
        wrong.content.starts_with("Error") && wrong.content.contains("属于组「守望」"),
        "{}",
        wrong.content
    );
}

/// 血缘（docs/SUBAGENT-FORK.md 第 4 节）：派出去时 `subagent.json` 记下来源（父会话、分叉点、
/// 模型派的、什么角色、哪次 `task` 调用），结果送回父会话时记一笔回流；Dock 重启后从盘上
/// 复活，来源和回流都还在，复活不算新生（来源不变）。
#[tokio::test]
async fn subagents_record_lineage_and_merges_and_keep_them_across_a_revive() {
    let home = tempfile::tempdir().unwrap();
    let dock_home = home.path().join("dock-home");
    std::fs::create_dir_all(&dock_home).unwrap();
    let _env = dock_base::test_env::scoped()
        .set("DOCK_HOME", &dock_home)
        .cwd(home.path());

    let first = boot(Arc::new(LastUser)).await;
    let sessions = first.root.require::<Sessions>(SESSIONS).unwrap();
    sessions.attach_disk();
    sessions.append(LogEvent::User("派个孩子".into()));
    let parent_id = sessions.live_session_id();
    let tools = first.root.require::<Tools>(TOOLS).unwrap();
    let id = spawn_bg(&tools, "查点东西", "explore").await;
    let sub = first.root.require::<Subagents>(SUBAGENTS).unwrap();
    wait_idle(&sub, &id).await;

    let dir = sessions.existing_session_dir().unwrap();
    let meta_of = || {
        dock_spine::load_subagents(&dir)
            .into_iter()
            .find(|m| m.id == id)
            .expect("子代理落盘了")
    };
    let meta = meta_of();
    let lineage = meta.lineage.clone().expect("记了来源");
    assert_eq!(lineage.parent, parent_id);
    assert_eq!(lineage.root, parent_id, "父会话是根");
    assert_eq!(lineage.agent, "explore");
    assert_eq!(lineage.by, dock_spine::lineage::Origin::Model);
    assert_eq!(lineage.context, dock_spine::lineage::Seed::Empty);
    assert_eq!(lineage.task.as_deref(), Some("t0"), "哪次 task 调用");
    assert_eq!(lineage.at.turn, Some(0), "在第 1 条用户消息之后派的");
    assert_eq!(
        meta.owner.as_deref(),
        Some(parent_id.as_str()),
        "归父会话管"
    );
    assert!(meta.merges.is_empty(), "还没交回");

    // 后台孩子的回合结束通知在父会话下一步送达：记一笔回流。
    let at = sessions.events().len();
    let delivered = sub.drain_parent_notices_into(&sessions);
    assert!(!delivered.is_empty(), "有一条完成通知要送");
    let merges = meta_of().merges;
    assert_eq!(merges.len(), 1, "{merges:?}");
    assert_eq!(merges[0].session, parent_id);
    assert_eq!(merges[0].events, at);
    assert_eq!(merges[0].kind, dock_spine::lineage::MergeKind::Result);
    sub.kill(&id);
    wait_done(&sub, &id).await;
    drop(first);

    // 重启后从盘上复活：来源原样、回流还在。
    let second = boot(Arc::new(LastUser)).await;
    let sessions = second.root.require::<Sessions>(SESSIONS).unwrap();
    sessions.attach_disk();
    assert!(sessions.resume_id(&parent_id));
    let sub = second.root.require::<Subagents>(SUBAGENTS).unwrap();
    sub.revive(&second.root, &id, "接着说").unwrap();
    wait_output_contains(&sub, &id, "接着说").await;
    let meta = meta_of();
    assert_eq!(meta.lineage, Some(lineage), "复活不改来源");
    assert_eq!(meta.merges.len(), 1, "回流跟着身份走：{:?}", meta.merges);
}

/// 前台派发：等到的结果作为 `task` 的工具结果并进父会话，同样记一笔回流。
#[tokio::test]
async fn a_foreground_result_is_recorded_as_a_merge() {
    let home = tempfile::tempdir().unwrap();
    let dock_home = home.path().join("dock-home");
    std::fs::create_dir_all(&dock_home).unwrap();
    let _env = dock_base::test_env::scoped()
        .set("DOCK_HOME", &dock_home)
        .cwd(home.path());

    let h = boot(Arc::new(LastUser)).await;
    let sessions = h.root.require::<Sessions>(SESSIONS).unwrap();
    sessions.attach_disk();
    sessions.append(LogEvent::User("派个孩子".into()));
    let parent_id = sessions.live_session_id();
    let tools = h.root.require::<Tools>(TOOLS).unwrap();
    let done = tools
        .execute(ToolCall {
            id: "fg".into(),
            name: "task".into(),
            arguments: serde_json::json!({
                "prompt": "前台的活",
                "description": "foreground",
                "subagent_type": "explore",
                "run_in_background": false,
            })
            .to_string(),
        })
        .await;
    let id = parse_id(&done.content);
    let dir = sessions.existing_session_dir().unwrap();
    let meta = dock_spine::load_subagents(&dir)
        .into_iter()
        .find(|m| m.id == id)
        .unwrap_or_else(|| panic!("子代理落盘了：{}", done.content));
    assert_eq!(meta.merges.len(), 1, "{:?}", meta.merges);
    assert_eq!(meta.merges[0].session, parent_id);
    assert_eq!(meta.lineage.map(|l| l.task), Some(Some("fg".to_string())));
}

/// fork 测试用的假模型：记下每一次请求。父会话第一次采样派一个子代理（参数照给定的），
/// 之后回正文；子代理（历史里有 `[fork]` 那条任务）第一次按 `child_call` 调一颗工具（给了的话），
/// 之后回正文。
struct ForkScript {
    seen: Arc<std::sync::Mutex<Vec<PromptRequest>>>,
    task_args: serde_json::Value,
    child_call: Option<(String, String)>,
}

fn is_child(request: &PromptRequest) -> bool {
    request
        .history
        .iter()
        .any(|e| matches!(e, LogEvent::User(m) if m.text.contains("[fork]")))
}

fn ran_tool(request: &PromptRequest, name: &str) -> bool {
    request
        .history
        .iter()
        .any(|e| matches!(e, LogEvent::ToolExecute { name: n, .. } if n == name))
}

impl Sampler for ForkScript {
    fn sample<'a>(
        &'a self,
        request: PromptRequest,
        _on_delta: Box<dyn FnMut(StreamDelta) + Send + 'a>,
    ) -> BoxFuture<'a, LlmOutput> {
        self.seen.lock().unwrap().push(request.clone());
        let output = if is_child(&request) {
            match &self.child_call {
                Some((name, args)) if !ran_tool(&request, name) => LlmOutput {
                    tool_calls: vec![ToolCall {
                        id: "child-call".into(),
                        name: name.clone(),
                        arguments: args.clone(),
                    }],
                    ..LlmOutput::default()
                },
                _ => LlmOutput {
                    text: "分支做完了".into(),
                    ..LlmOutput::default()
                },
            }
        } else if ran_tool(&request, "task") {
            LlmOutput {
                text: "主线收尾".into(),
                ..LlmOutput::default()
            }
        } else {
            LlmOutput {
                tool_calls: vec![ToolCall {
                    id: "fork-call".into(),
                    name: "task".into(),
                    arguments: self.task_args.to_string(),
                }],
                ..LlmOutput::default()
            }
        };
        Box::pin(async move { output })
    }
}

/// 跑一轮父会话，回 (父会话派子代理的那次请求, 子代理的第一次请求)。
async fn fork_turn(
    task_args: serde_json::Value,
    child_call: Option<(String, String)>,
) -> (
    PromptRequest,
    PromptRequest,
    Harness,
    dock_base::test_env::EnvScope,
) {
    // 父会话落盘才有会话 id，来源（lineage）才记得下。
    let home = tempfile::tempdir().unwrap();
    let env = dock_base::test_env::scoped()
        .set("DOCK_HOME", home.path().join("dock-home"))
        .cwd(home.path());
    std::mem::forget(home);
    let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
    let h = boot(Arc::new(ForkScript {
        seen: seen.clone(),
        task_args,
        child_call,
    }))
    .await;
    h.root.require::<Sessions>(SESSIONS).unwrap().attach_disk();
    let page = h
        .root
        .require::<dock_spine::LoopHandle>(AGENT_LOOP)
        .unwrap();
    page.run("帮我看看这个项目").await.unwrap();
    let seen = seen.lock().unwrap().clone();
    let parent = seen
        .iter()
        .find(|r| !is_child(r))
        .cloned()
        .expect("父会话采样过");
    let child = seen
        .iter()
        .find(|r| is_child(r))
        .cloned()
        .unwrap_or_else(|| panic!("子代理没采样：{} 次请求", seen.len()));
    (parent, child, h, env)
}

/// P2 的核心（docs/SUBAGENT-FORK.md 2、7.2）：`self` + fork 出来的子代理，第一次请求的系统提示、
/// 工具表和父会话派它的那次请求**逐字节一致**，历史是那次请求的历史原样打头、后面才是分支任务。
/// 前缀一致，上游的前缀缓存才命中。来源记成 fork / self。
#[tokio::test]
async fn a_self_fork_reuses_the_parents_request_prefix() {
    let (parent, child, h, _env) = fork_turn(
        serde_json::json!({
            "subagent_type": "self",
            "prompt": "去查一下 README",
            "description": "branch",
            "run_in_background": false,
        }),
        None,
    )
    .await;
    assert_eq!(child.system, parent.system, "系统提示照抄父会话");
    assert_eq!(child.tools, parent.tools, "工具表照抄父会话");
    let n = parent.history.len();
    assert!(n > 0);
    assert_eq!(
        child.history[..n],
        parent.history[..],
        "历史前缀和父会话那次请求一样"
    );
    let LogEvent::User(task) = &child.history[n] else {
        panic!("前缀之后紧跟分支任务：{:?}", child.history[n]);
    };
    assert!(task.text.contains("去查一下 README"), "{}", task.text);
    assert!(
        task.text.contains("forked from the main session"),
        "{}",
        task.text
    );

    let sub = h.root.require::<Subagents>(SUBAGENTS).unwrap();
    let snap = sub
        .list()
        .into_iter()
        .find(|s| s.subagent_type == "self")
        .expect("有一个 self 分支");
    let lineage = snap.lineage.expect("记了来源");
    assert_eq!(lineage.context, dock_spine::lineage::Seed::Fork);
    assert_eq!(lineage.agent, "self");
}

/// `self` + empty：不带父会话的对话，但系统提示和工具表照抄（这两段缓存照样命中）。
#[tokio::test]
async fn a_blank_self_fork_still_shares_the_prompt_and_tools() {
    let (parent, child, _h, _env) = fork_turn(
        serde_json::json!({
            "subagent_type": "self",
            "context": "empty",
            "prompt": "单独查一件事",
            "description": "blank branch",
            "run_in_background": false,
        }),
        None,
    )
    .await;
    assert_eq!(child.system, parent.system);
    assert_eq!(child.tools, parent.tools);
    assert!(
        !child
            .history
            .iter()
            .any(|e| matches!(e, LogEvent::User(m) if m.text == "帮我看看这个项目")),
        "空白起步看不到父会话的对话：{:?}",
        child.history
    );
}

/// 角色 + fork = 预设叠加（docs/SUBAGENT-FORK.md 2.1）：前缀照抄父会话（系统提示、工具表、
/// 历史），角色说明追加在后面；角色工具集外的工具 schema 里看得见，但执行时被挡掉。
#[tokio::test]
async fn a_role_fork_overlays_the_role_without_touching_the_prefix() {
    let (parent, child, h, _env) = fork_turn(
        serde_json::json!({
            "subagent_type": "explore",
            "context": "fork",
            "prompt": "只读地看一下",
            "description": "overlay",
            "run_in_background": false,
        }),
        Some((
            "write_file".into(),
            serde_json::json!({ "target_file": "x.txt", "contents": "hi" }).to_string(),
        )),
    )
    .await;
    assert_eq!(child.system, parent.system, "叠加不动系统提示");
    assert_eq!(child.tools, parent.tools, "叠加不删工具");
    let n = parent.history.len();
    assert_eq!(child.history[..n], parent.history[..]);
    assert!(
        matches!(&child.history[n], LogEvent::SystemReminder(t) if t.contains("Role overlay")),
        "前缀之后先是角色叠加：{:?}",
        child.history[n]
    );

    let sub = h.root.require::<Subagents>(SUBAGENTS).unwrap();
    let snap = sub
        .list()
        .into_iter()
        .find(|s| s.subagent_type == "explore")
        .expect("有一个 explore 分支");
    let events = sub.events(&snap.id);
    let refused = events.iter().any(
        |e| matches!(e, LogEvent::ToolExecute { name, is_error: true, .. } if name == "write_file"),
    );
    assert!(refused, "只读角色调 write_file 被挡：{events:?}");
    assert!(!std::path::Path::new("x.txt").exists(), "没真写出文件");
    let lineage = snap.lineage.expect("记了来源");
    assert_eq!(lineage.context, dock_spine::lineage::Seed::Fork);
    assert_eq!(lineage.agent, "explore");
}

/// 记下每次请求、回一句正文的假模型。
struct Recorder(Arc<std::sync::Mutex<Vec<PromptRequest>>>);

impl Sampler for Recorder {
    fn sample<'a>(
        &'a self,
        request: PromptRequest,
        _on_delta: Box<dyn FnMut(StreamDelta) + Send + 'a>,
    ) -> BoxFuture<'a, LlmOutput> {
        self.0.lock().unwrap().push(request);
        Box::pin(async {
            LlmOutput {
                text: "好".into(),
                ..LlmOutput::default()
            }
        })
    }
}

/// 中途换预设走叠加（docs/SUBAGENT-FORK.md 2.1）：换了之后的请求头和换之前**一样**（缓存不丢），
/// 新预设的说明追加在历史后面；压缩之后并回系统提示（按新预设重拼）。
#[tokio::test]
async fn switching_presets_mid_session_overlays_instead_of_rebuilding_the_prompt() {
    let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
    let h = boot(Arc::new(Recorder(seen.clone()))).await;
    let page = h
        .root
        .require::<dock_spine::LoopHandle>(AGENT_LOOP)
        .unwrap();
    let presets = h.root.require::<AgentPresets>(AGENT_PRESETS).unwrap();
    presets.apply("code").unwrap();
    page.run("第一轮").await.unwrap();
    let first = seen.lock().unwrap().last().cloned().unwrap();

    presets.apply("minimal").unwrap();
    page.run("第二轮").await.unwrap();
    let second = seen.lock().unwrap().last().cloned().unwrap();
    assert_eq!(second.system, first.system, "请求头冻结，不重拼");
    assert_eq!(second.tools, first.tools, "工具表也不变");
    assert_eq!(
        second.history[..first.history.len()],
        first.history[..],
        "前缀和上一轮一样"
    );
    assert!(
        second.history.iter().any(|e| matches!(
            e,
            LogEvent::SystemReminder(t) if t.contains("Preset overlay") && t.contains("minimal")
        )),
        "叠加了新预设的说明：{:?}",
        second.history
    );

    // 再按一次同一个预设不再叠加。
    page.run("第三轮").await.unwrap();
    let third = seen.lock().unwrap().last().cloned().unwrap();
    let overlays = |r: &PromptRequest| {
        r.history
            .iter()
            .filter(|e| matches!(e, LogEvent::SystemReminder(t) if t.contains("Preset overlay")))
            .count()
    };
    assert_eq!(overlays(&third), 1);

    // 压缩：并回系统提示，下一步按当前预设（minimal）重拼。
    let sessions = h.root.require::<Sessions>(SESSIONS).unwrap();
    sessions.replace_compacted(vec![LogEvent::User("前情提要".into())]);
    page.run("第四轮").await.unwrap();
    let fourth = seen.lock().unwrap().last().cloned().unwrap();
    assert_ne!(
        fourth.tools, first.tools,
        "压缩后按新预设（minimal）重拼工具表"
    );
    assert_eq!(overlays(&fourth), 0, "叠加并回去了");
}

/// `detach` 只分得出自己：角色是子代理定义，不是一份完整的预设。
#[tokio::test]
async fn detach_is_only_for_self() {
    let h = boot(Arc::new(LastUser)).await;
    let tools = h.root.require::<Tools>(TOOLS).unwrap();
    let out = tools
        .execute(ToolCall {
            id: "d1".into(),
            name: "task".into(),
            arguments: serde_json::json!({
                "prompt": "去干",
                "description": "detach role",
                "subagent_type": "explore",
                "detach": true,
            })
            .to_string(),
        })
        .await;
    assert!(out.content.contains("只能分出自己"), "{}", out.content);
}

// —— 工作区隔离（docs/SUBAGENT-FORK.md 7.4）————————————————————————————————————

fn git(dir: &std::path::Path, args: &[&str]) -> String {
    let out = std::process::Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["-c", "user.name=t", "-c", "user.email=t@t"])
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

/// 一个有提交、还有没提交改动的 git 项目。
fn dirty_repo(dir: &std::path::Path) {
    std::fs::create_dir_all(dir).unwrap();
    git(dir, &["init", "-q"]);
    std::fs::write(dir.join("a.txt"), "one\n").unwrap();
    git(dir, &["add", "-A"]);
    git(dir, &["commit", "-qm", "init"]);
    std::fs::write(dir.join("a.txt"), "one\ndirty\n").unwrap();
}

/// 在当前 agent 的工作目录下写 `new.txt`（内容取参数 `text`）——看它到底在哪个目录干活。
fn touch_tool(tools: &Tools) -> cordis::Disposable {
    let body: dock_spine::ToolBody = Arc::new(|call: ToolCall| {
        Box::pin(async move {
            let v: serde_json::Value = serde_json::from_str(&call.arguments).unwrap_or_default();
            let text = v["text"].as_str().unwrap_or_default().to_string();
            let path = dock_spine::current_cwd().join("new.txt");
            std::fs::write(&path, text).unwrap();
            dock_spine::ToolResult {
                call_id: call.id,
                name: call.name,
                content: format!("wrote {}", path.display()),
                ..Default::default()
            }
        })
    });
    tools
        .register_dynamic(
            dock_spine::ToolSpec {
                name: "touch".into(),
                description: "write new.txt".into(),
                parameters_json: r#"{"type":"object","properties":{"text":{"type":"string"}}}"#
                    .into(),
            },
            body,
        )
        .unwrap()
}

/// 策略说隔离：git 项目里能写的分支在自己的工作树里干活（带着父会话没提交的改动），原项目不动；
/// 结果里带分支和改动统计、合回命令；收掉时还有没合的改动，工作树和分支留着。
#[tokio::test(flavor = "multi_thread")]
async fn a_writing_fork_works_in_its_own_worktree() {
    use dock_spine::spawn_plan::{SpawnPlan, SESSION_SPAWN};
    let home = tempfile::tempdir().unwrap();
    let repo = home.path().join("proj");
    dirty_repo(&repo);
    let _env = dock_base::test_env::scoped()
        .set("DOCK_HOME", home.path().join("dock-home"))
        .cwd(&repo);
    let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
    let h = boot(Arc::new(ForkScript {
        seen: seen.clone(),
        task_args: serde_json::json!({
            "subagent_type": "self",
            "prompt": "加个文件",
            "description": "writer",
            "run_in_background": false,
        }),
        child_call: Some((
            "touch".into(),
            serde_json::json!({ "text": "from the branch\n" }).to_string(),
        )),
    }))
    .await;
    h.root.require::<Sessions>(SESSIONS).unwrap().attach_disk();
    let _touch = touch_tool(&h.root.require::<Tools>(TOOLS).unwrap());
    let _d = h
        .root
        .on_waterfall(SESSION_SPAWN, |p: SpawnPlan, args| {
            let mut next = args.next::<SpawnPlan>().unwrap_or(p);
            next.isolate = next.git && !next.read_only;
            next
        })
        .unwrap();
    let page = h
        .root
        .require::<dock_spine::LoopHandle>(AGENT_LOOP)
        .unwrap();
    page.run("帮我看看这个项目").await.unwrap();

    assert!(!repo.join("new.txt").exists(), "原项目不动");
    let events = h.root.require::<Sessions>(SESSIONS).unwrap().events();
    let result = events
        .iter()
        .find_map(|e| match e {
            LogEvent::ToolExecute { name, content, .. } if name == "task" => Some(content.clone()),
            _ => None,
        })
        .expect("task 交回了结果");
    assert!(result.contains("[worktree]"), "{result}");
    assert!(result.contains("new.txt"), "改动统计：{result}");
    assert!(result.contains("apply --3way"), "合回命令：{result}");
    let branch = result
        .split_whitespace()
        .find(|w| w.starts_with("dock/"))
        .expect("报了分支")
        .to_string();
    assert_eq!(
        git(&repo, &["show", &format!("{branch}:new.txt")]),
        "from the branch"
    );
    assert_eq!(
        git(&repo, &["show", &format!("{branch}:a.txt")]),
        "one\ndirty",
        "带着父会话没提交的改动"
    );
    let child = seen
        .lock()
        .unwrap()
        .iter()
        .find(|r| is_child(r))
        .cloned()
        .unwrap();
    assert!(
        child.history.iter().any(
            |e| matches!(e, LogEvent::SystemReminder(t) if t.contains("isolated git worktree"))
        ),
        "告诉了它在工作树里"
    );

    // 收掉：改动还没合回去，留着。
    let sub = h.root.require::<Subagents>(SUBAGENTS).unwrap();
    let id = sub
        .list()
        .into_iter()
        .find(|s| s.subagent_type == "self")
        .unwrap()
        .id;
    sub.kill(&id);
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while sub.snapshot(&id).is_some_and(|s| s.running()) && std::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(
        git(&repo, &["branch", "--list", &branch]).contains(&branch),
        "没合的分支留着"
    );
}

/// 没人说隔离（没装策略）：共用父会话的目录，结果里没有工作树报告。
#[tokio::test(flavor = "multi_thread")]
async fn without_a_policy_a_fork_shares_the_workspace() {
    let home = tempfile::tempdir().unwrap();
    let repo = home.path().join("proj");
    dirty_repo(&repo);
    let _env = dock_base::test_env::scoped()
        .set("DOCK_HOME", home.path().join("dock-home"))
        .cwd(&repo);
    let h = boot(Arc::new(ForkScript {
        seen: Arc::new(std::sync::Mutex::new(Vec::new())),
        task_args: serde_json::json!({
            "subagent_type": "self",
            "prompt": "加个文件",
            "description": "writer",
            "run_in_background": false,
        }),
        child_call: Some((
            "touch".into(),
            serde_json::json!({ "text": "shared\n" }).to_string(),
        )),
    }))
    .await;
    h.root.require::<Sessions>(SESSIONS).unwrap().attach_disk();
    let _touch = touch_tool(&h.root.require::<Tools>(TOOLS).unwrap());
    let page = h
        .root
        .require::<dock_spine::LoopHandle>(AGENT_LOOP)
        .unwrap();
    page.run("帮我看看这个项目").await.unwrap();
    let sub = h.root.require::<Subagents>(SUBAGENTS).unwrap();
    let id = sub
        .list()
        .into_iter()
        .find(|s| s.subagent_type == "self")
        .unwrap()
        .id;
    assert!(
        repo.join("new.txt").exists(),
        "写进了共用目录：{:?}",
        sub.events(&id)
    );
    let events = h.root.require::<Sessions>(SESSIONS).unwrap().events();
    assert!(!events.iter().any(
        |e| matches!(e, LogEvent::ToolExecute { name, content, .. } if name == "task" && content.contains("[worktree]"))
    ));
}

// —— 到点提醒（P4，docs/SUBAGENT-FORK.md 第 5 节第 4 条）——————————————————————————————

/// 父会话派一个 general-purpose 孩子；孩子连着调 `noop` 六次再收尾。记下孩子的每次请求。
struct LongChild {
    seen: Arc<std::sync::Mutex<Vec<PromptRequest>>>,
}

fn is_long_child(r: &PromptRequest) -> bool {
    r.history
        .iter()
        .any(|e| matches!(e, LogEvent::User(m) if m.text.contains("checkin-task")))
}

impl Sampler for LongChild {
    fn sample<'a>(
        &'a self,
        request: PromptRequest,
        _on_delta: Box<dyn FnMut(StreamDelta) + Send + 'a>,
    ) -> BoxFuture<'a, LlmOutput> {
        let output = if is_long_child(&request) {
            self.seen.lock().unwrap().push(request.clone());
            let done = request
                .history
                .iter()
                .filter(|e| matches!(e, LogEvent::ToolExecute { name, .. } if name == "noop"))
                .count();
            if done < 6 {
                LlmOutput {
                    tool_calls: vec![ToolCall {
                        id: format!("n{done}"),
                        name: "noop".into(),
                        arguments: "{}".into(),
                    }],
                    ..LlmOutput::default()
                }
            } else {
                LlmOutput {
                    text: "全部做完".into(),
                    ..LlmOutput::default()
                }
            }
        } else if ran_tool(&request, "task") {
            LlmOutput {
                text: "收到".into(),
                ..LlmOutput::default()
            }
        } else {
            LlmOutput {
                tool_calls: vec![ToolCall {
                    id: "spawn".into(),
                    name: "task".into(),
                    arguments: serde_json::json!({
                        "subagent_type": "general-purpose",
                        "prompt": "checkin-task",
                        "description": "long",
                        "run_in_background": false,
                    })
                    .to_string(),
                }],
                ..LlmOutput::default()
            }
        };
        Box::pin(async move { output })
    }
}

/// 预设 `subagents.checkin.steps: 2`：孩子第 2、4、6 步前各收到一条提醒（写着步数、要它先汇报、
/// 接着做），不被停下——照样跑完六次调用、交回结果。
#[tokio::test]
async fn a_long_running_child_is_reminded_to_report_but_not_stopped() {
    let home = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(home.path().join("code")).unwrap();
    std::fs::write(
        home.path().join("code/agent.yml"),
        "id: code\nname: Code\nsubagents:\n  checkin:\n    steps: 2\n    minutes: 0\n    tokens: 0\n",
    )
    .unwrap();
    let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
    let root = Context::new();
    install_without_llm(&root).await.unwrap();
    root.plugin(turn(), ()).unwrap().wait().await.unwrap();
    root.provide(AGENT_PRESETS, AgentPresets::load(home.path().to_path_buf()))
        .unwrap();
    root.plugin(tool_task(), TaskConfig::default())
        .unwrap()
        .wait()
        .await
        .unwrap();
    root.provide(
        LLM,
        Llm::from_sampler(root.clone(), Arc::new(LongChild { seen: seen.clone() })),
    )
    .unwrap();
    root.plugin(agent_loop(), ()).unwrap().wait().await.unwrap();
    let _noop = {
        let tools = root.require::<Tools>(TOOLS).unwrap();
        let body: dock_spine::ToolBody = Arc::new(|call: ToolCall| {
            Box::pin(async move {
                dock_spine::ToolResult {
                    call_id: call.id,
                    name: call.name,
                    content: "ok".into(),
                    ..Default::default()
                }
            })
        });
        tools
            .register_dynamic(
                dock_spine::ToolSpec {
                    name: "noop".into(),
                    description: "noop".into(),
                    parameters_json: r#"{"type":"object","properties":{}}"#.into(),
                },
                body,
            )
            .unwrap()
    };
    root.require::<dock_spine::LoopHandle>(AGENT_LOOP)
        .unwrap()
        .run("开始")
        .await
        .unwrap();

    let seen = seen.lock().unwrap().clone();
    assert_eq!(seen.len(), 7, "六次调用 + 收尾，一次没少");
    let checkins = |r: &PromptRequest| {
        r.history
            .iter()
            .filter_map(|e| match e {
                LogEvent::SystemReminder(t) if t.contains("Check-in") => Some(t.clone()),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    assert!(checkins(&seen[1]).is_empty(), "第 1 步之后还没到");
    let last = checkins(seen.last().unwrap());
    assert_eq!(last.len(), 3, "第 2、4、6 步各一条：{last:?}");
    assert!(last[0].contains("2 steps"), "{}", last[0]);
    assert!(last[2].contains("6 steps"), "{}", last[2]);
    assert!(last[0].contains("not a stop signal"), "{}", last[0]);
    let main = root.require::<Sessions>(SESSIONS).unwrap().events();
    assert!(
        main.iter().any(
            |e| matches!(e, LogEvent::ToolExecute { name, content, .. } if name == "task" && content.contains("全部做完"))
        ),
        "孩子跑完交回了结果"
    );
}

// —— fork 之后自己压缩（P4，docs/SUBAGENT-FORK.md 第 5 节第 3 条）——————————————————————

/// 摘要请求（不带工具表）回一段够长的摘要并记下来；其余照 [`ForkScript`]。
struct ForkThenCompact {
    inner: ForkScript,
    summaries: Arc<std::sync::Mutex<Vec<PromptRequest>>>,
    /// 父会话只派一次（它自己压缩之后历史里看不到那次 `task` 了）。
    spawned: AtomicBool,
}

impl Sampler for ForkThenCompact {
    fn sample<'a>(
        &'a self,
        request: PromptRequest,
        on_delta: Box<dyn FnMut(StreamDelta) + Send + 'a>,
    ) -> BoxFuture<'a, LlmOutput> {
        if request.tools.is_empty() {
            self.summaries.lock().unwrap().push(request);
            let text = "摘要".repeat(300);
            return Box::pin(async move {
                LlmOutput {
                    text,
                    ..LlmOutput::default()
                }
            });
        }
        if !is_child(&request) && self.spawned.swap(true, Ordering::SeqCst) {
            self.inner.seen.lock().unwrap().push(request);
            return Box::pin(async {
                LlmOutput {
                    text: "主线收尾".into(),
                    ..LlmOutput::default()
                }
            });
        }
        self.inner.sample(request, on_delta)
    }
}

/// 不在分出前替它压缩：父会话没到门槛照常 fork，子代理带着整段对话加上一大段任务过了门槛，
/// 第一步之前**自己**压缩（窗口跟父会话的走）。摘要请求带的是冻结的请求头——系统提示和历史前缀
/// 还是父会话那一份（角色叠加时也一样），上游前缀缓存照样命中。压完接着把活干完。
#[tokio::test]
async fn a_forked_child_over_the_threshold_compacts_itself() {
    let home = tempfile::tempdir().unwrap();
    let _env = dock_base::test_env::scoped()
        .set("DOCK_HOME", home.path().join("dock-home"))
        .cwd(home.path());
    let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
    let summaries = Arc::new(std::sync::Mutex::new(Vec::new()));
    let h = boot(Arc::new(ForkThenCompact {
        inner: ForkScript {
            seen: seen.clone(),
            task_args: serde_json::json!({
                "subagent_type": "general-purpose",
                "context": "fork",
                "prompt": "z".repeat(40_000),
                "description": "big",
                "run_in_background": false,
            }),
            child_call: None,
        },
        summaries: summaries.clone(),
        spawned: AtomicBool::new(false),
    }))
    .await;
    h.root
        .plugin(dock_spine::compact(), ())
        .unwrap()
        .wait()
        .await
        .unwrap();
    let main = h.root.require::<Sessions>(SESSIONS).unwrap();
    main.attach_disk();
    main.set_window(8_000);
    h.root
        .require::<dock_spine::LoopHandle>(AGENT_LOOP)
        .unwrap()
        .run("帮我看看这个项目")
        .await
        .unwrap();

    let seen = seen.lock().unwrap().clone();
    let parent = seen.iter().find(|r| !is_child(r)).cloned().unwrap();
    let summary = summaries
        .lock()
        .unwrap()
        .iter()
        .find(|r| is_child(r))
        .cloned()
        .expect("子代理自己压缩了一次");
    assert_eq!(summary.system, parent.system, "摘要请求用冻结的系统提示");
    // `PreStep` / `Prompt` 是日志里的标记，三条 wire 都不发；比上线的那部分。
    let wire = |h: &[LogEvent]| {
        h.iter()
            .filter(|e| !matches!(e, LogEvent::PreStep | LogEvent::Prompt(_)))
            .cloned()
            .collect::<Vec<_>>()
    };
    let (parent_wire, summary_wire) = (wire(&parent.history), wire(&summary.history));
    let n = parent_wire.len();
    assert_eq!(
        summary_wire[..n],
        parent_wire[..],
        "摘要请求的历史前缀还是父会话那一份"
    );
    let events = main.events();
    assert!(
        events.iter().any(
            |e| matches!(e, LogEvent::ToolExecute { name, content, .. } if name == "task" && content.contains("分支做完了"))
        ),
        "压完接着干完、交回了结果"
    );
}

/// 升格没开成页（这里没有分页服务）：子代理的工作树还回它的槽位，退出收尾照样收得到；
/// 以前先 `take()` 走了，失败后既不在子代理那、也没进新会话，成了孤儿。
#[tokio::test(flavor = "multi_thread")]
async fn a_failed_promote_hands_the_worktree_back() {
    use dock_spine::spawn_plan::{SpawnPlan, SESSION_SPAWN};
    let home = tempfile::tempdir().unwrap();
    let repo = home.path().join("proj");
    dirty_repo(&repo);
    let _env = dock_base::test_env::scoped()
        .set("DOCK_HOME", home.path().join("dock-home"))
        .cwd(&repo);
    let h = boot(Arc::new(ForkScript {
        seen: Arc::new(std::sync::Mutex::new(Vec::new())),
        task_args: serde_json::json!({
            "subagent_type": "self",
            "prompt": "只看看",
            "description": "reader",
            "run_in_background": false,
        }),
        child_call: None,
    }))
    .await;
    h.root.require::<Sessions>(SESSIONS).unwrap().attach_disk();
    let _d = h
        .root
        .on_waterfall(SESSION_SPAWN, |p: SpawnPlan, args| {
            let mut next = args.next::<SpawnPlan>().unwrap_or(p);
            next.isolate = next.git;
            next
        })
        .unwrap();
    h.root
        .require::<dock_spine::LoopHandle>(AGENT_LOOP)
        .unwrap()
        .run("帮我看看这个项目")
        .await
        .unwrap();
    let subs = h.root.require::<Subagents>(SUBAGENTS).unwrap();
    let id = subs.list().into_iter().next().expect("派过一个分支").id;
    let branches = || git(&repo, &["branch", "--list", "dock/*"]);
    assert!(!branches().is_empty(), "分支在自己的工作树里");

    let err = dock_spine::promote_subagent(&h.root, &id)
        .await
        .unwrap_err();
    assert!(err.contains("分页服务"), "{err}");

    assert!(subs.settle_worktrees().is_empty(), "没改动不留");
    assert!(
        branches().is_empty(),
        "工作树还回了子代理，退出收尾收得到它"
    );
}

/// Dock 退出前收工作树：闲着的分支没改动，树和分支都删掉；有没合改动的留分支。
#[tokio::test(flavor = "multi_thread")]
async fn exiting_settles_the_worktrees_of_idle_children() {
    use dock_spine::spawn_plan::{SpawnPlan, SESSION_SPAWN};
    let home = tempfile::tempdir().unwrap();
    let repo = home.path().join("proj");
    dirty_repo(&repo);
    let _env = dock_base::test_env::scoped()
        .set("DOCK_HOME", home.path().join("dock-home"))
        .cwd(&repo);
    let h = boot(Arc::new(ForkScript {
        seen: Arc::new(std::sync::Mutex::new(Vec::new())),
        task_args: serde_json::json!({
            "subagent_type": "self",
            "prompt": "只看看",
            "description": "reader",
            "run_in_background": false,
        }),
        child_call: None,
    }))
    .await;
    h.root.require::<Sessions>(SESSIONS).unwrap().attach_disk();
    let _d = h
        .root
        .on_waterfall(SESSION_SPAWN, |p: SpawnPlan, args| {
            let mut next = args.next::<SpawnPlan>().unwrap_or(p);
            next.isolate = next.git;
            next
        })
        .unwrap();
    h.root
        .require::<dock_spine::LoopHandle>(AGENT_LOOP)
        .unwrap()
        .run("帮我看看这个项目")
        .await
        .unwrap();
    let trees = home.path().join("dock-home").join("worktrees");
    let count = || std::fs::read_dir(&trees).map(|d| d.count()).unwrap_or(0);
    let branches = || git(&repo, &["branch", "--list", "dock/*"]);
    assert_eq!(count(), 1, "闲着的孩子还挂着一棵树");
    assert!(!branches().is_empty());

    let kept = h
        .root
        .require::<Subagents>(SUBAGENTS)
        .unwrap()
        .settle_worktrees();
    assert!(kept.is_empty(), "没改动不留：{kept:?}");
    // 工作树在 `worktrees/<id>/<仓库名>/`：收掉后里面不剩东西。
    let left: usize = std::fs::read_dir(&trees)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| std::fs::read_dir(e.path()).map(|d| d.count()).unwrap_or(0))
        .sum();
    assert_eq!(left, 0, "树删掉了");
    assert!(branches().is_empty(), "没改动的分支删掉了");
}
