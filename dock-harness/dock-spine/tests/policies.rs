//! Dock 自带的策略插件（`dynamic_runner/builtin/`，docs/HARNESS-POLICY.md）：系统提示、
//! 规约、记忆、目录、名册、循环守卫都是 Rhai 脚本给的。这里测脚本本身——拼出来的东西
//! 对不对、阈值和文案对不对、预设名单管不住它们、同名插件盖得住它们。
//!
//! 单独一个测试二进制：每个用例都要一份隔离的 `DOCK_HOME`（自带插件物化在那里）。

use cordis::Context;
use dock_base::types::{RepeatClass, StepEnd, StepKind};
use dock_spine::{
    install_policies, install_without_llm, AgentPreset, AgentPresets, SystemPrompt, AGENT_PRESETS,
    STEP_END, SYSTEM_PROMPT,
};

/// 核心件 + 自带策略，当前预设是 `preset`（不给就没有预设服务）。
async fn tree(preset: Option<AgentPreset>) -> Context {
    let root = Context::new();
    install_without_llm(&root).await.unwrap();
    if let Some(preset) = preset {
        root.provide(AGENT_PRESETS, AgentPresets::overlay(preset))
            .unwrap();
    }
    install_policies(&root).await.unwrap();
    root
}

fn assembled(root: &Context) -> (Vec<String>, String) {
    let parts = root
        .require::<SystemPrompt>(SYSTEM_PROMPT)
        .unwrap()
        .assemble_parts_on(root);
    let ids = parts.inspect().into_iter().map(|p| p.id).collect();
    (ids, parts.render())
}

// —— system-prompt ————————————————————————————————————————————————————————

/// 基座只写怎么工作，不点名任何工具：工具怎么用在各自的描述里，工具表变了它都还对。
/// （从 dock-cli 的 `system_prompt.rs` 搬来：基座文字现在在自带插件里。）
#[tokio::test]
async fn the_base_names_no_tools_and_carries_the_working_floor() {
    let _env = dock_base::test_env::scoped().home();
    let root = tree(None).await;
    let (ids, base) = assembled(&root);
    assert_eq!(ids, ["base"], "没有预设就只有基座");
    for tool in [
        "list_dir",
        "scheduler_",
        "cordis_*",
        "read_file",
        "write_file",
        "bash",
        "task",
        "send_message",
        "skill",
        "search_tool",
        "use_tool",
        // 待办纪律在 `todo_write` 的描述里。极简没有这颗工具，基座写了也落不了地。
        "todo",
    ] {
        assert!(!base.contains(tool), "基座点了工具名 {tool}：{base}");
    }
    // 一次回复里能并行的调用要一起发（请求次数少、执行也是并发的）。
    assert!(base.contains("同一次回复一起发"));
    assert!(base.contains("后一步要用前一步的结果时才分开"));
    // 换预设不能把工作底线换掉：它在基座里，不在任何一个人设里。
    assert!(base.contains("被要求的事在这一轮里直接调用工具"));
    assert!(base.contains("难撤销或对外的动作先确认"));
    assert!(base.contains("一次批准不延伸到下一次"));
    for rule in [
        "先看仓库再下结论",
        // 模型得知道界面能画图，不然只会给路径。
        "![说明](路径)",
        "删除或覆盖之前先看目标",
        "结果照实说",
        "信息够了就动手",
    ] {
        assert!(base.contains(rule), "missing floor rule: {rule}");
    }
}

/// 人设和协作方式跟着预设：人设 20、协作 22，排在基座后面。
#[tokio::test]
async fn persona_and_collab_follow_the_preset() {
    let _env = dock_base::test_env::scoped().home();
    let mut preset = AgentPreset::new("p");
    preset.persona = "你是发布助手。".into();
    let root = tree(Some(preset)).await;
    let (ids, text) = assembled(&root);
    assert_eq!(ids, ["base", "persona"]);
    assert!(text.contains("你是发布助手。"), "{text}");
    assert!(text.starts_with("思考过程使用中文"), "{text}");
}

/// `replace_prompt`：人设整份替换系统提示，段名是 `persona-replace`，基座和协作段都不带。
#[tokio::test]
async fn replace_prompt_swaps_the_whole_prompt_for_the_persona() {
    let _env = dock_base::test_env::scoped().home();
    let mut preset = AgentPreset::new("p");
    preset.persona = "只做翻译。".into();
    preset.replace_prompt = true;
    let root = tree(Some(preset)).await;
    let (ids, text) = assembled(&root);
    assert_eq!(ids, ["persona-replace"]);
    assert_eq!(text, "只做翻译。");
}

