//! 记忆笔记记下来源会话（e2e）：整棵产品树 + 脚本化的模型，两页会话共用一个 DOCK_HOME。
//!
//! 会话 A 里模型照系统提示词的样例写一篇负向笔记、`/flush` 一次：笔记和观察都盖上 A 的
//! 会话和修改时间，索引里显示 `description`。会话 B（另一棵树，像另一个进程）里模型
//! `memory_get` 读这篇，拿到 A 的原始日志路径；再整篇重写（没抄 frontmatter），A 的会话
//! 接回来、B 的追加在后面。
//!
//! 另一个用例走自动沉淀：flush 照提示词把试过不行的路单独写一节（带 frontmatter），Dock 把它
//! 拆成一篇负向观察；dream 整理时看得到这个类型，写出的主题还是负向、带锚点。

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use cordis::Context;
use dock_spine::{
    agent_loop, install_core, install_policies, permissions, settings, tool_memory, turn,
    workspace_tools, AppSettings, BoxFuture, Llm, LlmOutput, LogEvent, LoopHandle, Memory,
    PermissionMode, PromptRequest, Sampler, Sessions, StreamDelta, ToolCall, AGENT_LOOP, LLM,
    MEMORY, SESSIONS, SETTINGS,
};

/// 按顺序回 `steps`，用完了回一句话收尾；flush 的旁路调用（系统提示词是记忆助手）回
/// `flush`，dream 的回 `dream`。每次请求（系统提示词 + 历史）都记下来。
struct Script {
    steps: Mutex<VecDeque<LlmOutput>>,
    seen: Mutex<Vec<String>>,
    flush: &'static str,
    dream: &'static str,
}

const FLUSH: &str = "## Decisions\n\n- 登录注入查过了，不成立\n";

impl Script {
    fn new(steps: Vec<LlmOutput>) -> Arc<Self> {
        Self::depositing(steps, FLUSH, "NO_REPLY")
    }

    fn depositing(steps: Vec<LlmOutput>, flush: &'static str, dream: &'static str) -> Arc<Self> {
        Arc::new(Self {
            steps: Mutex::new(steps.into()),
            seen: Mutex::default(),
            flush,
            dream,
        })
    }

    /// 系统提示词含 `needle` 的那次请求。
    fn request(&self, needle: &str) -> String {
        self.seen
            .lock()
            .unwrap()
            .iter()
            .find(|r| r.contains(needle))
            .cloned()
            .unwrap_or_else(|| panic!("没有含 {needle} 的请求"))
    }
}

impl Sampler for Script {
    fn sample<'a>(
        &'a self,
        request: PromptRequest,
        _on_delta: Box<dyn FnMut(StreamDelta) + Send + 'a>,
    ) -> BoxFuture<'a, LlmOutput> {
        Box::pin(async move {
            let deposit = if request.system.contains("memory assistant") {
                Some(self.flush)
            } else if request.system.contains("performing a dream") {
                Some(self.dream)
            } else {
                None
            };
            self.seen
                .lock()
                .unwrap()
                .push(format!("{}\n{:?}", request.system, request.history));
            if let Some(text) = deposit {
                return LlmOutput {
                    text: text.into(),
                    ..LlmOutput::default()
                };
            }
            self.steps
                .lock()
                .unwrap()
                .pop_front()
                .unwrap_or_else(|| LlmOutput {
                    text: "好了".into(),
                    ..LlmOutput::default()
                })
        })
    }
}

fn call(id: &str, name: &str, arguments: serde_json::Value) -> LlmOutput {
    LlmOutput {
        tool_calls: vec![ToolCall {
            id: id.into(),
            name: name.into(),
            arguments: arguments.to_string(),
        }],
        ..LlmOutput::default()
    }
}

/// 一页会话：产品同款的那几颗（真工具表 + 权限门 + 记忆 + 自带策略插件，后者往每步
/// 注入记忆段），模型换成脚本；权限全放行、落盘。
async fn page(script: Arc<Script>) -> Context {
    let root = Context::new();
    install_core(&root).await.unwrap();
    for plugin in [
        settings(),
        turn(),
        permissions(),
        workspace_tools(),
        tool_memory(),
    ] {
        root.plugin(plugin, ()).unwrap().wait().await.unwrap();
    }
    install_policies(&root).await.unwrap();
    root.provide(LLM, Llm::from_sampler(root.clone(), script))
        .unwrap();
    root.plugin(agent_loop(), ()).unwrap().wait().await.unwrap();
    root.require::<AppSettings>(SETTINGS)
        .unwrap()
        .set_permission_mode(PermissionMode::Allow);
    root.require::<Sessions>(SESSIONS).unwrap().attach_disk();
    root
}

async fn run(root: &Context, prompt: &str) {
    root.require::<LoopHandle>(AGENT_LOOP)
        .unwrap()
        .run(prompt)
        .await
        .unwrap();
}

