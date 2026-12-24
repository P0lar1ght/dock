//! 分页的组合根冒烟：真的按 `tab_mount()` 装一页出来，验会话是两份、
//! 全局服务仍是一份。

use cordis::Context;
use dock_cli::{session_actor, tab_mount};
use dock_spine::{
    agent_loop, goal_service, goal_tool_registration, install_fakes, permissions, settings,
    todo_service, todo_tool_registration, tool_task, AgentPresets, AppSettings, Goal, LlmOutput,
    LogEvent, Mcp, PermissionMode, Permissions, PreStep, Sessions, Subagents, TaskConfig, Todos,
    ToolCall, Tools, TurnEnd, AGENT_PRESETS, GOAL, MCP, PERMISSIONS, PRE_STEP, SESSIONS, SETTINGS,
    SUBAGENTS, TODOS, TOOLS, TURN, TURN_END,
};
use dock_spine::{tabs, SessionRef, TabKind, Tabs, SESSION_PORT, TABS};
use dock_tui::{carry_back, prompt, theme, PromptWidget, TUI_PROMPT};

/// 每个测试自己一个隔离的 `DOCK_HOME`，免得读到本机 `~/.dock`，也免得
/// 并行跑的测试抢同一个分页目录（分页目录按页号命名，两页都叫 `main#2`）。
fn isolated_home() {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    // 按 pid 起名、先清空：进程号会复用，不清的话会接着用上一轮某个同号进程留下的
    // `$DOCK_HOME`。活着的进程不会同号，清它是安全的。
    let dir = std::env::temp_dir().join(format!("dock-tabs-test-{}-{n}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::env::set_var("DOCK_HOME", &dir);
    std::env::set_var("DOCK_AGENTS_HOME", dir.join(".agents"));
    std::env::set_var("DOCK_CUA_DRIVER", "off");
}

/// `boot()` 的结果：根上下文 + 串行锁。解引用成 `Context`，用例照常 `root.get(..)`。
///
/// 为什么要串行：同一个测试二进制里的用例**共用 pid**，而 `DOCK_HOME` 是进程级
/// 环境变量（`isolated_home` 后设的会盖掉先设的），分页的临时目录
/// `sessions/<cwd>/tabs/<pid>/main#2` 实际上是大家共用的。生产里一个进程只有一个
/// `"tabs"`，不存在这种并发，所以这里让开页的用例一个一个来，而不是改产品代码或
/// 放宽断言。
struct Booted {
    root: Context,
    _serial: tokio::sync::MutexGuard<'static, ()>,
}

impl std::ops::Deref for Booted {
    type Target = Context;

    fn deref(&self) -> &Context {
        &self.root
    }
}

async fn boot() -> Booted {
    boot_with_llm(None).await
}

/// 同 [`boot`]，模型换成给定的假模型（`None` = echo）。另挂多会话原语。
async fn boot_with_llm(sampler: Option<std::sync::Arc<dyn dock_spine::Sampler>>) -> Booted {
    static SERIAL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let serial = SERIAL.lock().await;
    isolated_home();
    let root = Context::new();
    match sampler {
        None => install_fakes(&root).await.unwrap(),
        Some(sampler) => {
            dock_spine::install_without_llm(&root).await.unwrap();
            root.provide(
                dock_spine::LLM,
                dock_spine::Llm::from_sampler(root.clone(), sampler),
            )
            .unwrap();
            // 第 1 页自己的会话 actor 要 `"turn"`（分页各自挂一份），插件叫醒的是第 1 页。
            root.plugin(dock_spine::turn(), ())
                .unwrap()
                .wait()
                .await
                .unwrap();
            // 子代理服务要在会话 actor 之前挂（产品里 install_app 也是）：闲着的页靠它的
            // 信箱被叫醒（插件 `host.followup`）。
            let home = std::path::PathBuf::from(std::env::var("DOCK_HOME").unwrap());
            root.provide(AGENT_PRESETS, AgentPresets::load(home.join("presets")))
                .unwrap();
            root.plugin(tool_task(), TaskConfig::default())
                .unwrap()
                .wait()
                .await
                .unwrap();
        }
    }
    root.plugin(dock_orchestrator::orchestrator(), ())
        .unwrap()
        .wait()
        .await
        .unwrap();
    // 第 1 页就是根。分页子树由 `tab_mount` 再挂一份，这里补上根上那一份。
    root.plugin(goal_service(), ())
        .unwrap()
        .wait()
        .await
        .unwrap();
    root.plugin(goal_tool_registration(), ())
        .unwrap()
        .wait()
        .await
        .unwrap();
    root.plugin(todo_service(), ())
        .unwrap()
        .wait()
        .await
        .unwrap();
    root.plugin(todo_tool_registration(), ())
        .unwrap()
        .wait()
        .await
        .unwrap();
    root.plugin(dock_spine::page_service(), ())
        .unwrap()
        .wait()
        .await
        .unwrap();
    root.plugin(agent_loop(), ()).unwrap().wait().await.unwrap();
    // 系统提示、规约、日常聊天背景……是自带策略插件给的，和 `install_app` 一样装上。
    dock_spine::install_policies(&root).await.unwrap();
    // 但不要自带的工作区策略：测试进程的 cwd 在 Dock 仓库里，它会给能写的子代理在这个仓库
    // 建隔离工作树和分支（真跑出来过）。这里的用例本来就不测隔离（隔离在 spine 里测）。
    root.require::<dock_spine::DynamicRunner>(dock_spine::DYNAMIC_CORDIS_RUNNER)
        .unwrap()
        .set_disk_enabled_at(&dock_spine::bundled_root().join("workspace"), false)
        .await
        .unwrap();
    root.plugin(session_actor(), ())
        .unwrap()
        .wait()
        .await
        .unwrap();
    // 第一页（根）的视图在真实启动里由组合根（`main` 里的 `views()` 循环）挂；
    // 这里只补测试要用到的两个。
    root.plugin(theme(), ()).unwrap().wait().await.unwrap();
    root.plugin(prompt(), ()).unwrap().wait().await.unwrap();
    root.plugin(tabs(), tab_mount())
        .unwrap()
        .wait()
        .await
        .unwrap();
    Booted {
        root,
        _serial: serial,
    }
}

#[tokio::test]
async fn a_new_tab_runs_its_own_session() {
    let root = boot().await;
    let tabs = root.get::<Tabs>(TABS).unwrap();

    let main = root.get::<Sessions>(SESSIONS).unwrap();
    main.append(LogEvent::User("主线的话".into()));

    tabs.open().await.unwrap();
    let tab_ctx = tabs.active_ctx();

    let tab_sessions = tab_ctx
        .get::<Sessions>(SESSIONS)
        .expect("分页要有自己的会话");
    assert!(
        tab_sessions.events().is_empty(),
        "空白新页不该带着主线的历史"
    );
    assert!(
        tab_sessions.is_main(),
        "分页是并列的主线，不是子代理（否则系统提示会按子代理裁）"
    );
    assert_ne!(tab_sessions.identity(), main.identity());

    // 反向也要成立：新页开出来没动过主会话。
    assert_eq!(main.events().len(), 1, "开分页不该碰主会话");

    // 每页各有一个会话 actor（排队 / working 是分开的）。
    assert!(tab_ctx.get::<SessionRef>(SESSION_PORT).is_some());

    // 没被 isolate 的名字照旧落回根：一张工具表的不变式还在。
    assert!(tab_ctx.get::<Tools>(TOOLS).is_some(), "工具表该落回根");
}

/// `/tab fork`：新页带着来源页的上下文**快照**，两边从此各写各的。
#[tokio::test]
async fn fork_snapshots_the_context_and_remembers_its_origin() {
    let root = boot().await;
    let tabs = root.get::<Tabs>(TABS).unwrap();
    let main = root.get::<Sessions>(SESSIONS).unwrap();
    main.append(LogEvent::User("怎么改这个 bug".into()));
    main.append(LogEvent::LlmStream(LlmOutput {
        text: "先看 config.rs".into(),
        ..Default::default()
    }));

    tabs.fork().await.unwrap();
    let fork_ctx = tabs.active_ctx();
    let fork_sessions = fork_ctx.get::<Sessions>(SESSIONS).unwrap();
    assert_eq!(
        fork_sessions.events().len(),
        2,
        "分叉页要带着来源页的上下文"
    );
    assert_eq!(
        tabs.list()[tabs.active_index()].origin,
        Some(1),
        "分叉页要记得来源"
    );

    // 快照是值传递：分叉之后两边互不影响。
    fork_sessions.append(LogEvent::User("只在分叉页说的话".into()));
    assert_eq!(main.events().len(), 2, "分叉页写字不该回流到来源页");
    main.append(LogEvent::User("只在主线说的话".into()));
    assert_eq!(
        fork_sessions.events().len(),
        3,
        "来源页写字也不该流到分叉页"
    );
}

#[tokio::test]
async fn forking_an_empty_page_is_refused() {
    let root = boot().await;
    let tabs = root.get::<Tabs>(TABS).unwrap();
    assert!(tabs.fork().await.is_err(), "空会话没什么可分叉的");
    assert_eq!(tabs.len(), 1, "被拒的分叉不该留下半页");
}

/// `Ctrl+B`：把分叉页的结论填进**来源页的输入框**并切过去 —— 不替用户发送，
/// 也不往来源页的历史里塞话。
#[tokio::test]
async fn carry_back_fills_the_origin_prompt_without_sending() {
    let root = boot().await;
    let tabs = root.get::<Tabs>(TABS).unwrap();
    let main = root.get::<Sessions>(SESSIONS).unwrap();
    main.append(LogEvent::User("怎么改这个 bug".into()));

    tabs.fork().await.unwrap();
    tabs.active_ctx()
        .get::<Sessions>(SESSIONS)
        .unwrap()
        .append(LogEvent::LlmStream(LlmOutput {
            text: "结论：改 config.rs 第 42 行".into(),
            ..Default::default()
        }));

    let origin = carry_back(&tabs).unwrap();
    assert_eq!(origin, 1);
    assert_eq!(tabs.active_index(), 0, "带回之后要切回来源页");

    let text = root.get::<PromptWidget>(TUI_PROMPT).unwrap().text();
    assert!(text.contains("结论：改 config.rs 第 42 行"), "{text}");
    assert!(text.contains("（来自第"), "{text}");
    assert_eq!(main.events().len(), 1, "带回只填输入框，不动来源页的历史");
}

/// TUI 的视图按页各一份，靠组合根经 `TabsConfig::per_tab` 把它们加进隔离名单。
/// 漏了这一步，第 2 页挂 `prompt()` 时撞上根上那份（「service `tui.prompt` has been
/// registered」），开页直接失败；这里同时钉住开得出来、且不是同一个输入框。
#[tokio::test]
async fn each_page_gets_its_own_views() {
    let root = boot().await;
    let tabs = root.get::<Tabs>(TABS).unwrap();
    tabs.open().await.unwrap();
    let page = tabs.active_ctx();
    let root_prompt = root.get::<PromptWidget>(TUI_PROMPT).unwrap();
    let page_prompt = page.get::<PromptWidget>(TUI_PROMPT).unwrap();
    assert!(
        !std::sync::Arc::ptr_eq(&root_prompt, &page_prompt),
        "第 2 页的输入框不该是第 1 页那个"
    );
}

#[tokio::test]
async fn carry_back_needs_a_fork() {
    let root = boot().await;
    let tabs = root.get::<Tabs>(TABS).unwrap();
    assert!(carry_back(&tabs).is_err(), "第一页没有来源页");

    tabs.open().await.unwrap();
    assert!(
        carry_back(&tabs).is_err(),
        "空白新页不是分叉出来的，没有来源页"
    );
}

/// `/btw`：旁问是**一张真分页**——有自己的滚动区（markdown / 工具卡照常渲染），
/// 带着当前页的快照、只读，且不进主线上下文。
#[tokio::test]
async fn aside_opens_a_read_only_tab() {
    let root = boot().await;
    let tabs = root.get::<Tabs>(TABS).unwrap();
    let main = root.get::<Sessions>(SESSIONS).unwrap();
    main.append(LogEvent::User("主线在干活".into()));

    let id = tabs.ask_aside("它现在卡在哪".into()).await.unwrap();

    // 进标签栏、切过去、标成只读。
    assert_eq!(tabs.len(), 2, "旁问就是一张分页");
    let info = tabs.list().into_iter().find(|t| t.id == id).unwrap();
    assert!(info.active, "问完就该切过去看答案");
    assert_eq!(info.kind, TabKind::Aside);
    assert_eq!(info.origin, Some(1));

    // 整套每页视图都挂上了（滚动区 / 输入框都在 `tab_mount` 那一串里），
    // 所以答案走的是正常渲染路径——markdown、工具卡、流式都在。
    let aside_ctx = tabs.active_ctx();
    assert!(aside_ctx.get::<PromptWidget>(TUI_PROMPT).is_some());
    assert!(aside_ctx.get::<Sessions>(SESSIONS).is_some());
    assert_eq!(main.events().len(), 1, "旁问不进主线上下文");
}

#[tokio::test]
async fn empty_question_is_refused() {
    let root = boot().await;
    let tabs = root.get::<Tabs>(TABS).unwrap();
    assert!(tabs.ask_aside("   ".into()).await.is_err());
    assert_eq!(tabs.len(), 1, "被拒的旁问不该留下半页");
}

/// 转正：拿旁问已经聊出来的历史开一张**全权**页，旁问那一页关掉。
#[tokio::test]
async fn promoting_an_aside_makes_a_full_tab() {
    let root = boot().await;
    let tabs = root.get::<Tabs>(TABS).unwrap();
    root.get::<Sessions>(SESSIONS)
        .unwrap()
        .append(LogEvent::User("主线".into()));
    let aside_id = tabs.ask_aside("问一句".into()).await.unwrap();

    let id = tabs.promote_active().await.unwrap();
    assert_ne!(id, aside_id);
    assert_eq!(tabs.len(), 2, "旁问那一页要被关掉，换成转正的这张");
    let promoted = tabs.list().into_iter().find(|t| t.id == id).unwrap();
    assert_eq!(promoted.kind, TabKind::Normal, "转正之后是全权页");
    assert_eq!(promoted.origin, Some(1));
    assert!(
        !tabs.list().iter().any(|t| t.id == aside_id),
        "旁问页该没了"
    );
    assert!(
        !tabs
            .active_ctx()
            .get::<Sessions>(SESSIONS)
            .unwrap()
            .events()
            .is_empty(),
        "转正页要带着旁问聊过的历史"
    );
}

#[tokio::test]
async fn promoting_a_normal_tab_is_refused() {
    let root = boot().await;
    let tabs = root.get::<Tabs>(TABS).unwrap();
    assert!(tabs.promote_active().await.is_err(), "常驻页不用转正");
}

#[tokio::test]
async fn closing_a_tab_leaves_the_main_session_alone() {
    let root = boot().await;
    let tabs = root.get::<Tabs>(TABS).unwrap();
    let main = root.get::<Sessions>(SESSIONS).unwrap();
    main.append(LogEvent::User("主线的话".into()));

    tabs.open().await.unwrap();
    tabs.active_ctx()
        .get::<Sessions>(SESSIONS)
        .unwrap()
        .append(LogEvent::User("第二页的话".into()));
    tabs.close(1).await.unwrap();

    assert_eq!(tabs.len(), 1);
    assert_eq!(tabs.active_index(), 0);
    let events = main.events();
    assert_eq!(events.len(), 1, "关掉分页不该动主会话");
    assert!(matches!(&events[0], LogEvent::User(t) if t == "主线的话"));
}

/// 历史会话开成自己的一页：当前页留着，这一页能接着收消息，再开一次只是切回去。
#[tokio::test]
async fn opening_history_adds_a_tab_you_can_talk_to() {
    let root = boot().await;
    let tabs = root.get::<Tabs>(TABS).unwrap();
    assert!(
        tabs.open_archived("missing").await.is_err(),
        "没有这份会话不该留下半页"
    );
    assert_eq!(tabs.len(), 1);

    let main = root.get::<Sessions>(SESSIONS).unwrap();
    main.attach_disk();
    main.append(LogEvent::User("历史里的那句".into()));
    let id = main.archive_current().unwrap().id;
    main.append(LogEvent::User("当前页还在".into()));
    assert_ne!(main.live_session_id(), id);

    let tab_id = tabs.open_archived(&id).await.unwrap();
    assert_eq!(tabs.len(), 2);
    assert_eq!(tabs.active_id(), tab_id);
    assert_eq!(tabs.active_index(), 1);

    let page = tabs.active_ctx();
    let opened = page.get::<Sessions>(SESSIONS).unwrap();
    assert_eq!(opened.live_session_id(), id);
    assert_eq!(opened.identity(), "main#2");
    assert!(
        opened
            .events()
            .iter()
            .any(|e| matches!(e, LogEvent::User(t) if t == "历史里的那句")),
        "新页要带着那份历史"
    );
    assert!(page.get::<SessionRef>(SESSION_PORT).is_some());
    assert!(page.get::<PromptWidget>(TUI_PROMPT).is_some());

    page.get::<SessionRef>(SESSION_PORT)
        .unwrap()
        .submit("接着说".into(), true);
    tokio::time::timeout(std::time::Duration::from_secs(3), async {
        loop {
            if opened
                .events()
                .iter()
                .any(|e| matches!(e, LogEvent::User(t) if t == "接着说"))
            {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("这一页自己的循环该收下这句话");
    page.get::<SessionRef>(SESSION_PORT).unwrap().cancel();

    assert!(
        main.events()
            .iter()
            .any(|e| matches!(e, LogEvent::User(t) if t == "当前页还在")),
        "当前页还在"
    );
    assert!(
        !main
            .events()
            .iter()
            .any(|e| matches!(e, LogEvent::User(t) if t == "接着说")),
        "发给新页的话不该进当前页"
    );

    let again = tabs.open_archived(&id).await.unwrap();
    assert_eq!(again, tab_id, "已经开着就切过去，不再复制一页");
    assert_eq!(tabs.len(), 2);
}

/// 切页之后底栏读的是这一页的模型、协议和权限模式；批准框也只挂在这一页的队列上。
#[tokio::test]
async fn each_page_keeps_its_model_mode_and_permission_queue() {
    let root = boot().await;
    root.plugin(settings(), ()).unwrap().wait().await.unwrap();
    root.plugin(permissions(), ())
        .unwrap()
        .wait()
        .await
        .unwrap();
    let main = root.get::<AppSettings>(SETTINGS).unwrap();
    main.set_model("page-one");
    main.set_permission_mode(PermissionMode::Ask);

    let tabs = root.get::<Tabs>(TABS).unwrap();
    tabs.open().await.unwrap();
    let page = tabs.active_ctx();
    let second = page.get::<AppSettings>(SETTINGS).unwrap();
    assert_eq!(second.model(), "page-one", "新页从当前页抄一份");
    second.set_model("page-two");
    second.set_permission_mode(PermissionMode::Allow);
    assert_eq!(main.model(), "page-one");
    assert_eq!(main.permission_mode(), PermissionMode::Ask);
    assert_eq!(second.permission_mode(), PermissionMode::Allow);
    // 始终允许不会入队。下面要看的是队列隔离，先回到询问。
    second.set_permission_mode(PermissionMode::Ask);

    let first_q = root.get::<Permissions>(PERMISSIONS).unwrap();
    let second_q = page.get::<Permissions>(PERMISSIONS).unwrap();
    assert!(
        !std::sync::Arc::ptr_eq(&first_q, &second_q),
        "两页不该共用一个权限队列"
    );
    let waiting = std::sync::Arc::clone(&second_q);
    tokio::spawn(async move {
        waiting.request("bash", "只属于第二页").await;
    });
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        loop {
            if second_q.front().is_some() {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("第二页的权限请求该进第二页的队列");
    assert!(first_q.front().is_none(), "第一页不该看见第二页的批准框");
    assert_eq!(second_q.front().unwrap().summary, "只属于第二页");
}

/// 关页要清掉那一页的 MCP elicitation：队列是全局的，fiber dispose 带不走它，
/// 不 cancel 的话那条工具调用永远等不到答复。
#[tokio::test]
async fn closing_a_tab_cancels_its_pending_elicitation() {
    let root = boot().await;
    root.plugin(dock_spine::mcp_client(), ())
        .unwrap()
        .wait()
        .await
        .unwrap();
    let tabs = root.get::<Tabs>(TABS).unwrap();
    let mcp = root.get::<Mcp>(MCP).unwrap();
    let elicit = mcp.elicitation();

    tabs.open().await.unwrap();
    let page = tabs.active_ctx();
    let page_name = page
        .get::<Sessions>(SESSIONS)
        .and_then(|s| s.ui_page())
        .expect("分页有自己的页名");

    // 这一页正在跑的 MCP 工具发来的提问
    let _scope = elicit.scope_page(Some(page_name.clone()));
    let queued = elicit.clone();
    let created = tokio::spawn(async move {
        queued
            .create("fake-server", serde_json::json!({"message": "选哪个？"}))
            .await
    });
    tokio::time::timeout(std::time::Duration::from_secs(3), async {
        while elicit.front_for(Some(&page_name)).is_none() {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("提问该排进这一页的队列");

    tabs.close(1).await.unwrap();

    assert!(
        elicit.front_for(Some(&page_name)).is_none(),
        "关页该带走这一页的提问"
    );
    let value = tokio::time::timeout(std::time::Duration::from_secs(3), created)
        .await
        .expect("关页该给那条调用一个答复")
        .unwrap()
        .expect("提问该有答复");
    assert!(
        value
            .get("action")
            .is_some_and(|a| a.as_str() == Some("cancel")),
        "提问被取消，工具调用才不会挂住: {value}"
    );
}

/// `/resume` 恢复时，若别的页正 live 在这份会话上，切过去而不是再开一份：
/// 两页同时往同一个 `chat_history.jsonl` 追加会损坏历史。
#[tokio::test]
async fn restoring_an_id_live_on_another_tab_switches_there() {
    let root = boot().await;
    let tabs = root.get::<Tabs>(TABS).unwrap();
    let main = root.get::<Sessions>(SESSIONS).unwrap();
    main.attach_disk();
    main.append(LogEvent::User("历史里的那句".into()));
    let id = main.archive_current().unwrap().id;

    let tab_id = tabs.open_archived(&id).await.unwrap();
    assert_eq!(tabs.len(), 2, "开一份历史会话该多一页");

    // 回到第一页，模拟 /resume 选中同一个 id：不复制，只切到开着的那一页
    tabs.activate(0);
    assert_eq!(
        tabs.switch_to_live_session(&id),
        Some(tab_id),
        "已经开着就该切过去"
    );
    assert_eq!(tabs.active_id(), tab_id);
    assert_eq!(tabs.len(), 2, "不该再开一页");
    assert!(
        tabs.switch_to_live_session("unknown-id").is_none(),
        "没开着的会话不该被当成已开"
    );
}

fn turn_end(identity: &str) -> TurnEnd {
    TurnEnd::new("说完了", 0, true, false, identity)
}

fn pre_step(identity: &str) -> PreStep {
    PreStep::new("继续", true, identity)
}

/// `Ctrl+N` 开出来的第二页，和主线的目标、待办互不续跑、互不覆盖。
///
/// 走的是 `tab_mount` 那条真分页，不是手搓两份服务。
#[tokio::test]
async fn two_pages_keep_goal_and_todos_apart() {
    let root = boot().await;
    let tabs = root.get::<Tabs>(TABS).unwrap();
    let tools = root.get::<Tools>(TOOLS).unwrap();

    tabs.open().await.unwrap();

    let page = tabs.active_ctx();
    let page_sessions = page.get::<Sessions>(SESSIONS).unwrap();
    assert_eq!(page_sessions.identity(), "main#2");

    root.get::<Goal>(GOAL)
        .unwrap()
        .start("只属于第一页")
        .unwrap();
    let end = turn_end("main#2");
    let out = root.waterfall(TURN_END, end.clone(), || end);
    assert!(
        out.decision().is_none(),
        "第 2 页收尾不能被第 1 页的目标续跑: {:?}",
        out.decision()
    );
    let end = turn_end("main");
    let out = root.waterfall(TURN_END, end.clone(), || end);
    assert!(out.decision().is_some(), "第 1 页自己的目标还要续跑");

    let step = pre_step("main#2");
    root.waterfall(PRE_STEP, step.clone(), || step);
    assert!(
        root.get::<Goal>(GOAL).unwrap().take_instruction().is_some(),
        "第 2 页的 pre-step 不能吃掉第 1 页的一次性目标指令"
    );

    let listed = tools
        .execute_on(
            &root,
            ToolCall {
                id: "p1".into(),
                name: "todo_write".into(),
                arguments:
                    r#"{"merge":false,"todos":[{"id":"p1","content":"第一页","status":"pending"}]}"#
                        .into(),
            },
        )
        .await;
    assert!(!listed.content.starts_with("Error"), "{}", listed.content);
    let end = turn_end("main#2");
    let out = root.waterfall(TURN_END, end.clone(), || end);
    assert!(
        out.decision().is_none(),
        "第 1 页未完成的待办不能逼第 2 页续跑: {:?}",
        out.decision()
    );
    // 待办在回合末投的是记账票，`decision()` 对它本来就回 `None`；真正挡住
    // 「第 1 页的清单让第 2 页记账」的是这一条。
    assert!(
        out.decision_tools().is_none(),
        "第 1 页未完成的待办不能让第 2 页记账: {:?}",
        out.decision_tools()
    );

    let listed = tools
        .execute_on(
            &page,
            ToolCall {
                id: "p2".into(),
                name: "todo_write".into(),
                arguments:
                    r#"{"merge":false,"todos":[{"id":"p2","content":"第二页","status":"pending"}]}"#
                        .into(),
            },
        )
        .await;
    assert!(!listed.content.starts_with("Error"), "{}", listed.content);
    assert_eq!(root.get::<Todos>(TODOS).unwrap().snapshot().len(), 1);
    assert_eq!(page.get::<Todos>(TODOS).unwrap().snapshot().len(), 1);
    assert_eq!(page.get::<Todos>(TODOS).unwrap().snapshot()[0].0, "p2");

    let child = page.isolate(SESSIONS).isolate(TURN).isolate(AGENT_PRESETS);
    child
        .provide(
            SESSIONS,
            Sessions::isolated_as(child.clone(), "child-from-2"),
        )
        .unwrap();
    // 子代理经 `"page"` 找回所在那一页（画布、定时任务、MCP App 靠它落到对的会话目录）：
    // 第 2 页的子代理拿到的是第 2 页，不是它自己的日志，也不是第 1 页。
    assert_eq!(
        dock_spine::page_sessions(&child).map(|s| s.identity().to_string()),
        Some("main#2".to_string())
    );
    assert_eq!(
        dock_spine::page_sessions(&root).map(|s| s.identity().to_string()),
        Some("main".to_string())
    );
    let listed = tools
        .execute_on(
            &child,
            ToolCall {
                id: "c".into(),
                name: "todo_write".into(),
                arguments:
                    r#"{"merge":true,"todos":[{"id":"c","content":"孩子写的","status":"pending"}]}"#
                        .into(),
            },
        )
        .await;
    assert!(!listed.content.starts_with("Error"), "{}", listed.content);
    assert_eq!(
        root.get::<Todos>(TODOS).unwrap().snapshot().len(),
        1,
        "第 2 页的孩子不能改第 1 页的待办"
    );
    assert_eq!(page.get::<Todos>(TODOS).unwrap().snapshot().len(), 2);

    tabs.close(1).await.unwrap();
}

/// 回归：预设和工作目录都按页。新页从当前页抄一份预设、继承它钉住的 cwd；之后
/// 第 2 页切预设不改第 1 页——以前常驻页共用根上那一份。
#[tokio::test]
async fn a_new_page_forks_presets_and_inherits_the_cwd() {
    let root = boot().await;
    let home = std::path::PathBuf::from(std::env::var("DOCK_HOME").unwrap());
    root.provide(AGENT_PRESETS, AgentPresets::load(home.join("presets")))
        .unwrap();
    let first = root.get::<AgentPresets>(AGENT_PRESETS).unwrap();
    first.apply("cordis").unwrap();
    let project = home.join("project-b");
    std::fs::create_dir_all(&project).unwrap();
    root.get::<Sessions>(SESSIONS)
        .unwrap()
        .pin_workspace_cwd(&project);

    let tabs = root.get::<Tabs>(TABS).unwrap();
    tabs.open().await.unwrap();
    let page = tabs.active_ctx();

    let second = page.get::<AgentPresets>(AGENT_PRESETS).unwrap();
    assert!(
        !std::sync::Arc::ptr_eq(&first, &second),
        "两页不该共用一份预设"
    );
    assert_eq!(second.current_id(), "cordis", "新页从当前页抄当前预设");
    second.apply("warden").unwrap();
    assert_eq!(first.current_id(), "cordis", "第 1 页不该跟着切");

    assert_eq!(
        dock_spine::session_cwd(&page),
        project,
        "新页继承当前页的 cwd"
    );
}

/// 回归：常驻页落盘，而且落在**这一页自己的** cwd 下（以前分页不落盘，退出即
/// 丢）；关页后还在历史里。旁问页（`/btw`）是一次性的插话，不落盘。
#[tokio::test]
async fn resident_pages_persist_under_their_own_cwd() {
    let root = boot().await;
    let home = std::path::PathBuf::from(std::env::var("DOCK_HOME").unwrap());
    let project = home.join("project-c");
    std::fs::create_dir_all(&project).unwrap();
    root.get::<Sessions>(SESSIONS)
        .unwrap()
        .pin_workspace_cwd(&project);

    let tabs = root.get::<Tabs>(TABS).unwrap();
    tabs.open().await.unwrap();
    let page = tabs.active_ctx();
    let sessions = page.get::<Sessions>(SESSIONS).unwrap();
    assert!(sessions.on_disk(), "常驻页该落盘");
    sessions.append(LogEvent::User("第二页说的话".into()));
    let id = sessions.live_session_id();
    assert!(
        Sessions::can_adopt_archived(&id, &project),
        "该落在这一页的 cwd（{project:?}）下"
    );
    let process_cwd = std::env::current_dir().unwrap();
    assert!(
        !Sessions::can_adopt_archived(&id, &process_cwd),
        "不该落到进程 cwd 下"
    );

    tabs.close(1).await.unwrap();
    assert!(
        Sessions::can_adopt_archived(&id, &project),
        "关页后会话还在历史里"
    );

    tabs.ask_aside("顺便问一句".into()).await.unwrap();
    let aside = tabs.active_ctx().get::<Sessions>(SESSIONS).unwrap();
    assert!(!aside.on_disk(), "旁问页不落盘");
}

/// 回归：新页继承的是工作区，不只是 cwd。当前页在工作区里 `/cd` 到了子目录，新页也在子目录，
/// 但会话归档在项目下、工作区还是整个项目——以前新页按子目录落盘，同一个项目的历史分成两处。
#[tokio::test]
async fn a_new_page_inherits_the_workspace_not_just_the_cwd() {
    let root = boot().await;
    let home = std::path::PathBuf::from(std::env::var("DOCK_HOME").unwrap());
    std::fs::create_dir_all(home.join("project-d/sub")).unwrap();
    let project = home.join("project-d").canonicalize().unwrap();
    root.get::<Sessions>(SESSIONS)
        .unwrap()
        .pin_workspace_cwd(&project);
    dock_spine::change_dir(&root, std::path::Path::new("sub")).unwrap();

    let tabs = root.get::<Tabs>(TABS).unwrap();
    tabs.open().await.unwrap();
    let page = tabs.active_ctx();
    assert_eq!(dock_spine::session_cwd(&page), project.join("sub"));
    assert_eq!(dock_spine::session_space(&page).root, project);
    let sessions = page.get::<Sessions>(SESSIONS).unwrap();
    sessions.append(LogEvent::User("在子目录里说的话".into()));
    let id = sessions.live_session_id();
    assert!(Sessions::can_adopt_archived(&id, &project), "归档在项目下");
    assert!(
        !Sessions::can_adopt_archived(&id, &project.join("sub")),
        "不该按子目录另起一处"
    );
}

/// 关掉一页：子代理信箱里按页记的唤醒一起丢掉（否则开开关关的分页让这张表只增不减）。
/// 关页后再要那一页的唤醒，拿到的是新建的。
#[tokio::test]
async fn closing_a_tab_forgets_its_subagent_mailbox() {
    let root = boot().await;
    root.plugin(tool_task(), TaskConfig::default())
        .unwrap()
        .wait()
        .await
        .unwrap();
    let sub = root.get::<Subagents>(SUBAGENTS).unwrap();
    let tabs = root.get::<Tabs>(TABS).unwrap();
    tabs.open().await.unwrap();
    let page = tabs
        .active_ctx()
        .get::<Sessions>(SESSIONS)
        .unwrap()
        .identity()
        .to_string();
    let wake = sub.parent_wake(&page);
    assert!(std::sync::Arc::ptr_eq(&wake, &sub.parent_wake(&page)));

    tabs.close(1).await.unwrap();
    assert!(
        !std::sync::Arc::ptr_eq(&wake, &sub.parent_wake(&page)),
        "关页后唤醒表里不该还留着那一页"
    );
}

/// 等到 `cond` 成立（定时任务驱动一秒一跳）。
async fn eventually(what: &str, mut cond: impl FnMut() -> bool) {
    for _ in 0..80 {
        if cond() {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    panic!("等不到：{what}");
}

fn said(sessions: &Sessions, text: &str) -> bool {
    sessions
        .events()
        .iter()
        .any(|e| matches!(e, LogEvent::User(t) if t == text))
}

/// 定时任务送进它所属的那一页，不是第一页；会话关着就在后台把它开成一页再送。
#[tokio::test]
async fn scheduled_prompts_reach_their_own_session_even_when_closed() {
    let root = boot().await;
    let project = std::env::temp_dir().join(format!("dock-cron-proj-{}", std::process::id()));
    std::fs::create_dir_all(&project).unwrap();
    let project = project.canonicalize().unwrap();
    let _cron = root
        .provide(dock_spine::CRON, dock_spine::Cron::new())
        .unwrap();
    root.plugin(dock_cli::cron_driver(), ())
        .unwrap()
        .wait()
        .await
        .unwrap();
    let cron = root.get::<dock_spine::Cron>(dock_spine::CRON).unwrap();
    let tabs = root.get::<Tabs>(TABS).unwrap();
    let main = root.get::<Sessions>(SESSIONS).unwrap();

    let page = tabs.open_at(&project, None).await.unwrap();
    let sessions = page.get::<Sessions>(SESSIONS).unwrap();
    let id = sessions.live_session_id();
    assert!(!id.is_empty());
    let owner = dock_spine::CronOwner {
        session: id.clone(),
        cwd: project.clone(),
    };
    cron.add_owned(
        Some(owner.clone()),
        std::time::Duration::from_secs(600),
        "第二页的定时提问",
        true,
    )
    .unwrap();
    eventually("送进第二页", || said(&sessions, "第二页的定时提问")).await;
    assert!(!said(&main, "第二页的定时提问"), "不该送进第一页");
    eventually("第二页落盘", || {
        Sessions::can_adopt_archived(&id, &project)
    })
    .await;

    tabs.close_session(&id).await.unwrap();
    cron.add_owned(
        Some(owner),
        std::time::Duration::from_secs(600),
        "关着时的定时提问",
        true,
    )
    .unwrap();
    eventually("会话被重新开成一页", || {
        tabs.contexts().iter().any(|ctx| {
            ctx.get::<Sessions>(SESSIONS)
                .is_some_and(|s| s.live_session_id() == id && said(&s, "关着时的定时提问"))
        })
    })
    .await;
    assert!(!said(&main, "关着时的定时提问"), "不该送进第一页");
    assert!(cron.list().iter().all(|j| j.last_error.is_none()));
}

/// 最多等 `secs` 秒（跑真命令、等文件监听的用例比 `eventually` 慢）。
async fn eventually_within(secs: u64, what: &str, mut cond: impl FnMut() -> bool) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(secs);
    while std::time::Instant::now() < deadline {
        if cond() {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    panic!("等不到：{what}");
}

fn reminded(sessions: &Sessions, needle: &str) -> bool {
    sessions
        .events()
        .iter()
        .any(|e| matches!(e, LogEvent::SystemReminder(t) if t.contains(needle)))
}

/// 定时任务用的项目目录 + 一页会话 + 挂好的驱动。
async fn schedule_fixture(name: &str) -> (Booted, std::path::PathBuf, Context) {
    let root = boot().await;
    let project = std::env::temp_dir().join(format!("dock-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&project);
    std::fs::create_dir_all(&project).unwrap();
    let project = project.canonicalize().unwrap();
    std::mem::forget(
        root.provide(dock_spine::CRON, dock_spine::Cron::new())
            .unwrap(),
    );
    root.plugin(dock_cli::cron_driver(), ())
        .unwrap()
        .wait()
        .await
        .unwrap();
    let page = root
        .get::<Tabs>(TABS)
        .unwrap()
        .open_at(&project, None)
        .await
        .unwrap();
    (root, project, page)
}

fn owner_of(page: &Context, project: &std::path::Path) -> dock_spine::CronOwner {
    dock_spine::CronOwner {
        session: page.get::<Sessions>(SESSIONS).unwrap().live_session_id(),
        cwd: project.to_path_buf(),
    }
}

/// 「每次新开会话」：每跑一次在同一个项目里开一个新会话送进去，不进建任务的那个会话；
/// 提醒里写明是专门开的、带上手动运行附的话；历史记下每次送进了哪个会话。
#[tokio::test]
async fn a_new_session_task_opens_a_fresh_session_for_each_run() {
    let (root, project, page) = schedule_fixture("cron-fresh").await;
    let cron = root.get::<dock_spine::Cron>(dock_spine::CRON).unwrap();
    let owner = owner_of(&page, &project);
    let id = cron
        .create(dock_spine::NewCronTask {
            owner: Some(owner.clone()),
            target: dock_spine::CronTarget::NewSession,
            ..dock_spine::NewCronTask::new(dock_spine::CronSchedule::Manual, "写今天的日报")
        })
        .unwrap();
    let page_of = |session: &str| {
        root.get::<Tabs>(TABS)
            .unwrap()
            .contexts()
            .into_iter()
            .find(|p| {
                p.get::<Sessions>(SESSIONS)
                    .is_some_and(|s| s.live_session_id() == session)
            })
    };

    let mut runs = Vec::new();
    for input in ["周四", "周五"] {
        cron.trigger(
            &id,
            None,
            dock_spine::FireReason::Manual,
            Some(format!("Input passed to this run:\n{input}")),
        )
        .unwrap();
        let want = runs.len() + 1;
        eventually_within(10, "送进一个新会话", || {
            cron.get(&id).unwrap().history.len() == want
        })
        .await;
        let run = cron.get(&id).unwrap().history.last().cloned().unwrap();
        assert_eq!(run.outcome, dock_spine::RunOutcome::Sent, "{run:?}");
        let session = run.session.clone().unwrap();
        assert_ne!(session, owner.session, "不进建任务的那个会话");
        let fresh = page_of(&session).expect("新会话开成了一页");
        let sessions = fresh.get::<Sessions>(SESSIONS).unwrap();
        eventually("提问送进新会话", || said(&sessions, "写今天的日报")).await;
        assert!(reminded(&sessions, "opened just for this run"));
        assert!(reminded(&sessions, input), "带上手动运行附的话");
        let port = fresh.get::<SessionRef>(SESSION_PORT).unwrap();
        eventually("这一轮跑完", || !port.working() && !port.has_queued()).await;
        runs.push(session);
    }
    assert_ne!(runs[0], runs[1], "每次一个新会话");
    assert!(!said(
        &page.get::<Sessions>(SESSIONS).unwrap(),
        "写今天的日报"
    ));
}

/// 定时任务的那一轮按任务自己的授权档位批、等审批有超时（无人值守），不按这一页的档位；
/// 人回来发了别的消息，这一页回到自己的档位。
#[tokio::test]
async fn a_scheduled_run_is_approved_by_its_tasks_rules() {
    let (root, project, page) = schedule_fixture("cron-approval").await;
    page.get::<AppSettings>(dock_spine::SETTINGS)
        .unwrap()
        .set_permission_mode(PermissionMode::Allow);
    let cron = root.get::<dock_spine::Cron>(dock_spine::CRON).unwrap();
    let id = cron
        .create(dock_spine::NewCronTask {
            owner: Some(owner_of(&page, &project)),
            approval: dock_spine::CronApproval::Ask,
            approval_timeout_secs: Some(300),
            ..dock_spine::NewCronTask::new(dock_spine::CronSchedule::Manual, "整理今天的提交")
        })
        .unwrap();
    cron.trigger(&id, None, dock_spine::FireReason::Manual, None)
        .unwrap();
    let sessions = page.get::<Sessions>(SESSIONS).unwrap();
    eventually_within(10, "送进会话", || said(&sessions, "整理今天的提交")).await;
    let perms = page.get::<Permissions>(dock_spine::PERMISSIONS).unwrap();
    assert_eq!(
        perms.run_approval(),
        Some(dock_spine::RunApproval {
            mode: PermissionMode::Ask,
            timeout: Some(std::time::Duration::from_secs(300)),
            task_id: id.clone(),
        })
    );
    assert_eq!(perms.effective_mode(None), PermissionMode::Ask);

    let port = page.get::<SessionRef>(SESSION_PORT).unwrap();
    eventually("这一轮跑完", || !port.working() && !port.has_queued()).await;
    port.submit("我回来了".into(), false);
    eventually("人发的消息送到", || said(&sessions, "我回来了")).await;
    assert_eq!(perms.run_approval(), None);
    assert_eq!(perms.effective_mode(None), PermissionMode::Allow);
}

/// 条件命令「成功时」：驱动马上在项目目录里跑一次命令，成功了就送进会话，提醒里带着
/// 命令和它的输出（模型据此知道发生了什么），记成一次条件触发。
#[tokio::test]
async fn a_watch_that_succeeds_fires_with_the_command_output() {
    let (root, project, page) = schedule_fixture("cron-watch").await;
    std::fs::write(project.join("deploy.status"), "v1.2 已上线\n").unwrap();
    let cron = root.get::<dock_spine::Cron>(dock_spine::CRON).unwrap();
    let id = cron
        .create(dock_spine::NewCronTask {
            owner: Some(owner_of(&page, &project)),
            ..dock_spine::NewCronTask::new(
                dock_spine::CronSchedule::watch(
                    "cat deploy.status",
                    std::time::Duration::from_secs(60),
                    dock_spine::WatchWhen::Succeeds,
                )
                .unwrap(),
                "部署好了，跑一遍冒烟测试",
            )
        })
        .unwrap();
    let sessions = page.get::<Sessions>(SESSIONS).unwrap();
    eventually_within(15, "条件满足后送进会话", || {
        said(&sessions, "部署好了，跑一遍冒烟测试")
    })
    .await;
    assert!(reminded(
        &sessions,
        "`cat deploy.status` now succeeds (exit code 0)"
    ));
    assert!(reminded(&sessions, "v1.2 已上线"));
    eventually("记进历史", || {
        !cron.get(&id).unwrap().history.is_empty()
    })
    .await;
    let job = cron.get(&id).unwrap();
    assert_eq!(job.runs, 1);
    assert_eq!(job.history[0].reason, dock_spine::FireReason::Watch);
    assert!(job
        .watch
        .as_ref()
        .is_some_and(|w| w.matched && w.exit == Some(0)));
}

/// 文件变化：监听的目录里有改动，安静下来后送进会话，提醒里列出改了哪些文件
/// （相对项目的路径）。
#[tokio::test]
async fn a_file_change_fires_with_the_changed_files() {
    let (root, project, page) = schedule_fixture("cron-files").await;
    std::fs::create_dir_all(project.join("notes")).unwrap();
    let cron = root.get::<dock_spine::Cron>(dock_spine::CRON).unwrap();
    let id = cron
        .create(dock_spine::NewCronTask {
            owner: Some(owner_of(&page, &project)),
            ..dock_spine::NewCronTask::new(
                dock_spine::CronSchedule::files(
                    vec!["notes".into()],
                    std::time::Duration::from_secs(1),
                )
                .unwrap(),
                "整理一下新笔记",
            )
        })
        .unwrap();
    // 驱动下一轮挂上监听，FSEvents 生效还要一点时间。
    tokio::time::sleep(std::time::Duration::from_millis(2500)).await;
    assert!(cron.get(&id).unwrap().last_error.is_none());
    std::fs::write(project.join("notes").join("周会.md"), "# 周会").unwrap();
    let sessions = page.get::<Sessions>(SESSIONS).unwrap();
    eventually_within(15, "改动安静下来后送进会话", || {
        said(&sessions, "整理一下新笔记")
    })
    .await;
    assert!(
        reminded(&sessions, "- notes/周会.md"),
        "{:?}",
        sessions.events()
    );
    eventually("记进历史", || {
        !cron.get(&id).unwrap().history.is_empty()
    })
    .await;
    assert_eq!(
        cron.get(&id).unwrap().history[0].reason,
        dock_spine::FireReason::Files
    );
}

/// 一页关掉（不管谁关的）就发 `tabs/page-closed`，带着它的身份和会话 id：网关据此告诉
/// 各端这个线程关了。
#[tokio::test]
async fn closing_a_page_announces_it() {
    let root = boot().await;
    let closed = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let sink = closed.clone();
    let _listener = root
        .on(
            dock_spine::TABS_PAGE_CLOSED,
            move |c: &dock_spine::PageClosed| sink.lock().unwrap().push(c.clone()),
        )
        .unwrap();
    let project = std::env::temp_dir().join(format!("dock-close-proj-{}", std::process::id()));
    std::fs::create_dir_all(&project).unwrap();
    let tabs = root.get::<Tabs>(TABS).unwrap();
    let page = tabs.open_at(&project, None).await.unwrap();
    let sessions = page.get::<Sessions>(SESSIONS).unwrap();
    let (identity, id) = (sessions.identity().to_string(), sessions.live_session_id());
    assert!(!tabs.session_in_use(&id), "后台开的空闲页不算在用");
    tabs.close_session(&id).await.unwrap();
    assert_eq!(
        closed.lock().unwrap().clone(),
        vec![dock_spine::PageClosed {
            identity,
            session: id
        }]
    );
}

/// 手动跑一次，等第 `n` 次运行记进历史，回它送进的会话。
async fn run_by_hand(cron: &dock_spine::Cron, id: &str, n: usize) -> String {
    cron.trigger(id, None, dock_spine::FireReason::Manual, None)
        .unwrap();
    eventually_within(10, "送进新会话", || {
        cron.get(id).unwrap().history.len() == n
    })
    .await;
    cron.get(id)
        .unwrap()
        .history
        .last()
        .unwrap()
        .session
        .clone()
        .unwrap()
}

/// 驱动替定时任务开出来的页（每次新开的会话）闲置够久就关掉，不然每跑一次终端里多一个分页；
/// 正看着的那一页、建任务的会话（不是驱动开的）不关。会话留在盘上。
#[tokio::test]
async fn pages_the_driver_opened_are_closed_once_idle() {
    let root = boot().await;
    let project = std::env::temp_dir().join(format!("dock-cron-idle-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&project);
    std::fs::create_dir_all(&project).unwrap();
    let project = project.canonicalize().unwrap();
    std::mem::forget(
        root.provide(dock_spine::CRON, dock_spine::Cron::new())
            .unwrap(),
    );
    root.plugin(
        dock_cli::cron_driver_closing_after(std::time::Duration::from_millis(800)),
        (),
    )
    .unwrap()
    .wait()
    .await
    .unwrap();
    let tabs = root.get::<Tabs>(TABS).unwrap();
    let owner_page = tabs.open_at(&project, None).await.unwrap();
    let owner = owner_of(&owner_page, &project);
    let cron = root.get::<dock_spine::Cron>(dock_spine::CRON).unwrap();
    let id = cron
        .create(dock_spine::NewCronTask {
            owner: Some(owner.clone()),
            target: dock_spine::CronTarget::NewSession,
            ..dock_spine::NewCronTask::new(dock_spine::CronSchedule::Manual, "写今天的日报")
        })
        .unwrap();
    let open = |session: &str| {
        tabs.contexts().iter().any(|p| {
            p.get::<Sessions>(SESSIONS)
                .is_some_and(|s| s.live_session_id() == session)
        })
    };
    let first = run_by_hand(&cron, &id, 1).await;
    assert!(open(&first));
    eventually_within(10, "闲置后关掉", || !open(&first)).await;
    assert!(
        Sessions::can_adopt_archived(&first, &project),
        "会话还在盘上"
    );

    // 正看着的那一页不关；切走以后再关。
    let second = run_by_hand(&cron, &id, 2).await;
    let index = tabs
        .contexts()
        .iter()
        .position(|p| {
            p.get::<Sessions>(SESSIONS)
                .is_some_and(|s| s.live_session_id() == second)
        })
        .unwrap();
    assert!(tabs.activate(index));
    tokio::time::sleep(std::time::Duration::from_millis(2500)).await;
    assert!(open(&second), "正看着的不关");
    assert!(tabs.activate(0));
    eventually_within(10, "切走后关掉", || !open(&second)).await;
    assert!(open(&owner.session), "建任务的会话不是驱动开的，不关");
}

/// 一直在忙的一页：队列由测试摆好，记下驱动提交了什么。
#[derive(Default)]
struct BusyPort {
    queued: std::sync::Mutex<Vec<dock_spine::QueuedItem>>,
    submitted: std::sync::Mutex<Vec<String>>,
}

impl dock_spine::SessionPort for BusyPort {
    fn submit(&self, text: String, _send_now: bool) {
        self.submitted.lock().unwrap().push(text);
    }
    fn steer(&self, _text: String, _images: Vec<dock_spine::UserImage>) {}
    fn steer_queued(&self, _id: Option<String>) {}
    fn merge_side_note(&self, _note: String) {}
    fn working(&self) -> bool {
        true
    }
    fn cancel(&self) {}
    fn has_queued(&self) -> bool {
        !self.queued.lock().unwrap().is_empty()
    }
    fn compact(&self, _context: String) {}
    fn queued_prompts(&self) -> Vec<dock_spine::QueuedItem> {
        self.queued.lock().unwrap().clone()
    }
    fn promote(&self, _id: Option<String>) {}
    fn take_queued(&self, _id: Option<String>) -> Option<dock_spine::QueuedItem> {
        None
    }
}

/// 回归：那一页一直在忙、上一次触发还排在队里没轮到时，到点不再叠一条一样的。
/// 旧驱动每次都 `submit`，一轮跑得比间隔长，同一句提问就在队列里越积越多，
/// 忙完一口气连跑好几遍。别的任务照常送达。
#[tokio::test]
async fn a_fire_whose_previous_run_is_still_queued_is_not_stacked() {
    let root = Context::new();
    let port = std::sync::Arc::new(BusyPort::default());
    port.queued.lock().unwrap().push(dock_spine::QueuedItem {
        id: "prompt-1".into(),
        text: "看一眼 CI".into(),
        images: Vec::new(),
    });
    let _port = root
        .provide(SESSION_PORT, SessionRef::new(port.clone()))
        .unwrap();
    let _cron = root
        .provide(dock_spine::CRON, dock_spine::Cron::new())
        .unwrap();
    let cron = root.get::<dock_spine::Cron>(dock_spine::CRON).unwrap();
    let minute = std::time::Duration::from_secs(60);
    let stacked = cron.add_ex(minute, "看一眼 CI", true).unwrap();
    cron.add_ex(minute, "另一件事", true).unwrap();
    root.plugin(dock_cli::cron_driver(), ())
        .unwrap()
        .wait()
        .await
        .unwrap();

    eventually("另一个任务照常送达", || {
        port.submitted
            .lock()
            .unwrap()
            .iter()
            .any(|t| t == "另一件事")
    })
    .await;
    eventually("两个都触发过、记进历史", || {
        cron.list().iter().all(|j| j.history.len() == 1)
    })
    .await;
    let submitted = port.submitted.lock().unwrap().clone();
    assert_eq!(
        submitted,
        vec!["另一件事".to_string()],
        "排着的那条不该再叠"
    );
    let job = cron.get(&stacked).unwrap();
    assert!(job.last_error.is_none());
    assert_eq!(
        job.history[0].outcome,
        dock_spine::RunOutcome::Coalesced,
        "跳过的那次记成合并掉，不是送达"
    );
}

/// 网关给**不是当前页**的会话开侧边聊天：只读旁问页从那个会话抄设置（模型）和
/// 上下文，当前页不动；不是从正在看的那一页抄。
#[tokio::test]
async fn an_aside_for_another_page_inherits_that_page() {
    let root = boot().await;
    root.plugin(settings(), ()).unwrap().wait().await.unwrap();
    root.plugin(permissions(), ())
        .unwrap()
        .wait()
        .await
        .unwrap();
    let tabs = root.get::<Tabs>(TABS).unwrap();
    tabs.open().await.unwrap();
    let parent = tabs.active_ctx();
    parent
        .get::<AppSettings>(SETTINGS)
        .unwrap()
        .set_model("parent-model");
    let parent_sessions = parent.get::<Sessions>(SESSIONS).unwrap();
    parent_sessions.append(LogEvent::User("主线说的话".into()));
    tabs.activate(0);
    root.get::<AppSettings>(SETTINGS)
        .unwrap()
        .set_model("active-model");

    let (aside, existing) = tabs
        .open_aside_for(&parent_sessions.live_session_id())
        .await
        .unwrap();
    assert!(!existing);
    assert_eq!(tabs.active_index(), 0, "不切页");
    assert_eq!(
        aside.get::<AppSettings>(SETTINGS).unwrap().model(),
        "parent-model",
        "从来源页抄，不是从当前页"
    );
    let aside_sessions = aside.get::<Sessions>(SESSIONS).unwrap();
    assert!(
        aside_sessions
            .events()
            .iter()
            .any(|e| matches!(e, LogEvent::User(t) if t == "主线说的话")),
        "带着来源页的上下文"
    );
    let presets = aside.get::<AgentPresets>(AGENT_PRESETS).unwrap();
    assert!(presets.current().read_only, "侧边聊天是只读的");
}

/// `/tab merge`：只在旁问页里用；写进来源页的上下文（来源页闲着就直接落进历史，
/// 不开新的一轮），旁问页自己不多一条。
#[tokio::test]
async fn tab_merge_writes_the_note_into_the_origin() {
    let root = boot().await;
    let tabs = root.get::<Tabs>(TABS).unwrap();
    assert!(
        dock_tui::merge_note(&tabs, "x").is_err(),
        "主线页里不能 merge"
    );
    // 来源页用一张按 `tab_mount` 装出来的页（有自己的会话 actor）。
    tabs.open().await.unwrap();
    let origin_id = tabs.active_id();
    let main = tabs.active_ctx().get::<Sessions>(SESSIONS).unwrap();
    main.append(LogEvent::User("主线".into()));
    tabs.ask_aside("顺便问一句".into()).await.unwrap();
    let aside = tabs.active_ctx().get::<Sessions>(SESSIONS).unwrap();

    let origin = dock_tui::merge_note(&tabs, "retry 要退避").unwrap();
    assert_eq!(origin, origin_id);
    eventually("笔记落进来源页", || {
        main.events().iter().any(|e| {
            matches!(e, LogEvent::SystemReminder(t)
                if dock_spine::side_note_text(t).as_deref() == Some("retry 要退避"))
        })
    })
    .await;
    assert!(
        !main.events().iter().any(|e| matches!(e, LogEvent::PreStep)),
        "不开新的一轮：{:?}",
        main.events()
    );
    assert!(
        !aside
            .events()
            .iter()
            .any(|e| matches!(e, LogEvent::SystemReminder(t)
            if dock_spine::side_note_text(t).is_some())),
        "笔记不写进旁问页"
    );
    let too_long = "字".repeat(dock_spine::SIDE_NOTE_MAX_CHARS + 1);
    assert!(dock_tui::merge_note(&tabs, &too_long).is_err());
}

/// TUI `/tab close` 关掉来源页：它的侧边聊天（网关开的）和 `/btw` 旁问页一起关，
/// 不留孤儿。以前只有网关 `thread/close` 级联，TUI 关页后侧边聊天还挂着。
#[tokio::test]
async fn closing_a_page_closes_its_asides() {
    let root = boot().await;
    let tabs = root.get::<Tabs>(TABS).unwrap();
    tabs.open().await.unwrap();
    let parent_id = tabs.active_id();
    let parent = tabs.active_ctx().get::<Sessions>(SESSIONS).unwrap();
    parent.append(LogEvent::User("主线".into()));
    let (side, _) = tabs
        .open_aside_for(&parent.live_session_id())
        .await
        .unwrap();
    let side_id = side.get::<Sessions>(SESSIONS).unwrap().live_session_id();
    tabs.ask_aside("顺便问一句".into()).await.unwrap();
    assert_eq!(tabs.len(), 4);

    tabs.close_id(Some(parent_id)).await.unwrap();
    assert_eq!(tabs.len(), 1, "来源页关了，旁问页一起关：{:?}", tabs.list());
    assert!(!tabs.is_aside(&side_id));
    assert_eq!(tabs.active_index(), 0);
}

/// 来源页 `/new`（`Ctrl+W`）换了会话：之前那张侧边聊天带的是旧会话的快照，
/// 不再算这一页的侧边聊天——网关再开要开新的，`/tab merge` 不能把笔记写进新会话。
#[tokio::test]
async fn an_aside_does_not_follow_its_page_into_a_new_session() {
    let root = boot().await;
    let tabs = root.get::<Tabs>(TABS).unwrap();
    tabs.open().await.unwrap();
    let parent = tabs.active_ctx().get::<Sessions>(SESSIONS).unwrap();
    parent.append(LogEvent::User("旧会话".into()));
    let old_id = parent.live_session_id();
    let (old_side, _) = tabs.open_aside_for(&old_id).await.unwrap();
    tabs.ask_aside("顺便问一句".into()).await.unwrap();
    let btw = tabs.active_index();

    // `/new` 的那两步。
    parent.archive_current();
    parent.clear();
    parent.append(LogEvent::User("新会话".into()));
    let new_id = parent.live_session_id();
    assert_ne!(new_id, old_id);

    assert!(tabs.aside_of(&new_id).is_none(), "旧的侧边聊天不归新会话");
    let (new_side, existing) = tabs.open_aside_for(&new_id).await.unwrap();
    assert!(!existing);
    assert_ne!(
        new_side
            .get::<Sessions>(SESSIONS)
            .unwrap()
            .live_session_id(),
        old_side
            .get::<Sessions>(SESSIONS)
            .unwrap()
            .live_session_id()
    );

    tabs.activate(btw);
    let err = dock_tui::merge_note(&tabs, "旧结论").unwrap_err();
    assert!(err.contains("换了会话"), "{err}");
    assert!(
        !parent.events().iter().any(|e| matches!(e,
            LogEvent::SystemReminder(t) if dock_spine::side_note_text(t).is_some())),
        "笔记不该进新会话"
    );
}

/// `project_task`：在聊天那一页调用，在项目目录开出一个新会话（继承那一页的权限档位）、
/// 把任务送进去；那一轮跑完，它的回复作为通知送回聊天那一页并叫醒它，不进第一页。
#[tokio::test]
async fn a_project_task_runs_in_its_project_and_reports_back_to_the_chat() {
    let root = boot().await;
    root.plugin(tool_task(), TaskConfig::default())
        .unwrap()
        .wait()
        .await
        .unwrap();
    root.plugin(dock_orchestrator::tool_project_task(), ())
        .unwrap()
        .wait()
        .await
        .unwrap();
    // 列出（list）读落盘的会话名册（产品里 install_app 挂）。
    root.plugin(dock_spine::roster(), ())
        .unwrap()
        .wait()
        .await
        .unwrap();
    let pid = std::process::id();
    // 日常聊天的目录在 `$DOCK_HOME/chats/` 下（网关 `thread/start { chat: true }` 建的那种）。
    let chat_dir = dock_base::config::dock_home()
        .join("chats")
        .join(format!("20261203-000000-{pid}"));
    let project = std::env::temp_dir().join(format!("dock-pt-project-{pid}"));
    for dir in [&chat_dir, &project] {
        let _ = std::fs::remove_dir_all(dir);
        std::fs::create_dir_all(dir).unwrap();
    }
    let project = project.canonicalize().unwrap();
    let tabs = root.get::<Tabs>(TABS).unwrap();
    let chat = tabs.open_at(&chat_dir, None).await.unwrap();
    // 聊天这一页开着「始终允许」：派活不弹框，开出来的会话照样继承这一档。
    chat.get::<AppSettings>(SETTINGS)
        .unwrap()
        .set_permission_mode(PermissionMode::Allow);
    let chat_sessions = chat.get::<Sessions>(SESSIONS).unwrap();

    let tools = root.get::<Tools>(TOOLS).unwrap();
    let result = tools
        .execute_on(
            &chat,
            ToolCall {
                id: "call-1".into(),
                name: "project_task".into(),
                arguments: serde_json::json!({
                    "project": project,
                    "prompt": "跑一下测试",
                    "title": "跑测试",
                })
                .to_string(),
            },
        )
        .await;
    assert!(!result.is_error, "{}", result.content);
    let thread = result
        .content
        .lines()
        .find_map(|l| l.strip_prefix("thread_id: "))
        .expect("结果里带会话 id")
        .to_string();
    assert!(result
        .content
        .contains(&format!("project: {}", project.display())));

    let page = tabs
        .contexts()
        .into_iter()
        .find(|p| {
            p.get::<Sessions>(SESSIONS)
                .is_some_and(|s| s.live_session_id() == thread)
        })
        .expect("项目里开出了一页");
    let sessions = page.get::<Sessions>(SESSIONS).unwrap();
    assert_eq!(dock_spine::session_home(&page), project, "开在项目目录下");
    assert_eq!(sessions.live_title().as_deref(), Some("跑测试"));
    assert_eq!(
        page.get::<AppSettings>(SETTINGS).unwrap().permission_mode(),
        PermissionMode::Allow,
        "权限档位从派活那一页继承"
    );
    eventually("任务送进项目会话", || said(&sessions, "跑一下测试")).await;
    assert!(
        reminded(&sessions, "project_task 派过来"),
        "带上从哪来的提醒"
    );
    // 来源记在新会话上：父会话是聊天那一段、模型派的、记这次调用的 id（Spatial / 侧栏靠它连线）。
    let lineage = sessions.lineage().expect("派出去的会话记来源");
    assert_eq!(lineage.parent, chat_sessions.live_session_id());
    assert_eq!(lineage.by, dock_spine::lineage::Origin::Model);
    assert_eq!(lineage.task.as_deref(), Some("call-1"));

    eventually_within(10, "结果回到聊天那一页", || {
        reminded(&chat_sessions, &format!("thread_id: {thread}"))
            && reminded(&chat_sessions, "echoed: 跑一下测试")
    })
    .await;
    assert!(
        !reminded(&root.get::<Sessions>(SESSIONS).unwrap(), &thread),
        "不该送进第一页"
    );
    // 叫醒了聊天那一页：它为这条通知开了一轮。
    let chat_port = chat.get::<SessionRef>(SESSION_PORT).unwrap();
    eventually("聊天那一页跑完被叫醒的一轮", || {
        !chat_port.working()
            && chat_sessions
                .events()
                .iter()
                .any(|e| matches!(e, LogEvent::LlmStream(_)))
    })
    .await;

    // 日常聊天那一页的模型被告知用 project_task、有哪些项目；项目会话里没有这段。
    assert!(
        reminded(&chat_sessions, "这是日常聊天"),
        "聊天页要有背景提醒"
    );
    assert!(!reminded(&sessions, "这是日常聊天"), "项目会话不是日常聊天");

    // 接着同一个会话说：不开新页，送进同一份会话。
    let again = tools
        .execute_on(
            &chat,
            ToolCall {
                id: "call-2".into(),
                name: "project_task".into(),
                arguments: serde_json::json!({ "thread_id": thread, "prompt": "再跑一次" })
                    .to_string(),
            },
        )
        .await;
    assert!(!again.is_error, "{}", again.content);
    assert!(again.content.contains(&format!("thread_id: {thread}")));
    eventually("第二个任务进同一个会话", || {
        said(&sessions, "再跑一次")
    })
    .await;
    eventually_within(10, "第二次的结果也回来", || {
        reminded(&chat_sessions, "echoed: 再跑一次")
    })
    .await;
    assert_eq!(
        sessions.lineage().and_then(|l| l.task).as_deref(),
        Some("call-1"),
        "接着说不改来源"
    );

    // 看看各项目在干嘛：只读，列出刚派的那个会话并标出是你派的；聊天这一段自己不列。
    let listed = tools
        .execute_on(
            &chat,
            ToolCall {
                id: "call-list".into(),
                name: "project_task".into(),
                arguments: serde_json::json!({ "list": true, "project": project }).to_string(),
            },
        )
        .await;
    assert!(!listed.is_error, "{}", listed.content);
    assert!(
        listed.content.contains(&format!("thread_id: {thread}")),
        "{}",
        listed.content
    );
    assert!(listed.content.contains("你派的"), "{}", listed.content);
    assert!(
        !listed.content.contains(&chat_sessions.live_session_id()),
        "{}",
        listed.content
    );

    // 经软链接开的会话，按真实路径过滤也列得出：开页时 enter_workspace 把 cwd 规范成真实路径，
    // 名册里记的就是它（macOS 的 /var → /private/var）。锁住这一点，list 才能直接比路径。
    let real = std::env::temp_dir().join(format!("dock-pt-real-{pid}"));
    let link = std::env::temp_dir().join(format!("dock-pt-link-{pid}"));
    let _ = std::fs::remove_dir_all(&real);
    let _ = std::fs::remove_file(&link);
    std::fs::create_dir_all(&real).unwrap();
    std::os::unix::fs::symlink(&real, &link).unwrap();
    let linked = tabs.open_at(&link, None).await.unwrap();
    let linked_sessions = linked.get::<Sessions>(SESSIONS).unwrap();
    linked_sessions.append(LogEvent::User("经软链接开的".into()));
    let linked_id = linked_sessions.live_session_id();
    assert!(!linked_id.is_empty());
    // 名册有 2 秒的缓存（上面刚列过一次）：让它重读，只看路径比对。
    root.get::<dock_spine::Roster>(dock_spine::ROSTER)
        .unwrap()
        .invalidate();
    let by_real = tools
        .execute_on(
            &chat,
            ToolCall {
                id: "call-list-real".into(),
                name: "project_task".into(),
                arguments:
                    serde_json::json!({ "list": true, "project": real.canonicalize().unwrap() })
                        .to_string(),
            },
        )
        .await;
    assert!(
        by_real.content.contains(&linked_id),
        "按真实路径过滤漏掉了经软链接开的会话：{}",
        by_real.content
    );

    // 只派到项目里的会话：另一段不绑项目的会话（另一个 Master）不行。
    let other_chat_dir = dock_base::config::dock_home()
        .join("chats")
        .join(format!("20261221-000000-{pid}"));
    std::fs::create_dir_all(&other_chat_dir).unwrap();
    let other_chat = tabs.open_at(&other_chat_dir, None).await.unwrap();
    let other_sessions = other_chat.get::<Sessions>(SESSIONS).unwrap();
    other_sessions.append(LogEvent::User("另一段聊天".into()));
    let to_chat = tools
        .execute_on(
            &chat,
            ToolCall {
                id: "call-to-chat".into(),
                name: "project_task".into(),
                arguments: serde_json::json!({
                    "thread_id": other_sessions.live_session_id(),
                    "prompt": "x",
                })
                .to_string(),
            },
        )
        .await;
    assert!(
        to_chat.is_error && to_chat.content.contains("不绑项目"),
        "{}",
        to_chat.content
    );
    let _ = std::fs::remove_file(&link);
    let _ = std::fs::remove_dir_all(&real);

    eventually("聊天页第二次被叫醒的一轮跑完", || {
        !chat_port.working()
    })
    .await;
    let copies = chat_sessions
        .events()
        .iter()
        .filter(|e| matches!(e, LogEvent::SystemReminder(t) if t.contains("这是日常聊天")))
        .count();
    assert_eq!(copies, 1, "背景提醒一段会话只发一次");

    // 自己所在的会话不能派。
    let own = tools
        .execute_on(
            &chat,
            ToolCall {
                id: "call-3".into(),
                name: "project_task".into(),
                arguments: serde_json::json!({
                    "thread_id": chat_sessions.live_session_id(),
                    "prompt": "x",
                })
                .to_string(),
            },
        )
        .await;
    assert!(
        own.is_error && own.content.contains("自己"),
        "{}",
        own.content
    );
}

/// Master 和目录绑定：不绑项目的目录新开的页就是 Master（不管从哪一页继承）；从 Master 那一页
/// 开到项目里的（Master 派活、定时任务新开会话）换回默认预设；项目里点名 Master 报错。
#[tokio::test]
async fn new_pages_bind_master_to_sessions_without_a_project() {
    let root = boot().await;
    root.plugin(dock_spine::agent_presets(), ())
        .unwrap()
        .wait()
        .await
        .unwrap();
    let pid = std::process::id();
    let chat_dir = dock_base::config::dock_home()
        .join("chats")
        .join(format!("20261218-000000-{pid}"));
    let project = std::env::temp_dir().join(format!("dock-master-project-{pid}"));
    for dir in [&chat_dir, &project] {
        let _ = std::fs::remove_dir_all(dir);
        std::fs::create_dir_all(dir).unwrap();
    }
    let preset_of = |page: &cordis::Context| {
        page.get::<dock_spine::AgentPresets>(dock_spine::AGENT_PRESETS)
            .map(|p| p.current_id())
    };
    let tabs = root.get::<Tabs>(TABS).unwrap();
    let chat = tabs.open_at(&chat_dir, None).await.unwrap();
    assert_eq!(
        preset_of(&chat).as_deref(),
        Some(dock_spine::MASTER_PRESET_ID)
    );
    let from_master = tabs
        .open_new_session_from(chat.clone(), &project, None)
        .await
        .unwrap();
    assert_eq!(
        preset_of(&from_master).as_deref(),
        Some(dock_spine::DEFAULT_PRESET_ID),
        "Master 开到项目里的会话不沿用 Master"
    );
    let err = tabs
        .open_new_session_from(chat.clone(), &project, Some(dock_spine::MASTER_PRESET_ID))
        .await
        .unwrap_err();
    assert!(err.contains("不绑项目"), "{err}");
    let err = tabs
        .open_new_session_from(chat.clone(), &chat_dir, Some("code"))
        .await
        .unwrap_err();
    assert!(err.contains("只用 Master"), "{err}");
    for dir in [&chat_dir, &project] {
        let _ = std::fs::remove_dir_all(dir);
    }
}

/// `/tab fork` 记来源（docs/SUBAGENT-FORK.md 第 4 节）：用户从这一页分出、带完整上下文。
#[tokio::test]
async fn tab_fork_records_its_lineage() {
    let root = boot().await;
    let tabs = root.get::<Tabs>(TABS).unwrap();
    let main = root.get::<Sessions>(SESSIONS).unwrap();
    main.attach_disk();
    main.append(LogEvent::User("怎么改这个 bug".into()));
    main.append(LogEvent::LlmStream(LlmOutput {
        text: "先看 config.rs".into(),
        ..Default::default()
    }));
    let source = main.live_session_id();
    assert!(!source.is_empty());

    tabs.fork().await.unwrap();
    let fork = tabs.active_ctx().get::<Sessions>(SESSIONS).unwrap();
    let lineage = fork.lineage().expect("记了来源");
    assert_eq!(lineage.parent, source);
    assert_eq!(lineage.root, source);
    assert_eq!(lineage.at.events, 2);
    assert_eq!(lineage.by, dock_spine::lineage::Origin::User);
    assert_eq!(lineage.context, dock_spine::lineage::Seed::Fork);
}

/// 分出独立会话（docs/SUBAGENT-FORK.md 第 3 节）：新开一页、带着父会话那次请求的历史、来源记成
/// 模型分的（哪次调用）、没有 owner，第一条任务送进去开跑；父会话不动。
#[tokio::test]
async fn an_independent_session_forks_off_with_its_lineage_and_starts_working() {
    let root = boot().await;
    let tabs = root.get::<Tabs>(TABS).unwrap();
    let main = root.get::<Sessions>(SESSIONS).unwrap();
    main.attach_disk();
    main.append(LogEvent::User("这个项目要重构".into()));
    let sent = main.model_history();
    main.remember_head("SYS", &[], sent.len());
    let source = main.live_session_id();
    let pages = tabs.list().len();

    let head = main.fork_head().unwrap();
    let id = dock_spine::spawn_independent(
        &root,
        dock_spine::ForkSeed {
            system: head.system,
            tools: head.tools,
            history: head.history,
            context: dock_spine::lineage::Seed::Fork,
            self_identity: true,
        },
        "拆模块",
        "把 config 拆出去",
        Some("call-9".into()),
    )
    .await
    .unwrap();
    assert_eq!(tabs.list().len(), pages + 1, "开了一页");
    let page = tabs
        .contexts()
        .into_iter()
        .find(|c| {
            c.get::<Sessions>(SESSIONS)
                .is_some_and(|s| s.live_session_id() == id)
        })
        .expect("新会话开着");
    let new = page.get::<Sessions>(SESSIONS).unwrap();
    let lineage = new.lineage().expect("记了来源");
    assert_eq!(lineage.parent, source);
    assert_eq!(lineage.by, dock_spine::lineage::Origin::Model);
    assert_eq!(lineage.task.as_deref(), Some("call-9"));
    assert_eq!(
        lineage.at.turn,
        Some(0),
        "从第 1 轮分出（界面按它标分叉点）"
    );
    assert_eq!(lineage.agent, "self");
    assert_eq!(new.live_title().as_deref(), Some("拆模块"));
    // 带着父会话的历史，第一条任务送进去了（会话 actor 异步处理，等一下）。
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        let events = new.events();
        let has_history = events
            .iter()
            .any(|e| matches!(e, LogEvent::User(m) if m.text == "这个项目要重构"));
        let has_task = events
            .iter()
            .any(|e| matches!(e, LogEvent::User(m) if m.text.contains("把 config 拆出去")));
        if has_history && has_task {
            break;
        }
        assert!(std::time::Instant::now() < deadline, "{events:?}");
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert_eq!(main.events().len(), 1, "父会话不动");
}

/// 升格（docs/SUBAGENT-FORK.md 第 3 节）：一个跑完的子代理转成独立会话——新开一页、带着它的对话、
/// 来源保留并记 `from` / `promoted`；子代理那边记 `promoted_to`、`owner` 清掉；在跑的不让转。
#[tokio::test]
async fn promoting_a_subagent_turns_it_into_an_independent_session() {
    let root = boot().await;
    let home = std::path::PathBuf::from(std::env::var("DOCK_HOME").unwrap());
    root.provide(AGENT_PRESETS, AgentPresets::load(home.join("presets")))
        .unwrap();
    root.plugin(tool_task(), TaskConfig::default())
        .unwrap()
        .wait()
        .await
        .unwrap();
    let main = root.get::<Sessions>(SESSIONS).unwrap();
    main.attach_disk();
    main.append(LogEvent::User("派个孩子".into()));
    let parent = main.live_session_id();
    let tools = root.get::<Tools>(TOOLS).unwrap();
    let started = tools
        .execute(ToolCall {
            id: "t-promote".into(),
            name: "task".into(),
            arguments: serde_json::json!({
                "prompt": "查点东西",
                "description": "要转的孩子",
                "subagent_type": "explore",
                "run_in_background": false,
            })
            .to_string(),
        })
        .await;
    let id = started
        .content
        .split("id=")
        .nth(1)
        .and_then(|rest| rest.split(',').next())
        .map(str::to_string)
        .unwrap_or_else(|| panic!("拿不到 agent id：{}", started.content));
    let sub = root.get::<Subagents>(SUBAGENTS).unwrap();
    let child_events = sub.events(&id);
    assert!(!child_events.is_empty(), "{}", started.content);

    let pages = tabs_count(&root);
    let page = dock_spine::promote_subagent(&root, &id).await.unwrap();
    assert_eq!(tabs_count(&root), pages + 1, "开了一页");
    let new = page.get::<Sessions>(SESSIONS).unwrap();
    let lineage = new.lineage().expect("来源保留");
    assert_eq!(lineage.parent, parent);
    assert_eq!(lineage.agent, "explore");
    assert_eq!(lineage.from.as_deref(), Some(id.as_str()));
    assert!(lineage.promoted.is_some());
    assert_eq!(new.live_title().as_deref(), Some("要转的孩子"));
    let events = new.events();
    assert_eq!(
        events[..child_events.len()],
        child_events[..],
        "带着子代理的对话"
    );
    assert!(
        events
            .iter()
            .any(|e| matches!(e, LogEvent::SystemReminder(t) if t.contains("Role overlay"))),
        "原来是角色：叠加角色说明"
    );

    let dir = main.existing_session_dir().unwrap();
    let meta = dock_spine::load_subagents(&dir)
        .into_iter()
        .find(|m| m.id == id)
        .unwrap();
    assert_eq!(meta.promoted_to, Some(new.live_session_id()));
    assert_eq!(meta.owner, None, "不再归父会话管");
    assert!(
        dock_spine::promote_subagent(&root, &id).await.is_err(),
        "转过的不能再转"
    );
}

fn tabs_count(root: &Context) -> usize {
    root.get::<Tabs>(TABS).unwrap().contexts().len()
}

fn git_in(dir: &std::path::Path, args: &[&str]) -> String {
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

/// 策略说隔离（docs/SUBAGENT-FORK.md 7.4）：独立会话在自己的工作树里干活、带着父会话没提交的
/// 改动，基线记进来源、落盘；会话删掉时工作树跟着收（没改动就删）。
#[tokio::test]
async fn an_isolated_independent_session_gets_its_own_worktree_and_drops_it_on_delete() {
    use dock_spine::spawn_plan::{SpawnPlan, SESSION_SPAWN};
    let root = boot().await;
    let home = std::path::PathBuf::from(std::env::var("DOCK_HOME").unwrap());
    let repo = home.join("proj");
    std::fs::create_dir_all(&repo).unwrap();
    git_in(&repo, &["init", "-q"]);
    std::fs::write(repo.join("a.txt"), "one\n").unwrap();
    git_in(&repo, &["add", "-A"]);
    git_in(&repo, &["commit", "-qm", "init"]);
    std::fs::write(repo.join("a.txt"), "one\ndirty\n").unwrap();
    dock_spine::enter_workspace(&root, &repo).unwrap();
    let _d = root
        .on_waterfall(SESSION_SPAWN, |p: SpawnPlan, args| {
            let mut next = args.next::<SpawnPlan>().unwrap_or(p);
            next.isolate = next.git;
            next
        })
        .unwrap();

    let main = root.get::<Sessions>(SESSIONS).unwrap();
    main.attach_disk();
    main.append(LogEvent::User("这个项目要重构".into()));
    main.remember_head("SYS", &[], main.model_history().len());
    let head = main.fork_head().unwrap();
    let id = dock_spine::spawn_independent(
        &root,
        dock_spine::ForkSeed {
            system: head.system,
            tools: head.tools,
            history: head.history,
            context: dock_spine::lineage::Seed::Fork,
            self_identity: true,
        },
        "拆模块",
        "把 config 拆出去",
        None,
    )
    .await
    .unwrap();
    let tabs = root.get::<Tabs>(TABS).unwrap();
    let page = tabs
        .contexts()
        .into_iter()
        .find(|c| {
            c.get::<Sessions>(SESSIONS)
                .is_some_and(|s| s.live_session_id() == id)
        })
        .expect("新会话开着");
    let new = page.get::<Sessions>(SESSIONS).unwrap();
    let space = new.space();
    let branch = space.branch().expect("在工作树里").to_string();
    let tree = space.root.clone();
    assert_ne!(tree, repo.canonicalize().unwrap());
    assert_eq!(
        std::fs::read_to_string(tree.join("a.txt")).unwrap(),
        "one\ndirty\n",
        "带着父会话没提交的改动"
    );
    let base = new.lineage().and_then(|l| l.base).expect("基线记进来源");
    assert_eq!(git_in(&tree, &["rev-parse", "HEAD"]), base);
    assert!(
        new.events().iter().any(
            |e| matches!(e, LogEvent::SystemReminder(t) if t.contains("isolated git worktree"))
        ),
        "告诉了它在工作树里"
    );

    // 删会话：工作树里没改动，一起删掉，分支也删掉。
    let cwd = dock_spine::session_home(&page);
    tabs.close_session(&id).await.unwrap();
    dock_spine::Roster::new().remove(&id, &cwd).unwrap();
    assert!(!tree.exists(), "工作树删了");
    assert!(
        git_in(&repo, &["branch", "--list", &branch]).is_empty(),
        "没改动的分支删了"
    );
}

// —— 多会话原语（P5，docs/SUBAGENT-FORK.md 第 7 节 Orchestration）————————————————————

/// 回最后一条用户消息；以 `hold` 开头的那一轮卡住，等 `release` 才回。
struct Held {
    release: std::sync::Arc<tokio::sync::Notify>,
}

impl dock_spine::Sampler for Held {
    fn sample<'a>(
        &'a self,
        request: dock_spine::PromptRequest,
        _on_delta: Box<dyn FnMut(dock_spine::StreamDelta) + Send + 'a>,
    ) -> dock_spine::BoxFuture<'a, LlmOutput> {
        // 最后一条用户消息。
        let last = request
            .history
            .iter()
            .rev()
            .find_map(|e| match e {
                LogEvent::User(m) => Some(m.text.clone()),
                _ => None,
            })
            .unwrap_or_default();
        // 插件续跑时追加的提醒：只看最新的那一条（「hold」写在它里面就卡这一步）。
        let tail_hold = request
            .history
            .iter()
            .rev()
            .find(|e| matches!(e, LogEvent::User(_) | LogEvent::SystemReminder(_)))
            .is_some_and(|e| matches!(e, LogEvent::SystemReminder(t) if t.contains("hold")));
        let release = self.release.clone();
        Box::pin(async move {
            // 采样的上下文只在这个 future 被 poll 时才在：在 async 块里取。
            let cancel = dock_spine::sampling_cancel_token();
            if last.contains("hold") || tail_hold {
                match cancel {
                    Some(cancel) => tokio::select! {
                        _ = release.notified() => {}
                        _ = cancel.cancelled() => {}
                    },
                    None => release.notified().await,
                }
            }
            LlmOutput {
                text: format!("done: {last}"),
                ..Default::default()
            }
        })
    }
}

fn orch(root: &Context) -> std::sync::Arc<dock_orchestrator::Orchestrator> {
    root.get::<dock_orchestrator::Orchestrator>(dock_orchestrator::ORCHESTRATOR)
        .unwrap()
}

fn page_sessions(root: &Context, id: &str) -> std::sync::Arc<Sessions> {
    orch(root)
        .page_of(id)
        .and_then(|p| p.get::<Sessions>(SESSIONS))
        .unwrap_or_else(|| panic!("会话 {id} 开着"))
}

async fn wait_for(what: &str, mut ok: impl FnMut() -> bool) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while !ok() {
        assert!(std::time::Instant::now() < deadline, "等不到：{what}");
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
}

fn answered(s: &Sessions, text: &str) -> bool {
    s.events()
        .iter()
        .any(|e| matches!(e, LogEvent::LlmStream(o) if o.text == format!("done: {text}")))
}

fn spec(prompt: &str) -> dock_orchestrator::StartSpec {
    dock_orchestrator::StartSpec {
        prompt: prompt.into(),
        by: "flow".into(),
        ..Default::default()
    }
}

/// 起一个会话：平级新开一页、来源记 `by: plugin` 和插件 id、第一条消息送进去跑完；列表里看得到
/// 是谁起的、父会话是谁。
#[tokio::test(flavor = "multi_thread")]
async fn a_plugin_starts_a_session_with_its_lineage() {
    let release = std::sync::Arc::new(tokio::sync::Notify::new());
    let root = boot_with_llm(Some(std::sync::Arc::new(Held { release }))).await;
    let main = root.get::<Sessions>(SESSIONS).unwrap();
    main.attach_disk();
    main.append(LogEvent::User("主线".into()));
    let parent = main.live_session_id();

    let id = orch(&root).start(&root, spec("查一下日志")).await.unwrap();
    let new = page_sessions(&root, &id);
    wait_for("跑完第一轮", || answered(&new, "查一下日志")).await;
    let lineage = new.lineage().expect("记了来源");
    assert_eq!(lineage.parent, parent);
    assert_eq!(lineage.by, dock_spine::lineage::Origin::Plugin);
    assert_eq!(lineage.task.as_deref(), Some("flow"));
    assert!(
        !new.events()
            .iter()
            .any(|e| matches!(e, LogEvent::User(m) if m.text == "主线")),
        "空白起步"
    );
    let row = orch(&root)
        .list()
        .into_iter()
        .find(|s| s.id == id)
        .expect("列出来了");
    assert_eq!(row.started_by.as_deref(), Some("flow"));
    assert_eq!(row.parent.as_deref(), Some(parent.as_str()));

    // fork：带着来源会话的对话。
    let forked = orch(&root)
        .start(
            &root,
            dock_orchestrator::StartSpec {
                context: dock_spine::lineage::Seed::Fork,
                ..spec("接着主线")
            },
        )
        .await
        .unwrap();
    let f = page_sessions(&root, &forked);
    wait_for("fork 跑完", || answered(&f, "接着主线")).await;
    assert!(f
        .events()
        .iter()
        .any(|e| matches!(e, LogEvent::User(m) if m.text == "主线")));
}

/// 排队：上限 1 时第二个会话先开好页、第一条消息排着；第一个跑完一轮才送出去。
#[tokio::test(flavor = "multi_thread")]
async fn sessions_over_the_limit_wait_for_a_slot() {
    let release = std::sync::Arc::new(tokio::sync::Notify::new());
    let root = boot_with_llm(Some(std::sync::Arc::new(Held {
        release: release.clone(),
    })))
    .await;
    root.get::<Sessions>(SESSIONS).unwrap().attach_disk();
    let o = orch(&root);
    o.set_max_running(1);
    let a = o.start(&root, spec("hold a")).await.unwrap();
    let b = o.start(&root, spec("b")).await.unwrap();
    let status = |id: &str| o.list().into_iter().find(|s| s.id == id).unwrap().status;
    assert_eq!(status(&b), "queued");
    let sb = page_sessions(&root, &b);
    assert!(
        !sb.events().iter().any(|e| matches!(e, LogEvent::User(_))),
        "排着的还没收到消息"
    );
    // 排着的时候发的话跟在第一条后面。
    o.send(&b, "b2").unwrap();

    release.notify_one();
    let sa = page_sessions(&root, &a);
    wait_for("a 跑完", || answered(&sa, "hold a")).await;
    wait_for("b 放出去、两条都跑了", || {
        answered(&sb, "b") && answered(&sb, "b2")
    })
    .await;
    wait_for("都闲下来", || {
        status(&a) == "idle" && status(&b) == "idle"
    })
    .await;
}

/// 停一棵树：停它和从它分出去的会话（在跑的那一轮停下），不碰别的。
#[tokio::test(flavor = "multi_thread")]
async fn stopping_a_tree_stops_its_branches_only() {
    let release = std::sync::Arc::new(tokio::sync::Notify::new());
    let root = boot_with_llm(Some(std::sync::Arc::new(Held { release }))).await;
    root.get::<Sessions>(SESSIONS).unwrap().attach_disk();
    let o = orch(&root);
    let a = o.start(&root, spec("hold a")).await.unwrap();
    let c = o
        .start(
            &root,
            dock_orchestrator::StartSpec {
                from: Some(a.clone()),
                ..spec("hold c")
            },
        )
        .await
        .unwrap();
    let other = o.start(&root, spec("hold other")).await.unwrap();
    let working = |id: &str| {
        o.page_of(id)
            .and_then(|p| p.get::<SessionRef>(SESSION_PORT))
            .is_some_and(|p| p.working())
    };
    wait_for("三个都在跑", || {
        working(&a) && working(&c) && working(&other)
    })
    .await;

    assert_eq!(o.tree(&a), vec![a.clone(), c.clone()]);
    let stopped = o.stop(&a, true).unwrap();
    assert_eq!(stopped, vec![a.clone(), c.clone()]);
    wait_for("a、c 停下", || !working(&a) && !working(&c)).await;
    assert!(working(&other), "别的会话不受影响");
    o.stop(&other, false).unwrap();
}

/// Rhai 插件经 `host.session_*` 用多会话原语：起会话（来源记成这个插件）、列出来、发消息、停掉。
#[tokio::test(flavor = "multi_thread")]
async fn a_rhai_plugin_drives_other_sessions() {
    let release = std::sync::Arc::new(tokio::sync::Notify::new());
    let root = boot_with_llm(Some(std::sync::Arc::new(Held { release }))).await;
    let main = root.get::<Sessions>(SESSIONS).unwrap();
    main.attach_disk();
    main.append(LogEvent::User("主线".into()));
    let home = std::path::PathBuf::from(std::env::var("DOCK_HOME").unwrap());
    let _ = root.provide(
        dock_spine::PLUGIN_SETTINGS,
        dock_spine::PluginSettings::at(home.join("plugin-settings.json")),
    );
    // 插件运行器已经在（测试树装策略时挂的，`install_policies`）。
    let dir = home.join("plugins");
    std::fs::create_dir_all(dir.join("flow")).unwrap();
    std::fs::write(
        dir.join("flow/source.rhai"),
        r#"#{
    inject: [],
    apply: |host| {
        host.register_tool(#{
            name: "kick",
            description: "start, list, send, stop",
            parameters: #{ type: "object", properties: #{} },
            execute: |args| {
                let id = host.session_start(#{ prompt: "hold job", title: "job" });
                let mine = host.session_list().filter(|s| s.id == id);
                host.session_send(id, "next");
                let stopped = host.session_stop(id, true);
                `${id}|${mine[0].started_by}|${mine[0].status}|${stopped.len()}`
            }
        });
    }
}"#,
    )
    .unwrap();
    root.get::<dock_spine::DynamicRunner>(dock_spine::DYNAMIC_CORDIS_RUNNER)
        .unwrap()
        .boot_disk_from(&[(dock_spine::PersistScope::User, dir)])
        .await;
    let out = root
        .get::<Tools>(TOOLS)
        .unwrap()
        .execute(ToolCall {
            id: "k".into(),
            name: "kick".into(),
            arguments: "{}".into(),
        })
        .await;
    let parts: Vec<&str> = out.content.split('|').collect();
    assert_eq!(parts.len(), 4, "{}", out.content);
    let (id, by, status, stopped) = (parts[0], parts[1], parts[2], parts[3]);
    assert_eq!(by, "flow");
    assert_eq!(status, "running");
    assert_eq!(stopped, "1");
    let s = page_sessions(&root, id);
    assert_eq!(s.lineage().unwrap().by, dock_spine::lineage::Origin::Plugin);
    assert_eq!(s.live_title().as_deref(), Some("job"));
}

/// 停一个会话：排在这一轮后面的消息一起丢掉，停下之后不会接着跑。
#[tokio::test(flavor = "multi_thread")]
async fn stopping_drops_what_was_queued_behind_the_turn() {
    let release = std::sync::Arc::new(tokio::sync::Notify::new());
    let root = boot_with_llm(Some(std::sync::Arc::new(Held { release }))).await;
    root.get::<Sessions>(SESSIONS).unwrap().attach_disk();
    let o = orch(&root);
    let a = o.start(&root, spec("hold a")).await.unwrap();
    let port = o
        .page_of(&a)
        .and_then(|p| p.get::<SessionRef>(SESSION_PORT))
        .unwrap();
    wait_for("a 在跑", || port.working()).await;
    o.send(&a, "after").unwrap();
    wait_for("排上了", || !port.queued_prompts().is_empty()).await;
    o.stop(&a, false).unwrap();
    wait_for("停下", || !port.working()).await;
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    let s = page_sessions(&root, &a);
    assert!(
        !s.events()
            .iter()
            .any(|e| matches!(e, LogEvent::User(m) if m.text == "after")),
        "排着的那条没有接着跑：{:?}",
        s.events()
    );
}

// —— 插件 goal（P6，docs/SUBAGENT-FORK.md 第 8 节）：测试用 Rhai 插件完整控制一个目标的流程 ——————

/// 假平台：第 `pass_at` 轮起验收通过，之前回一条意见（`hold_feedback` 时意见里带 hold，让下一轮卡住）。
struct Platform {
    pass_at: i64,
    hold_feedback: bool,
    calls: std::sync::Mutex<Vec<(String, i64)>>,
}

struct GoalFlow {
    root: Booted,
    release: std::sync::Arc<tokio::sync::Notify>,
    platform: std::sync::Arc<Platform>,
    plugins: std::path::PathBuf,
    _tools: Vec<cordis::Disposable>,
}

async fn goal_flow(pass_at: i64, hold_feedback: bool) -> GoalFlow {
    let release = std::sync::Arc::new(tokio::sync::Notify::new());
    let root = boot_with_llm(Some(std::sync::Arc::new(Held {
        release: release.clone(),
    })))
    .await;
    root.get::<Sessions>(SESSIONS).unwrap().attach_disk();
    let home = std::path::PathBuf::from(std::env::var("DOCK_HOME").unwrap());
    let _ = root.provide(
        dock_spine::PLUGIN_SETTINGS,
        dock_spine::PluginSettings::at(home.join("plugin-settings.json")),
    );
    // 插件运行器已经在（测试树装策略时挂的，`install_policies`）。
    let platform = std::sync::Arc::new(Platform {
        pass_at,
        hold_feedback,
        calls: Default::default(),
    });
    let check = {
        let platform = platform.clone();
        let body: dock_spine::ToolBody = std::sync::Arc::new(move |call: ToolCall| {
            let platform = platform.clone();
            Box::pin(async move {
                let v: serde_json::Value = serde_json::from_str(&call.arguments).unwrap();
                let round = v["round"].as_i64().unwrap();
                platform
                    .calls
                    .lock()
                    .unwrap()
                    .push((v["page"].as_str().unwrap().to_string(), round));
                let pass = round >= platform.pass_at;
                let hold = if platform.hold_feedback { " hold" } else { "" };
                dock_spine::ToolResult {
                    call_id: call.id,
                    name: call.name,
                    content: serde_json::json!({
                        "pass": pass,
                        "feedback": format!("第 {round} 轮登录页还是 500{hold}"),
                    })
                    .to_string(),
                    ..Default::default()
                }
            })
        });
        root.get::<Tools>(TOOLS)
            .unwrap()
            .register_dynamic(
                dock_spine::ToolSpec {
                    name: "platform_check".into(),
                    description: "fake platform acceptance".into(),
                    parameters_json: r#"{"type":"object","properties":{}}"#.into(),
                },
                body,
            )
            .unwrap()
    };
    let plugins = home.join("plugins");
    std::fs::create_dir_all(plugins.join("pgoal")).unwrap();
    std::fs::copy(
        concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/platform-goal/source.rhai"
        ),
        plugins.join("pgoal/source.rhai"),
    )
    .unwrap();
    root.get::<dock_spine::DynamicRunner>(dock_spine::DYNAMIC_CORDIS_RUNNER)
        .unwrap()
        .boot_disk_from(&[(dock_spine::PersistScope::User, plugins.clone())])
        .await;
    GoalFlow {
        root,
        release,
        platform,
        plugins,
        _tools: vec![check],
    }
}

async fn call(root: &Context, name: &str, args: serde_json::Value) -> dock_spine::ToolResult {
    root.get::<Tools>(TOOLS)
        .unwrap()
        .execute(ToolCall {
            id: format!("t-{name}"),
            name: name.into(),
            arguments: args.to_string(),
        })
        .await
}

async fn goal_status(root: &Context, id: &str) -> String {
    call(root, "pgoal_status", serde_json::json!({ "page": id }))
        .await
        .content
}

async fn wait_status(root: &Context, id: &str, want: &str) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        let got = goal_status(root, id).await;
        if got == want {
            return;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "目标状态等不到 {want}，现在是 {got}；主页：{:?}",
            root.get::<Sessions>(SESSIONS).unwrap().events()
        );
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
}

/// 开始 → 每轮开头提醒目标 → 想收尾时问平台验收 → 没过就把意见交回循环、同一轮里接着跑 → 过了放行收尾。
/// 全程只靠 Rhai 挂在 agent 循环的 `agent/step-start` / `agent/turn-end` 上；在跑时内置 /goal 起不来，收尾后放开。
#[tokio::test(flavor = "multi_thread")]
async fn a_rhai_plugin_runs_a_platform_goal_through_the_loop_hooks() {
    let f = goal_flow(2, false).await;
    let root = &f.root;
    let goal = root.get::<Goal>(GOAL).unwrap();
    let out = call(
        root,
        "pgoal_start",
        serde_json::json!({ "objective": "hold 修登录页" }),
    )
    .await;
    assert!(!out.is_error, "{}", out.content);
    assert_eq!(goal.external_owner().as_deref(), Some("pgoal"));
    let refused = goal.start("内置目标").unwrap_err();
    assert!(refused.contains("pgoal"), "{refused}");

    f.release.notify_one();
    wait_status(root, "main", "done|2|1").await;
    assert_eq!(
        *f.platform.calls.lock().unwrap(),
        vec![("main".to_string(), 1), ("main".to_string(), 2)],
        "每次想收尾都问一次平台"
    );
    let events = root.get::<Sessions>(SESSIONS).unwrap().events();
    let reminders: Vec<&str> = events
        .iter()
        .filter_map(|e| match e {
            LogEvent::SystemReminder(t) => Some(t.as_str()),
            _ => None,
        })
        .collect();
    assert!(
        reminders
            .iter()
            .any(|t| t.contains("平台目标：hold 修登录页")),
        "一轮开头提醒了目标：{reminders:?}"
    );
    assert!(
        reminders
            .iter()
            .any(|t| t.contains("验收没过：第 1 轮登录页还是 500")),
        "带着验收意见接着跑：{reminders:?}"
    );
    let turn_ends = events
        .iter()
        .filter(|e| matches!(e, LogEvent::TurnEnd(_)))
        .count();
    assert_eq!(turn_ends, 1, "续跑在同一轮里，不另开一轮");
    assert_eq!(goal.external_owner(), None, "收尾放开");
    goal.start("内置目标").unwrap();
}

/// 到了验收次数上限还没过：判失败、放行结束、放开占用。
#[tokio::test(flavor = "multi_thread")]
async fn a_platform_goal_fails_after_its_last_round() {
    let f = goal_flow(99, false).await;
    let root = &f.root;
    call(
        root,
        "pgoal_start",
        serde_json::json!({ "objective": "修登录页", "max_rounds": 2 }),
    )
    .await;
    wait_status(root, "main", "failed|2|1").await;
    assert_eq!(f.platform.calls.lock().unwrap().len(), 2);
    assert_eq!(root.get::<Goal>(GOAL).unwrap().external_owner(), None);
}

/// 落盘恢复：续跑卡在中途时把插件重启（停掉时占用放开，重新跑起来时从落盘的状态重新占住），
/// 新跑起来的那份照样接着验收到完成；插件停用时还占着的放开。
#[tokio::test(flavor = "multi_thread")]
async fn a_platform_goal_survives_a_plugin_restart() {
    let f = goal_flow(3, true).await;
    let root = &f.root;
    let goal = root.get::<Goal>(GOAL).unwrap();
    call(
        root,
        "pgoal_start",
        serde_json::json!({ "objective": "修登录页" }),
    )
    .await;
    // 第 1 次没过，意见里带 hold：接着跑的那一步卡住。
    wait_status(root, "main", "running|2|1").await;
    let runner = root
        .get::<dock_spine::DynamicRunner>(dock_spine::DYNAMIC_CORDIS_RUNNER)
        .unwrap();
    let (spec, _) = dock_spine::find_disk(
        "pgoal",
        None,
        &[(dock_spine::PersistScope::User, f.plugins.clone())],
    )
    .unwrap();
    runner.reload_disk(&spec).await.unwrap();
    assert_eq!(
        goal.external_owner().as_deref(),
        Some("pgoal"),
        "重新跑起来后重新占住"
    );
    f.release.notify_one();
    wait_status(root, "main", "running|3|2").await;
    f.release.notify_one();
    wait_status(root, "main", "done|3|2").await;
    assert_eq!(goal.external_owner(), None);

    call(
        root,
        "pgoal_start",
        serde_json::json!({ "objective": "hold 再来一单" }),
    )
    .await;
    assert_eq!(goal.external_owner().as_deref(), Some("pgoal"));
    runner.disable_disk(&spec).await.unwrap();
    assert_eq!(goal.external_owner(), None, "停用就放开");
    f.release.notify_one();
}

/// 反过来：内置目标在跑时，插件占不了那一页。
#[tokio::test(flavor = "multi_thread")]
async fn a_plugin_cannot_claim_a_page_with_a_builtin_goal() {
    let f = goal_flow(1, false).await;
    let root = &f.root;
    root.get::<Goal>(GOAL).unwrap().start("内置目标").unwrap();
    let home = std::path::PathBuf::from(std::env::var("DOCK_HOME").unwrap());
    let dir = home.join("plugins2");
    std::fs::create_dir_all(dir.join("claimer")).unwrap();
    std::fs::write(
        dir.join("claimer/source.rhai"),
        r#"#{ inject: [], apply: |host| {
            host.register_tool(#{ name: "claim_main", description: "x",
                parameters: #{ type: "object", properties: #{} },
                execute: |args| { host.goal_claim("main"); "claimed" } });
        } }"#,
    )
    .unwrap();
    root.get::<dock_spine::DynamicRunner>(dock_spine::DYNAMIC_CORDIS_RUNNER)
        .unwrap()
        .boot_disk_from(&[(dock_spine::PersistScope::User, dir)])
        .await;
    let out = call(root, "claim_main", serde_json::json!({})).await;
    assert!(out.content.contains("内部目标"), "{}", out.content);
    assert_eq!(root.get::<Goal>(GOAL).unwrap().external_owner(), None);
}