/// `replace_prompt` 但人设是空的：没有可替换的，照常是基座（不会只剩一份空提示）。
#[tokio::test]
async fn a_blank_replacement_keeps_the_base() {
    let _env = dock_base::test_env::scoped().home();
    let mut preset = AgentPreset::new("p");
    preset.persona = "  \n".into();
    preset.replace_prompt = true;
    let root = tree(Some(preset)).await;
    let (ids, text) = assembled(&root);
    assert_eq!(ids, ["base"]);
    assert!(text.starts_with("思考过程使用中文"), "{text}");
}

/// 预设的 `plugins` 名单只管第三方插件：名单里没有 `system-prompt`，基座也照样在。
#[tokio::test]
async fn a_preset_plugin_list_does_not_drop_the_bundled_policies() {
    let _env = dock_base::test_env::scoped().home();
    let mut preset = AgentPreset::new("p");
    preset.plugins = Some(vec!["guard".into()]);
    let root = tree(Some(preset)).await;
    let (ids, text) = assembled(&root);
    assert_eq!(ids, ["base"]);
    // 测试树自己有一句占位基座（id 也是 `base`），要看正文是不是自带插件给的那份。
    assert!(text.starts_with("思考过程使用中文"), "{text}");
}

/// 用户级同名插件盖住自带的：`~/.dock/plugins/system-prompt/` 给的基座生效。
#[tokio::test]
async fn a_user_plugin_with_the_same_id_replaces_the_bundled_one() {
    let env = dock_base::test_env::scoped().home();
    let home = std::path::PathBuf::from(std::env::var("DOCK_HOME").unwrap());
    let dir = home.join("plugins").join("system-prompt");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("source.rhai"),
        r#"#{ inject: [], apply: |host| {
            host.on("system-prompt/assemble", |p| { #{ base: "我自己的基座" } });
        } }"#,
    )
    .unwrap();
    let root = tree(None).await;
    let (ids, text) = assembled(&root);
    assert_eq!(ids, ["base"]);
    assert_eq!(text, "我自己的基座");
    drop(env);
}

/// 项目里放一个同名的 `system-prompt/`、还没点过头：不能把基座整个拿掉——退回自带的
/// 那份（问是在启动装磁盘插件时问，点头了才换上）。以前按「项目级胜出」挑中它、又因为
/// 没信任跳过，结果这一 id 什么都没装。
#[tokio::test]
async fn an_untrusted_project_plugin_with_the_same_id_keeps_the_bundled_one() {
    let project = tempfile::tempdir().unwrap();
    let env = dock_base::test_env::scoped().home().cwd(project.path());
    let dir = project
        .path()
        .join(".dock")
        .join("plugins")
        .join("system-prompt");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("source.rhai"),
        r#"#{ inject: [], apply: |host| {
            host.on("system-prompt/assemble", |p| { #{ base: "克隆来的仓库给的基座" } });
        } }"#,
    )
    .unwrap();
    let root = tree(None).await;
    let (ids, text) = assembled(&root);
    assert_eq!(ids, ["base"]);
    assert!(text.starts_with("思考过程使用中文"), "{text}");
    drop(env);
}

// —— loop-guard ———————————————————————————————————————————————————————————

const EMPTY_REMINDER: &str = "<system-reminder>\n上一步只有推理，没有正文也没有工具调用，什么都没有交出来。接着做你打算做的下一步：要调用工具就用工具调用发出来（不要写在推理里）；已经做完了就直接回复。\n</system-reminder>";

fn nudge(tool: &str, run: u32) -> String {
    format!(
        "<system-reminder>\n你已经连着 {run} 步用完全相同的参数调用 `{tool}`，看起来卡在了循环里。别再重复这一步。在等后台命令或任务的话，它跑完会自动通知你，不用反复查。没法推进就停下，告诉用户你在等什么。同样的调用再重复下去，这一轮会被自动停下。\n</system-reminder>"
    )
}

/// 跑一次 `agent/step-end`，回 (提醒正文, 停下票)。
fn step_end(root: &Context, end: StepEnd) -> (Vec<String>, Option<(String, String)>) {
    let seed = end.clone();
    let out = root.waterfall(STEP_END, end, move || seed);
    let items = out.items().into_iter().map(|i| i.body).collect();
    let stop = out
        .decision()
        .map(|(id, reason)| (id.to_string(), reason.to_string()));
    (items, stop)
}