/// 这一页里某次工具调用的结果。
fn tool_output(root: &Context, id: &str) -> String {
    root.require::<Sessions>(SESSIONS)
        .unwrap()
        .events()
        .iter()
        .find_map(|e| match e {
            LogEvent::ToolExecute {
                id: got, content, ..
            } if got == id => Some(content.clone()),
            _ => None,
        })
        .unwrap_or_else(|| panic!("没有 {id} 的结果"))
}

fn meta(path: &Path) -> dock_memory::record::NoteMeta {
    let text = std::fs::read_to_string(path).unwrap();
    dock_memory::record::parse_note(&text).meta
}

/// `$DOCK_HOME/sessions/<cwd>/<id>/chat_history.jsonl`。
fn transcript_of(home: &Path, id: &str) -> PathBuf {
    std::fs::read_dir(home.join("sessions"))
        .unwrap()
        .flatten()
        .map(|e| e.path().join(id).join("chat_history.jsonl"))
        .find(|p| p.is_file())
        .unwrap_or_else(|| panic!("会话 {id} 没落盘"))
}

#[tokio::test]
async fn memory_notes_record_the_sessions_they_came_from() {
    let _env = dock_base::test_env::scoped()
        .home()
        .set("DOCK_MEMORY", "1")
        .set("DOCK_CUA_DRIVER", "off");
    let home = dock_base::config::dock_home();

    // —— 会话 A：照样例写一篇负向笔记 ——————————————————————————————————————————
    let note = |root: &Context| {
        root.require::<Memory>(MEMORY)
            .unwrap()
            .root()
            .workspace
            .topics
            .join("login-sqli.md")
    };
    let script_a = Script::new(vec![]);
    let a = page(script_a.clone()).await;
    let path = note(&a);
    script_a.steps.lock().unwrap().push_back(call(
        "w1",
        "write_file",
        serde_json::json!({
            "target_file": path,
            "contents": "---\ndescription: 登录接口的 SQL 注入试过，不成立\nkind: negative\nanchor: /api/login\n---\n# 登录注入不成立\n\nusername 走了参数化查询。\n",
        }),
    ));
    run(&a, "登录那个注入试过了，不成立，记一下").await;
    let id_a = a.require::<Sessions>(SESSIONS).unwrap().live_session_id();
    assert!(!id_a.is_empty());

    // 模型看得到怎么写：系统提示词里的记忆段带完整样例，说明 sessions / modified 归 Dock。
    let first_request = script_a.seen.lock().unwrap().first().cloned().unwrap();
    assert!(
        first_request.contains("description: 登录接口的 SQL 注入试过，不成立")
            && first_request.contains("`sessions`、`modified` 是 Dock 写盘时自动记的"),
        "记忆段没教 frontmatter 怎么写"
    );
    let written = tool_output(&a, "w1");
    assert!(!written.contains("frontmatter 有问题"), "{written}");

    let login = meta(&path);
    assert_eq!(login.sessions, vec![id_a.clone()]);
    assert!(login.modified.is_some());
    assert_eq!(login.kind, dock_memory::record::Kind::Negative);
    let transcript_a = transcript_of(&home, &id_a);
    assert!(
        std::fs::read_to_string(&transcript_a)
            .unwrap()
            .contains("登录那个注入试过了"),
        "A 的日志里应有当时的原话"
    );

    // 索引里摘要是 description，标出负向。
    let memory = a.require::<Memory>(MEMORY).unwrap();
    dock_memory::manifest::refresh_all(&memory.root()).unwrap();
    let index = std::fs::read_to_string(memory.root().workspace.root.join("MEMORY.md")).unwrap();
    let line = index
        .lines()
        .find(|l| l.contains("登录注入不成立"))
        .unwrap_or_else(|| panic!("索引里没有这篇：{index}"));
    assert!(
        line.contains("`负向`") && line.contains("— 登录接口的 SQL 注入试过，不成立"),
        "{line}"
    );

    // /flush 写的观察也记 A。
    let flushed = dock_spine::run_flush(&a, true).await.unwrap();
    let observation = flushed
        .strip_prefix("记忆 flush 已写入 ")
        .unwrap_or_else(|| panic!("{flushed}"));
    let observation = meta(Path::new(observation));
    assert_eq!(observation.sessions, vec![id_a.clone()]);
    assert!(observation.modified.is_some());

    // —— 会话 B：读到这篇，找回 A 的原话；整篇重写不丢 A ———————————————————————————
    let script_b = Script::new(vec![
        call(
            "g1",
            "memory_get",
            serde_json::json!({ "path": "login-sqli" }),
        ),
        call(
            "w2",
            "write_file",
            serde_json::json!({
                "target_file": path,
                "contents": "# 登录注入不成立\n\nusername、password 都走了参数化查询。\n",
            }),
        ),
    ]);
    let b = page(script_b).await;
    run(&b, "登录注入之前查过吗？查过就补一句 password 也参数化了").await;
    let id_b = b.require::<Sessions>(SESSIONS).unwrap().live_session_id();
    assert!(!id_b.is_empty() && id_b != id_a);

    let got = tool_output(&b, "g1");
    assert!(
        got.contains(&format!("`{id_a}` → {}", transcript_a.display())),
        "memory_get 要指出 A 的日志：{got}"
    );
    assert!(got.contains("不要整份读"), "{got}");

    assert_eq!(meta(&path).sessions, vec![id_a.clone(), id_b.clone()]);
    // 重写时没写 description：建议补上，但不算写错。
    let rewritten = tool_output(&b, "w2");
    assert!(
        rewritten.contains("description") && rewritten.contains("可以不改"),
        "{rewritten}"
    );
    assert!(!rewritten.contains("改了再写"), "{rewritten}");
}