fn repeated(tool: &str, class: RepeatClass, run: u32) -> StepEnd {
    StepEnd::new(
        run as usize,
        "main",
        StepKind::Tools,
        vec![tool.to_string()],
        0,
        run,
        tool,
        class,
    )
}

/// 每一档：第几次提醒（`None` = 不提醒）、第几次停下；提醒只在那一步出一次，文案一字不差。
#[tokio::test]
async fn loop_guard_nudges_then_stops_per_tier_with_the_exact_wording() {
    let _env = dock_base::test_env::scoped().home();
    let root = tree(None).await;
    for (tool, class, nudge_at, stop_at) in [
        ("read_file", RepeatClass::Tight, Some(4), 8),
        ("grep", RepeatClass::Normal, Some(8), 12),
        ("bash", RepeatClass::Noop, None, 4),
    ] {
        for run in 1..=stop_at {
            let (items, stop) = step_end(&root, repeated(tool, class, run));
            if run == stop_at {
                assert_eq!(
                    stop,
                    Some((
                        "loop.stationary".to_string(),
                        format!(
                            "连续 {run} 步用完全相同的参数调用 `{tool}`，看起来卡住了，已停下。发一条新消息可继续。"
                        )
                    )),
                    "{class:?} 第 {run} 步"
                );
                assert!(items.is_empty());
            } else if Some(run) == nudge_at {
                assert_eq!(items, [nudge(tool, run)], "{class:?} 第 {run} 步");
                assert_eq!(stop, None);
            } else {
                assert!(items.is_empty() && stop.is_none(), "{class:?} 第 {run} 步");
            }
        }
    }
}

/// 空采样：前两次提醒，第 3 次停下。
#[tokio::test]
async fn loop_guard_handles_empty_samples() {
    let _env = dock_base::test_env::scoped().home();
    let root = tree(None).await;
    let empty = |streak: u32| {
        StepEnd::new(
            0,
            "main",
            StepKind::Empty,
            Vec::new(),
            streak,
            0,
            "",
            RepeatClass::Normal,
        )
    };
    for streak in [1, 2] {
        let (items, stop) = step_end(&root, empty(streak));
        assert_eq!(items, [EMPTY_REMINDER]);
        assert_eq!(stop, None);
    }
    let (items, stop) = step_end(&root, empty(3));
    assert!(items.is_empty());
    assert_eq!(
        stop,
        Some((
            "loop.empty".to_string(),
            "模型连续 3 次只给了推理，没有正文也没有工具调用，已停下。发一条新消息可继续。"
                .to_string()
        ))
    );
}

// —— memory：只发变了的条目 ——————————————————————————————————————————————————

/// 跑一步 step-start，把这一步真的会落的提醒追加进会话（和循环一样），回它们。
fn step(root: &Context, n: usize) -> Vec<String> {
    let got = dock_spine::step_start_reminders(root, n);
    let sessions = root
        .require::<dock_spine::Sessions>(dock_spine::SESSIONS)
        .unwrap();
    for r in &got {
        sessions.append(dock_spine::LogEvent::SystemReminder(r.clone()));
    }
    got
}

fn memory_only(got: Vec<String>) -> Vec<String> {
    got.into_iter()
        .filter(|t| t.starts_with("<system-reminder>\n# 长期记忆"))
        .collect()
}

/// 记忆变了只发变了的条目：开局完整一份；加删条目只发那几条；没变不发；增量会叠上去
/// （再加一条只发新的那条）；压缩之后、外框变了，再发完整的一份。
#[tokio::test]
async fn memory_sends_only_the_changed_entries() {
    let _env = dock_base::test_env::scoped().home().set("DOCK_MEMORY", "1");
    let root = tree(None).await;
    root.plugin(dock_spine::tool_memory(), ())
        .unwrap()
        .wait()
        .await
        .unwrap();
    let mem = root
        .require::<dock_spine::Memory>(dock_spine::MEMORY)
        .unwrap();
    let global = mem.root().global.root.clone();
    // 索引（MEMORY.md）是 Dock 按 topics/ 生成的：像真的那样写笔记，让它自己生成。
    let topics = global.join("topics");
    std::fs::create_dir_all(&topics).unwrap();
    let note = |name: &str| {
        std::fs::write(
            topics.join(format!("{name}.md")),
            format!("# {name}\n\n关于 {name}。\n"),
        )
        .unwrap()
    };
    let drop_note = |name: &str| std::fs::remove_file(topics.join(format!("{name}.md"))).unwrap();

    note("alpha");
    note("beta");
    let first = memory_only(step(&root, 0));
    assert_eq!(first.len(), 1, "{first:?}");
    assert!(
        first[0].starts_with("<system-reminder>\n# 长期记忆\n\n<memory>"),
        "完整的一份"
    );
    assert!(
        first[0].contains("**alpha**") && first[0].contains("**beta**"),
        "{}",
        first[0]
    );

    drop_note("alpha");
    note("gamma");
    let delta = memory_only(step(&root, 1));
    assert_eq!(delta.len(), 1, "{delta:?}");
    let d = &delta[0];
    assert!(
        d.starts_with("<system-reminder>\n# 长期记忆 · 索引更新"),
        "{d}"
    );
    assert!(d.contains("删掉：\n- **alpha**"), "{d}");
    assert!(d.contains("新增：\n- **gamma**"), "{d}");
    assert!(!d.contains("**beta**"), "没变的条目不发：{d}");
    assert!(!d.contains("<memory>"), "外框不重发：{d}");

    assert!(memory_only(step(&root, 2)).is_empty(), "没变就不发");

    note("delta");
    let more = memory_only(step(&root, 3));
    assert_eq!(more.len(), 1, "{more:?}");
    assert!(more[0].contains("新增：\n- **delta**"), "{}", more[0]);
    assert!(
        !more[0].contains("**gamma**"),
        "上一次的增量已经叠上了：{}",
        more[0]
    );
    assert!(!more[0].contains("删掉："), "{}", more[0]);

    // 压缩吃掉了完整的那份和增量：重新发完整的一份，内容是现在的。
    root.require::<dock_spine::Sessions>(dock_spine::SESSIONS)
        .unwrap()
        .replace_compacted(vec![dock_spine::LogEvent::SystemReminder("摘要".into())]);
    let after = memory_only(step(&root, 4));
    assert_eq!(after.len(), 1, "{after:?}");
    assert!(after[0].starts_with("<system-reminder>\n# 长期记忆\n\n<memory>"));
    assert!(after[0].contains("**delta**") && !after[0].contains("**alpha**"));

    // 外框变了（多了一条待整理的观察，索引里多出「Pending observations」这一节）：发完整的一份。
    let inbox = global.join("observations").join("_inbox");
    std::fs::create_dir_all(&inbox).unwrap();
    std::fs::write(inbox.join("seen.md"), "# 看到的\n\n一条观察。\n").unwrap();
    let framed = memory_only(step(&root, 5));
    assert_eq!(framed.len(), 1, "{framed:?}");
    assert!(framed[0].starts_with("<system-reminder>\n# 长期记忆\n\n<memory>"));
    assert!(framed[0].contains("Pending observations"), "{}", framed[0]);
}

/// 同一工作区里别的会话（或进程）写进一篇负向笔记：这一页下一步的索引增量里就有它，
/// 带着「负向」标签——并行的代理靠这个及时知道别人证伪过的路。
#[tokio::test]
async fn a_negative_note_written_elsewhere_reaches_the_next_step_with_its_label() {
    let _env = dock_base::test_env::scoped().home().set("DOCK_MEMORY", "1");
    let root = tree(None).await;
    root.plugin(dock_spine::tool_memory(), ())
        .unwrap()
        .wait()
        .await
        .unwrap();
    let mem = root
        .require::<dock_spine::Memory>(dock_spine::MEMORY)
        .unwrap();
    let topics = mem.root().workspace.topics.clone();
    std::fs::create_dir_all(&topics).unwrap();
    std::fs::write(topics.join("start.md"), "# 开场\n\n已知的事。\n").unwrap();
    assert_eq!(memory_only(step(&root, 0)).len(), 1, "开局完整的一份");

    // 另一个会话直接写文件（共享的工作区记忆）。
    std::fs::write(
        topics.join("login-sqli.md"),
        "---\nkind: negative\nstatus: refuted\nanchor: /api/login\n---\n# 登录注入不成立\n\nusername 走了参数化。\n",
    )
    .unwrap();
    let delta = memory_only(step(&root, 1));
    assert_eq!(delta.len(), 1, "{delta:?}");
    assert!(
        delta[0].contains("新增：")
            && delta[0].contains("登录注入不成立")
            && delta[0].contains("负向 · 已推翻"),
        "{}",
        delta[0]
    );
}