/// flush 照提示词写的：一节普通的决定 + 一节试过不行的路（带 frontmatter，还顺手编了个会话）。
const FLUSH_TYPED: &str = "## Decisions\n\n- 登录接口的查询都走参数化\n\n\
## 登录注入不成立\n---\ndescription: /api/login 的 SQL 注入试过，不成立\nkind: negative\n\
anchor: /api/login\nsessions: [made-up]\n---\n试了 ' OR 1=1 和堆叠查询，都被参数化挡住；换了查询构造器再试。\n";

/// dream 照提示词写的：负向那篇还是负向、带锚点；普通的那篇只写说明。
const DREAM_TYPED: &str = "## 登录注入不成立\n---\ndescription: /api/login 的 SQL 注入试过，不成立\n\
kind: negative\nanchor: /api/login\n---\n参数化查询挡住了；换了查询构造器再试。\n\n\
## 登录查询参数化\n---\ndescription: 登录接口的查询都走参数化\n---\nusername、password 都参数化。\n";

#[tokio::test]
async fn deposits_keep_dead_ends_typed_from_flush_to_dream() {
    let _env = dock_base::test_env::scoped()
        .home()
        .set("DOCK_MEMORY", "1")
        .set("DOCK_CUA_DRIVER", "off");
    let script = Script::depositing(vec![], FLUSH_TYPED, DREAM_TYPED);
    let a = page(script.clone()).await;
    run(&a, "登录那个注入试过了，不成立").await;
    let id_a = a.require::<Sessions>(SESSIONS).unwrap().live_session_id();
    assert!(!id_a.is_empty());

    // flush：提示词教了怎么单独记死路；Dock 拆成两篇，死路那篇是负向观察。
    let flushed = dock_spine::run_flush(&a, true).await.unwrap();
    let taught = script.request("memory assistant");
    assert!(
        taught.contains("kind: negative")
            && taught.contains("Never write `sessions` or `modified`"),
        "flush 提示词没教类型"
    );
    let paths: Vec<PathBuf> = flushed
        .lines()
        .filter_map(|l| l.strip_prefix("- "))
        .map(PathBuf::from)
        .collect();
    assert_eq!(paths.len(), 2, "{flushed}");
    let dead_end = paths
        .iter()
        .map(|p| meta(p))
        .find(|m| m.kind == dock_memory::record::Kind::Negative)
        .unwrap_or_else(|| panic!("没拆出负向观察：{flushed}"));
    assert_eq!(dead_end.anchor.as_deref(), Some("/api/login"));
    assert_eq!(
        dead_end.description.as_deref(),
        Some("/api/login 的 SQL 注入试过，不成立")
    );
    assert_eq!(
        dead_end.sessions,
        vec![id_a.clone()],
        "模型编的会话不该留下"
    );

    // dream：看得到观察的类型，写出的主题还是负向、带锚点，来源是 A。
    let dreamed = dock_spine::run_dream(&a).await.unwrap();
    let asked = script.request("performing a dream");
    assert!(
        asked.contains("kind: negative") && asked.contains("never fold it into a positive topic"),
        "dream 没看到 / 没被教类型"
    );
    let memory = a.require::<Memory>(MEMORY).unwrap();
    let topics = memory.root().workspace.topics;
    let topic = std::fs::read_dir(&topics)
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .find(|p| {
            std::fs::read_to_string(p)
                .unwrap()
                .contains("# 登录注入不成立")
        })
        .unwrap_or_else(|| panic!("dream 没写出这篇：{dreamed}"));
    let topic = meta(&topic);
    assert_eq!(topic.kind, dock_memory::record::Kind::Negative);
    assert_eq!(topic.anchor.as_deref(), Some("/api/login"));
    assert_eq!(topic.sessions, vec![id_a.clone()]);

    // 索引：负向主题标出来、说明是写的那句；普通主题不标。
    let index = std::fs::read_to_string(memory.root().workspace.root.join("MEMORY.md")).unwrap();
    let line = |needle: &str| {
        index
            .lines()
            .find(|l| l.contains(needle))
            .unwrap_or_else(|| panic!("索引里没有 {needle}：{index}"))
            .to_string()
    };
    assert!(
        line("**登录注入不成立**").contains("`负向` — /api/login 的 SQL 注入试过，不成立"),
        "{index}"
    );
    assert!(!line("**登录查询参数化**").contains("负向"), "{index}");
}
