//! Origin pairing, dock.1 handshake, turn projection, permission dual-resolve.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use cordis::Context;
use dock_gateway::{
    devices, gateway_bind, gateway_idle, gateway_remote, gateway_serve, ServeConfig, ServeControl,
    GATEWAY, GATEWAY_SERVE, PROTOCOL_VERSION,
};
use dock_spine::{
    agent_loop, agent_presets, compact, install_fakes, install_without_llm, mcp_client,
    permissions, settings, slash, tool_ask_user, tool_goal, tool_task, turn, AgentPresets,
    AppSettings, BoxFuture, Compact, ExtraSlashKind, Goal, Llm, LlmOutput, LogEvent, LoopHandle,
    Mcp, PermissionOptionKind, Permissions, PromptRequest, Sampler, Sessions, Slash, SlashEntry,
    StreamDelta, TaskConfig, ToolCall, Tools, TurnControl, AGENT_LOOP, AGENT_PRESETS, COMPACT,
    GOAL, LLM, MCP, PERMISSIONS, SESSIONS, SETTINGS, SLASH, TOOLS, TURN,
};
use dock_spine::{QueuedItem, SessionPort, SessionRef, SESSION_PORT};
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::header::ORIGIN as ORIGIN_HEADER;
use tokio_tungstenite::tungstenite::Message;

const PAGE_ORIGIN: &str = "http://localhost:5173";
const APP: &str = "example-app";

#[derive(Clone)]
struct TestSession {
    ctx: Context,
    working: Arc<AtomicBool>,
    /// 按住不放：这一轮一直「在跑」，后面的消息才排得上队（测排队 / 插话用）。
    hold: Arc<AtomicBool>,
    /// 排着的消息（带各自的图）。
    queued: Arc<Mutex<Vec<QueuedItem>>>,
}

impl SessionPort for TestSession {
    fn submit(&self, text: String, _send_now: bool) {
        let ctx = self.ctx.clone();
        let working = self.working.clone();
        working.store(true, Ordering::SeqCst);
        if self.hold.load(Ordering::SeqCst) {
            // 按住：这一轮不结束，也不跑后面的。
            return;
        }
        tokio::spawn(async move {
            if let Some(handle) = ctx.get::<LoopHandle>(AGENT_LOOP) {
                let _ = handle.run(text).await;
            }
            working.store(false, Ordering::SeqCst);
        });
    }

    fn submit_with_images(&self, text: String, images: Vec<dock_spine::UserImage>, send_now: bool) {
        // 只有按住不放时才排队（测排队 / 插话）；平常跟 `submit` 一样直接跑。
        if self.hold.load(Ordering::SeqCst) && self.working() && !send_now {
            let mut queued = self.queued.lock().unwrap();
            let id = format!("prompt-queued-{}", queued.len());
            queued.push(QueuedItem { id, text, images });
            return;
        }
        // 这个 fake 的 turn 入口只有文本：图先放进会话的图片槽（append 会取走）。
        if !images.is_empty() {
            if let Some(sessions) = self.ctx.get::<Sessions>(SESSIONS) {
                sessions.queue_user_images(images);
            }
        }
        self.submit(text, send_now);
    }

    fn steer(&self, text: String, images: Vec<dock_spine::UserImage>) {
        if self.working() {
            dock_spine::steer(&self.ctx, text, images);
        } else {
            self.submit(text, false);
        }
    }

    fn steer_queued(&self, _id: Option<String>) {}

    fn merge_side_note(&self, note: String) {
        if let Some(sessions) = self.ctx.get::<Sessions>(SESSIONS) {
            if self.working() {
                sessions.push_side_note(note);
            } else {
                sessions.append_side_note(&note);
            }
        }
    }

    fn working(&self) -> bool {
        self.working.load(Ordering::SeqCst)
    }

    fn cancel(&self) {
        if let Some(turn) = self.ctx.get::<TurnControl>(TURN) {
            turn.cancel();
        }
    }

    fn has_queued(&self) -> bool {
        false
    }

    fn compact(&self, context: String) {
        let ctx = self.ctx.clone();
        tokio::spawn(async move {
            if let Some(compact) = ctx.get::<Compact>(COMPACT) {
                let extra = (!context.is_empty()).then_some(context.as_str());
                let _ = compact.run_on(&ctx, extra).await;
            }
        });
    }

    fn queued_prompts(&self) -> Vec<QueuedItem> {
        self.queued.lock().unwrap().clone()
    }

    fn promote(&self, _id: Option<String>) {}

    fn take_queued(&self, _id: Option<String>) -> Option<QueuedItem> {
        None
    }
}

struct Harness {
    ctx: Context,
    addr: SocketAddr,
    http: reqwest::Client,
}

/// 测试里的 HTTP 客户端走 `dock_base::http::client_builder`：nextest 的 setup 脚本设了
/// `DOCK_TEST_NO_PROXY` 时不读系统代理（macOS 上每个进程都去找 configd，十几个进程一起排队，
/// 每条用例在 `Harness::boot` 里白等 5 秒以上）。
fn http_client() -> reqwest::Client {
    dock_base::http::client_builder().build().unwrap()
}

/// 这个测试二进制共用一个隔离的 `DOCK_HOME`：多线程用例的分页会落盘，
/// 不能写进本机 `~/.dock`，也不能读到本机的模型配置。
/// 把 `dir` 清成一个空目录（上一轮同号进程留下的东西不能接着用）。
fn fresh_home(dir: &std::path::Path) {
    let _ = std::fs::remove_dir_all(dir);
    std::fs::create_dir_all(dir).unwrap();
}

fn isolated_home() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        // 按 pid 起名、开头先清空：进程号会复用，不清的话会接着用上一轮某个同号进程留下的
        // `$DOCK_HOME`（插件设置、密钥…），用例读到别人的旧值偶发失败。活着的进程不会同号，
        // 清它是安全的；名字照旧按 pid，留在临时目录里的总数有上限。
        let dir = std::env::temp_dir().join(format!("dock-gateway-test-{}", std::process::id()));
        fresh_home(&dir);
        std::env::set_var("DOCK_HOME", &dir);
        std::env::set_var("DOCK_AGENTS_HOME", dir.join(".agents"));
        std::env::set_var("DOCK_CUA_DRIVER", "off");
    });
}

/// 用户层预设在共用的 `$DOCK_HOME/presets` 里，`preset/list` 每次现读盘：写它或拿整张
/// 列表做前后对比的用例互斥，否则会看到别的用例刚写的预设。
async fn presets_disk() -> tokio::sync::MutexGuard<'static, ()> {
    static LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    LOCK.lock().await
}

/// 一个存在的、这次独有的项目目录。
/// 项目自带的插件第一次加载前在打开它的那一页上问（`DynamicRunner::boot_disk_on`）：
/// 像用户在 GUI 里那样点「允许」。
async fn approve_project_plugin(gui: &mut Rpc, thread_id: &str) {
    for _ in 0..100 {
        let resolved = gui
            .call(
                "permission/resolve",
                json!({ "threadId": thread_id, "decision": "approve" }),
            )
            .await;
        if resolved["result"]["ok"] == true {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("没等到项目插件的确认");
}

fn project_dir(tag: &str) -> std::path::PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("dock-gw-{tag}-{}-{nanos}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir.canonicalize().unwrap()
}

/// 测试用的建页工厂：每页自己的会话（落盘）、设置、权限队列、轮次、循环和
/// session.port——和 `dock-cli` 的真分页一样按 `PER_TAB_SERVICES` 隔离。
fn test_page_mount() -> dock_spine::TabMount {
    Arc::new(|index, kind| {
        cordis::plugin_async(
            "test.page",
            cordis::Inject::new(),
            move |ctx, _: &()| async move {
                let sessions = Sessions::tab(ctx.clone(), index);
                // 旁问页（侧边聊天）不落盘，同 `dock-cli` 的 `tab.sessions`。
                if kind == dock_spine::TabKind::Normal {
                    sessions.attach_disk();
                }
                // 预设按页：和 `dock-cli` 的 `tab.presets` 一样从上层 fork 一份。
                let presets = ctx
                    .get::<dock_spine::Tabs>(dock_spine::TABS)
                    .and_then(|tabs| tabs.mount_source(index).get::<AgentPresets>(AGENT_PRESETS))
                    .map(|p| p.fork());
                if let Some(presets) = &presets {
                    sessions.seed_preset_if_unset(&presets.current_id());
                }
                let _ = ctx.provide(SESSIONS, sessions)?;
                if let Some(presets) = presets {
                    let _ = ctx.provide(AGENT_PRESETS, presets)?;
                }
                ctx.plugin(settings(), ())?.wait().await?;
                ctx.plugin(permissions(), ())?.wait().await?;
                ctx.plugin(turn(), ())?.wait().await?;
                ctx.plugin(agent_loop(), ())?.wait().await?;
                let port = TestSession {
                    ctx: ctx.clone(),
                    working: Arc::new(AtomicBool::new(false)),
                    hold: Arc::new(AtomicBool::new(false)),
                    queued: Arc::new(Mutex::new(Vec::new())),
                };
                let _ = ctx.provide(
                    SESSION_PORT,
                    SessionRef::new(Arc::new(port) as Arc<dyn SessionPort>),
                )?;
                Ok(None)
            },
        )
    })
}

async fn harness_root() -> Context {
    harness_root_with(None).await
}

/// 同 [`harness_root`]；给了 `sampler` 就用它当模型，不用 echo 假模型。
async fn harness_root_with(sampler: Option<Arc<dyn Sampler>>) -> Context {
    harness_root_tools(sampler, false).await
}

/// 同 [`harness_root_with`]；`workspace` 时工具表是真的工作区工具（`search_replace` 真改文件）。
async fn harness_root_tools(sampler: Option<Arc<dyn Sampler>>, workspace: bool) -> Context {
    harness_root_tools_hold(sampler, workspace, Arc::new(AtomicBool::new(false))).await
}

/// 同 [`harness_root_tools`]；`hold` 按住这一轮不结束（测排队 / 插话）。
async fn harness_root_tools_hold(
    sampler: Option<Arc<dyn Sampler>>,
    workspace: bool,
    hold: Arc<AtomicBool>,
) -> Context {
    isolated_home();
    let root = Context::new();
    match sampler {
        Some(sampler) if workspace => {
            dock_spine::install_core(&root).await.unwrap();
            root.plugin(dock_spine::workspace_tools(), ())
                .unwrap()
                .wait()
                .await
                .unwrap();
            root.provide(LLM, Llm::from_sampler(root.clone(), sampler))
                .unwrap();
        }
        Some(sampler) => {
            install_without_llm(&root).await.unwrap();
            root.provide(LLM, Llm::from_sampler(root.clone(), sampler))
                .unwrap();
        }
        None => install_fakes(&root).await.unwrap(),
    }
    root.plugin(settings(), ()).unwrap().wait().await.unwrap();
    root.plugin(turn(), ()).unwrap().wait().await.unwrap();
    root.plugin(permissions(), ())
        .unwrap()
        .wait()
        .await
        .unwrap();
    root.plugin(tool_ask_user(), ())
        .unwrap()
        .wait()
        .await
        .unwrap();
    root.plugin(tool_goal(), ()).unwrap().wait().await.unwrap();
    root.plugin(slash(), ()).unwrap().wait().await.unwrap();
    // 人用的斜杠命令，和 `install_app` 一样各功能一颗。
    for command in [
        dock_spine::session_commands(),
        dock_spine::settings_commands(),
        dock_spine::goal_command(),
        dock_spine::loop_command(),
        dock_spine::compact_command(),
        dock_spine::workflow_command(),
    ] {
        root.plugin(command, ()).unwrap().wait().await.unwrap();
    }
    root.plugin(mcp_client(), ()).unwrap().wait().await.unwrap();
    root.plugin(agent_loop(), ()).unwrap().wait().await.unwrap();
    // 系统提示（人设、协作段）、规约、循环守卫……是自带策略插件给的，和 `install_app` 一样装上。
    dock_spine::install_policies(&root).await.unwrap();
    // 但不要自带的工作区策略：测试进程的 cwd 在 Dock 仓库里，它会给能写的子代理在这个仓库
    // 建隔离工作树和分支（真跑出来过）。这里的用例本来就不测隔离（隔离在 spine 里测）。
    root.require::<dock_spine::DynamicRunner>(dock_spine::DYNAMIC_CORDIS_RUNNER)
        .unwrap()
        .set_disk_enabled_at(&dock_spine::bundled_root().join("workspace"), false)
        .await
        .unwrap();
    let port = TestSession {
        ctx: root.clone(),
        working: Arc::new(AtomicBool::new(false)),
        hold,
        queued: Arc::new(Mutex::new(Vec::new())),
    };
    root.provide(
        SESSION_PORT,
        SessionRef::new(Arc::new(port) as Arc<dyn SessionPort>),
    )
    .unwrap();
    root
}

impl Harness {
    async fn boot() -> Self {
        Self::boot_on(harness_root().await).await
    }

    /// 带分页服务：网关能按线程开页（`thread/open` / `thread/start {cwd}`）。
    async fn boot_with_pages() -> Self {
        let root = harness_root().await;
        root.plugin(agent_presets(), ())
            .unwrap()
            .wait()
            .await
            .unwrap();
        root.plugin(
            dock_spine::tabs(),
            dock_spine::TabsConfig::headless(test_page_mount()),
        )
        .unwrap()
        .wait()
        .await
        .unwrap();
        Self::boot_on(root).await
    }

    async fn boot_on(root: Context) -> Self {
        Self::boot_with(root, gateway_bind("127.0.0.1:0")).await
    }

    /// 远程模式（`dock serve --remote`）的网关。
    async fn boot_remote() -> Self {
        Self::boot_with(harness_root().await, gateway_remote("127.0.0.1:0")).await
    }

    async fn boot_with(root: Context, gateway: cordis::Plugin) -> Self {
        root.plugin(gateway, ()).unwrap().wait().await.unwrap();
        // 功能插件（vcs、定时任务……）和 `dock-cli` 一样挂在网关后面。
        for feature in dock_gateway::features() {
            root.plugin(feature, ()).unwrap().wait().await.unwrap();
        }
        let addr = root
            .require::<dock_spine::GatewayRef>(GATEWAY)
            .unwrap()
            .local_addr();
        assert!(root
            .require::<dock_spine::GatewayRef>(GATEWAY)
            .unwrap()
            .is_listening());
        let http = http_client();
        let harness = Self {
            ctx: root,
            addr,
            http,
        };
        harness.wait_ready().await;
        harness
    }

    fn base(&self) -> String {
        format!("http://{}", self.addr)
    }

    async fn wait_ready(&self) {
        for _ in 0..80 {
            if self
                .http
                .get(format!("{}/nope", self.base()))
                .header("Origin", PAGE_ORIGIN)
                .send()
                .await
                .is_ok()
            {
                return;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        panic!("gateway did not start on {}", self.addr);
    }

    async fn post(&self, path: &str, body: Value) -> reqwest::Response {
        self.http
            .post(format!("{}{path}", self.base()))
            .header("Origin", PAGE_ORIGIN)
            .json(&body)
            .send()
            .await
            .unwrap()
    }

    async fn get(&self, path: &str) -> reqwest::Response {
        self.http
            .get(format!("{}{path}", self.base()))
            .header("Origin", PAGE_ORIGIN)
            .send()
            .await
            .unwrap()
    }

    fn gateway(&self) -> dock_spine::GatewayRef {
        (*self.ctx.require::<dock_spine::GatewayRef>(GATEWAY).unwrap()).clone()
    }

    async fn pair_ticket(&self) -> String {
        let created = self
            .post("/v1/pairing/requests", json!({ "application": APP }))
            .await;
        assert_eq!(created.status(), 200);
        let body: Value = created.json().await.unwrap();
        let id = body["pairingRequestId"].as_str().unwrap().to_string();
        self.gateway().pairing_confirm(&id).unwrap();
        let polled = self.get(&format!("/v1/pairing/requests/{id}")).await;
        let poll: Value = polled.json().await.unwrap();
        assert_eq!(poll["status"], "approved");
        assert!(poll.get("ticket").is_none() || poll["ticket"].is_null());
        let exchanged = self
            .post("/v1/pairing/exchanges", json!({ "pairingRequestId": id }))
            .await;
        assert_eq!(exchanged.status(), 200);
        let body: Value = exchanged.json().await.unwrap();
        body["ticket"].as_str().unwrap().to_string()
    }
}

struct Rpc {
    write: futures_util::stream::SplitSink<
        tokio_tungstenite::WebSocketStream<
            tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
        >,
        Message,
    >,
    read: futures_util::stream::SplitStream<
        tokio_tungstenite::WebSocketStream<
            tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
        >,
    >,
    next_id: i64,
}

impl Rpc {
    async fn connect(addr: SocketAddr, ticket: &str) -> Self {
        let (mut rpc, auth) = Self::connect_as(addr, ticket, PAGE_ORIGIN).await;
        assert_eq!(auth["result"]["ok"], true);
        rpc.next_id = 2;
        rpc
    }

    /// 以 `origin` 握手并用 `ticket` 鉴权，回鉴权那一帧（不断言成败）。
    async fn connect_as(addr: SocketAddr, ticket: &str, origin: &str) -> (Self, Value) {
        let mut rpc = Self::open(addr, origin).await;
        let auth = rpc
            .call("connection/authenticate", json!({ "ticket": ticket }))
            .await;
        (rpc, auth)
    }

    /// 只握手、不鉴权。
    async fn open(addr: SocketAddr, origin: &str) -> Self {
        let url = format!("ws://{addr}/api/ws");
        let mut req = url.into_client_request().unwrap();
        req.headers_mut()
            .insert(ORIGIN_HEADER, origin.parse().unwrap());
        let (ws, _) = tokio_tungstenite::connect_async(req).await.unwrap();
        let (write, read) = ws.split();
        Self {
            write,
            read,
            next_id: 1,
        }
    }

    /// 等服务端关连接，回关闭码（没带关闭帧就断了回 `None`）。
    async fn wait_closed(&mut self, deadline: Duration) -> Option<u16> {
        let start = tokio::time::Instant::now();
        loop {
            let left = deadline.saturating_sub(start.elapsed());
            let msg = tokio::time::timeout(left, self.read.next())
                .await
                .expect("server did not close the connection in time");
            match msg {
                Some(Ok(Message::Close(frame))) => return frame.map(|f| u16::from(f.code)),
                Some(Ok(_)) => continue,
                Some(Err(_)) | None => return None,
            }
        }
    }

    async fn call(&mut self, method: &str, params: Value) -> Value {
        let id = self.next_id;
        self.next_id += 1;
        self.write
            .send(Message::Text(
                json!({ "id": id, "method": method, "params": params })
                    .to_string()
                    .into(),
            ))
            .await
            .unwrap();
        loop {
            let msg = tokio::time::timeout(Duration::from_secs(5), self.read.next())
                .await
                .expect("ws timeout")
                .expect("ws closed")
                .unwrap();
            let text = msg.into_text().expect("text frame");
            let value: Value = serde_json::from_str(&text).unwrap();
            if value.get("id") == Some(&json!(id)) {
                return value;
            }
        }
    }

    /// 只发不等，回请求 id（连发几个请求测并发用）。
    async fn send(&mut self, method: &str, params: Value) -> i64 {
        let id = self.next_id;
        self.next_id += 1;
        self.write
            .send(Message::Text(
                json!({ "id": id, "method": method, "params": params })
                    .to_string()
                    .into(),
            ))
            .await
            .unwrap();
        id
    }

    /// 收齐 `ids` 的回包；顺手收下其间的推送。
    async fn collect(
        &mut self,
        ids: &[i64],
        deadline: Duration,
    ) -> (HashMap<i64, Value>, Vec<Value>) {
        let start = tokio::time::Instant::now();
        let mut replies = HashMap::new();
        let mut notes = Vec::new();
        while replies.len() < ids.len() {
            let left = deadline.saturating_sub(start.elapsed());
            let msg = tokio::time::timeout(left, self.read.next())
                .await
                .unwrap_or_else(|_| panic!("timed out; got {replies:?}"))
                .expect("ws closed")
                .unwrap();
            let value: Value = serde_json::from_str(&msg.into_text().unwrap()).unwrap();
            match value.get("id").and_then(Value::as_i64) {
                Some(id) if ids.contains(&id) => {
                    replies.insert(id, value);
                }
                _ => notes.push(value),
            }
        }
        (replies, notes)
    }

    async fn wait_notification(&mut self, method: &str, deadline: Duration) -> Value {
        let start = tokio::time::Instant::now();
        loop {
            let left = deadline.saturating_sub(start.elapsed());
            let msg = tokio::time::timeout(left, self.read.next())
                .await
                .unwrap_or_else(|_| panic!("timed out waiting for {method}"))
                .expect("ws closed")
                .unwrap();
            let text = msg.into_text().expect("text frame");
            let value: Value = serde_json::from_str(&text).unwrap();
            if value.get("method").and_then(Value::as_str) == Some(method) {
                return value;
            }
        }
    }
}

#[tokio::test]
async fn handshake_initialize_is_dock1() {
    let h = Harness::boot().await;
    let ticket = h.pair_ticket().await;
    let mut rpc = Rpc::connect(h.addr, &ticket).await;
    let init = rpc.call("initialize", json!({})).await;
    assert_eq!(init["result"]["protocolVersion"], PROTOCOL_VERSION);
    assert_eq!(init["result"]["capabilities"]["turns"], true);
    assert_eq!(init["result"]["capabilities"]["permissions"], true);
    assert_eq!(init["result"]["capabilities"]["transcriptEvents"], true);
    assert_eq!(init["result"]["capabilities"]["threadSubscriptions"], true);
    assert_eq!(init["result"]["capabilities"]["threads"], true);
    assert_eq!(init["result"]["capabilities"]["hostTools"], false);
    assert_eq!(init["result"]["capabilities"]["imageInputs"], true);
    assert_eq!(init["result"]["capabilities"]["slash"], true);
    assert_eq!(init["result"]["capabilities"]["browserHardReload"], true);
    assert_eq!(init["result"]["capabilities"]["smartApproval"], true);
    assert_eq!(
        init["result"]["connection"]["companion"]["status"],
        "listening"
    );
    let companion = init["result"]["connection"]["companion"]["address"]
        .as_str()
        .unwrap();
    assert!(companion.starts_with("[::1]:"), "{companion}");
    let workspaces = rpc.call("workspace/list", json!({})).await;
    assert_eq!(workspaces["result"]["defaultWorkspaceId"], "default");
}

/// 审批档位多了「智能授权」（`smart`）：设得上、读得回；不认识的档位报错。
#[tokio::test]
async fn approval_has_a_smart_step() {
    let h = Harness::boot().await;
    let ticket = h.pair_ticket().await;
    let mut rpc = Rpc::connect(h.addr, &ticket).await;
    let _ = rpc.call("initialize", json!({})).await;
    let set = rpc
        .call(
            "thread/approval/set",
            json!({ "threadId": "live", "mode": "smart" }),
        )
        .await;
    assert_eq!(set["result"]["approval"]["mode"], "smart", "{set}");
    let env = rpc
        .call("thread/environment/get", json!({ "threadId": "live" }))
        .await;
    assert_eq!(env["result"]["approval"]["mode"], "smart", "{env}");
    assert_eq!(
        env["result"]["approval"]["options"],
        json!(["ask", "smart", "auto"]),
        "{env}"
    );
    let bad = rpc
        .call(
            "thread/approval/set",
            json!({ "threadId": "live", "mode": "sometimes" }),
        )
        .await;
    assert!(bad["error"].is_object(), "{bad}");
}

/// 等着送达的插话列在 `turn/queue/list` 里（`kind: "steer"`，排在排队的前面），
/// 送达前能用 `turn/queue/remove` 撤回。
#[tokio::test]
async fn pending_steers_are_listed_and_removable() {
    let h = Harness::boot().await;
    let ticket = h.pair_ticket().await;
    let mut rpc = Rpc::connect(h.addr, &ticket).await;
    let _ = rpc.call("initialize", json!({})).await;
    let sessions = h.ctx.require::<Sessions>(SESSIONS).unwrap();
    let id = sessions.push_steer("改做 B".into(), Vec::new());

    let queue = rpc
        .call("turn/queue/list", json!({ "threadId": "live" }))
        .await;
    let items = queue["result"]["items"].as_array().unwrap().clone();
    assert_eq!(items.len(), 1, "{queue}");
    assert_eq!(items[0]["id"], json!(id));
    assert_eq!(items[0]["kind"], "steer");
    assert_eq!(items[0]["message"], "改做 B");

    let removed = rpc
        .call(
            "turn/queue/remove",
            json!({ "threadId": "live", "queueId": id }),
        )
        .await;
    assert_eq!(removed["result"]["removed"], true, "{removed}");
    assert!(!sessions.has_steers(), "撤回后收件箱要空");

    // 没有这条排队的消息：改插话回 false，不报错。
    let steered = rpc
        .call(
            "turn/queue/steer",
            json!({ "threadId": "live", "queueId": "prompt-x" }),
        )
        .await;
    assert_eq!(steered["result"]["steered"], false, "{steered}");
}

#[tokio::test]
async fn pairing_deny_poll_has_no_ticket() {
    let h = Harness::boot().await;
    let created = h
        .post("/v1/pairing/requests", json!({ "application": APP }))
        .await;
    let body: Value = created.json().await.unwrap();
    let id = body["pairingRequestId"].as_str().unwrap();
    h.gateway().pairing_deny(id).unwrap();
    let poll: Value = h
        .get(&format!("/v1/pairing/requests/{id}"))
        .await
        .json()
        .await
        .unwrap();
    assert_eq!(poll["status"], "denied");
    assert!(poll.get("ticket").is_none() || poll["ticket"].is_null());
    let exchange = h
        .post("/v1/pairing/exchanges", json!({ "pairingRequestId": id }))
        .await;
    assert_eq!(exchange.status(), 403);
}

#[tokio::test]
async fn pairing_revoke_drops_binding() {
    let h = Harness::boot().await;
    let ticket = h.pair_ticket().await;
    assert!(!ticket.is_empty());
    let again = h
        .post("/v1/connection/tickets", json!({ "application": APP }))
        .await;
    assert_eq!(again.status(), 200);
    h.gateway().pairing_revoke(PAGE_ORIGIN).unwrap();
    let denied = h
        .post("/v1/connection/tickets", json!({ "application": APP }))
        .await;
    assert_eq!(denied.status(), 403);
}

#[tokio::test]
async fn pairing_requires_origin() {
    let h = Harness::boot().await;
    let res = h
        .http
        .post(format!("{}/v1/pairing/requests", h.base()))
        .json(&json!({ "application": APP }))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 400);
    let body: Value = res.json().await.unwrap();
    assert_eq!(body["error"]["code"], "origin_required");
}

#[tokio::test]
async fn websocket_without_origin_cannot_authenticate() {
    let h = Harness::boot().await;
    let ticket = h.pair_ticket().await;
    let url = format!("ws://{}/api/ws", h.addr);
    let (ws, _) = tokio_tungstenite::connect_async(url).await.unwrap();
    let (mut write, mut read) = ws.split();
    write
        .send(Message::Text(
            json!({
                "id": 1,
                "method": "connection/authenticate",
                "params": { "ticket": ticket }
            })
            .to_string()
            .into(),
        ))
        .await
        .unwrap();
    let msg = tokio::time::timeout(Duration::from_secs(3), read.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let value: Value = serde_json::from_str(&msg.into_text().unwrap()).unwrap();
    assert_eq!(value["error"]["details"]["code"], "origin_required");
}

#[tokio::test]
async fn turn_start_projects_echo() {
    let h = Harness::boot().await;
    let ticket = h.pair_ticket().await;
    let mut rpc = Rpc::connect(h.addr, &ticket).await;
    let _ = rpc.call("initialize", json!({})).await;
    let sub = rpc
        .call("thread/subscribe", json!({ "threadId": "live" }))
        .await;
    assert_eq!(sub["result"]["ok"], true);
    let started = rpc.call("turn/start", json!({ "message": "hello" })).await;
    assert!(started.get("error").is_none(), "{started}");
    let user = rpc
        .wait_notification("item/user_message", Duration::from_secs(5))
        .await;
    assert!(user["params"]["content"]
        .as_str()
        .unwrap()
        .contains("hello"));
    let mut saw_echo = false;
    for _ in 0..50 {
        let msg = tokio::time::timeout(Duration::from_millis(100), rpc.read.next()).await;
        let Ok(Some(Ok(frame))) = msg else {
            continue;
        };
        let Ok(text) = frame.into_text() else {
            continue;
        };
        if text.contains("echoed: hello") {
            saw_echo = true;
            break;
        }
    }
    assert!(saw_echo, "expected projected echo text");
}

/// `turn/start` 回的 `turnId` 就是这一轮投影里的 turnId：客户端按它把截图预览、图片
/// 对到消息上。以前按 seq 猜（`t{latest_seq+1}`），投影按轮次数（`t1`、`t2`…），第二轮起就对不上，
/// 预览会挂到别的消息上。
#[tokio::test]
async fn turn_start_returns_the_projected_turn_id() {
    let h = Harness::boot().await;
    let ticket = h.pair_ticket().await;
    let mut rpc = Rpc::connect(h.addr, &ticket).await;
    let _ = rpc.call("initialize", json!({})).await;
    let _ = rpc
        .call("thread/subscribe", json!({ "threadId": "live" }))
        .await;
    for message in ["first", "second"] {
        let started = rpc.call("turn/start", json!({ "message": message })).await;
        let returned = started["result"]["turnId"].as_str().unwrap().to_string();
        let user = rpc
            .wait_notification("item/user_message", Duration::from_secs(5))
            .await;
        assert_eq!(
            user["params"]["turnId"], returned,
            "{message}: turn/start 回 {returned}，投影是 {}",
            user["params"]["turnId"]
        );
        rpc.wait_notification("turn/completed", Duration::from_secs(5))
            .await;
    }
}

/// 一条比摘要长的用户消息：压缩后的模型历史只有首末用户消息 + 摘要，历史本身
/// 必须大到足以被摘要取代，否则 `Compact` 的收紧检查会拒绝这次压缩。
fn long_prompt(prefix: &str) -> String {
    format!("{prefix} {}", "context filler. ".repeat(400))
}

struct EchoLastUser;

impl Sampler for EchoLastUser {
    fn sample<'a>(
        &'a self,
        request: PromptRequest,
        mut on_delta: Box<dyn FnMut(StreamDelta) + Send + 'a>,
    ) -> BoxFuture<'a, LlmOutput> {
        let text = request
            .history
            .iter()
            .rev()
            .find_map(|e| match e {
                LogEvent::User(t) => Some(t.text.clone()),
                _ => None,
            })
            .unwrap_or_default();
        Box::pin(async move {
            on_delta(StreamDelta::Text(text.clone()));
            LlmOutput {
                text,
                ..LlmOutput::default()
            }
        })
    }
}

/// 压缩那几秒客户端要看得到进展：`context/compacted` 推运行中与完成（带前后
/// 占用），完成标记是 `item/compaction` 而不是一条助手消息；中途接入的客户端从
/// `context.lastCompaction` 拿状态。
#[tokio::test]
async fn compaction_progress_reaches_subscribers() {
    // echo 假模型总是调工具，摘要永远不成；换一个把最后一条用户消息原样
    // 写回来的——压缩时那就是摘要提示词，够长、不调工具。
    let root = harness_root_with(Some(Arc::new(EchoLastUser))).await;
    root.plugin(compact(), ()).unwrap().wait().await.unwrap();
    let h = Harness::boot_on(root).await;
    let ticket = h.pair_ticket().await;
    let mut rpc = Rpc::connect(h.addr, &ticket).await;
    let _ = rpc.call("initialize", json!({})).await;
    let _ = rpc
        .call("thread/subscribe", json!({ "threadId": "live" }))
        .await;
    // 历史要大于摘要：`EchoLastUser` 回显的就是摘要提示词（约 400 token），
    // 历史太小时压缩会被「摘要不比原文小」的收紧检查拒绝，见
    // `dock_spine::Compact`。
    let _ = rpc
        .call("turn/start", json!({ "message": long_prompt("hello") }))
        .await;
    rpc.wait_notification("turn/completed", Duration::from_secs(5))
        .await;

    let asked = rpc
        .send("thread/context/compact", json!({ "threadId": "live" }))
        .await;
    let (_, mut notes) = rpc.collect(&[asked], Duration::from_secs(5)).await;
    let start = tokio::time::Instant::now();
    // 完成标记（`item/compaction`）先到，带前后占用的完成推送随后。
    while !notes
        .iter()
        .any(|n| n["method"] == "context/compacted" && n["params"]["status"] != "running")
    {
        let left = Duration::from_secs(5).saturating_sub(start.elapsed());
        let msg = tokio::time::timeout(left, rpc.read.next())
            .await
            .unwrap_or_else(|_| panic!("等压缩结束超时：{notes:#?}"))
            .unwrap()
            .unwrap();
        notes.push(serde_json::from_str(&msg.into_text().unwrap()).unwrap());
    }
    let progress: Vec<&Value> = notes
        .iter()
        .filter(|n| n["method"] == "context/compacted")
        .map(|n| &n["params"])
        .collect();
    assert_eq!(
        progress.first().map(|p| &p["status"]),
        Some(&json!("running"))
    );
    assert_eq!(progress[0]["trigger"], "manual");
    let done = progress
        .iter()
        .find(|p| p["status"] == "completed")
        .unwrap_or_else(|| panic!("要推完成：{progress:?}"));
    assert!(done["afterTokens"].as_u64().is_some(), "{done}");
    assert!(notes.iter().any(|n| n["method"] == "item/compaction"));
    assert!(
        !notes.iter().any(|n| n["method"] == "item/message_delta"
            && n["params"]["delta"] == dock_spine::COMPACT_NOTICE),
        "压缩通知不该再是一条助手消息"
    );

    let env = rpc
        .call("thread/environment/get", json!({ "threadId": "live" }))
        .await;
    let last = &env["result"]["context"]["lastCompaction"];
    assert_eq!(last["status"], "completed", "{env}");
    assert_eq!(last["trigger"], "manual");
}

#[tokio::test]
async fn permission_dual_resolve_first_wins() {
    let h = Harness::boot().await;
    let ticket = h.pair_ticket().await;
    let mut rpc = Rpc::connect(h.addr, &ticket).await;
    let _ = rpc.call("initialize", json!({})).await;
    let perms = h.ctx.require::<Permissions>(PERMISSIONS).unwrap();
    let waiter = {
        let perms = perms.clone();
        tokio::spawn(async move { perms.request("bash", "run ls").await })
    };
    for _ in 0..50 {
        if perms.front().is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(perms.front().is_some());
    let resolved = rpc
        .call(
            "permission/resolve",
            json!({ "decision": "approve", "always": false }),
        )
        .await;
    assert_eq!(resolved["result"]["ok"], true);
    let allowed = tokio::time::timeout(Duration::from_secs(2), waiter)
        .await
        .unwrap()
        .unwrap();
    assert!(allowed);
    let empty = rpc
        .call("permission/resolve", json!({ "decision": "deny" }))
        .await;
    assert_eq!(empty["error"]["details"]["code"], "empty_queue");
    assert!(!perms.resolve(PermissionOptionKind::AllowOnce));
}

/// `live` 页没改过名时的标题和落盘会话同一套规则：不带 Markdown 记号、只取第一行。
#[tokio::test]
async fn live_thread_title_drops_markdown_markers() {
    let h = Harness::boot().await;
    let ticket = h.pair_ticket().await;
    let mut rpc = Rpc::connect(h.addr, &ticket).await;
    let _ = rpc.call("initialize", json!({})).await;
    let sessions = h.ctx.require::<Sessions>(SESSIONS).unwrap();
    sessions.append(LogEvent::User("## 会话历史改成懒加载\n\n正文第二行".into()));
    let listed = rpc.call("thread/list", json!({})).await;
    let live = &listed["result"]["threads"][0];
    assert_eq!(live["id"], "live", "{listed}");
    assert_eq!(live["title"], "会话历史改成懒加载");
}

#[tokio::test]
async fn thread_archive_rename_delete_use_sessions() {
    let h = Harness::boot().await;
    let ticket = h.pair_ticket().await;
    let mut rpc = Rpc::connect(h.addr, &ticket).await;
    let _ = rpc.call("initialize", json!({})).await;
    let sessions = h.ctx.require::<Sessions>(SESSIONS).unwrap();
    sessions.append(LogEvent::User("hello archive".into()));
    let archived = rpc
        .call("thread/archive", json!({ "threadId": "live" }))
        .await;
    assert!(archived.get("error").is_none(), "{archived}");
    let id = archived["result"]["thread"]["id"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(id.starts_with('s'));
    assert_eq!(archived["result"]["thread"]["title"], "hello archive");
    let renamed = rpc
        .call(
            "thread/rename",
            json!({ "threadId": id, "title": "renamed" }),
        )
        .await;
    assert_eq!(renamed["result"]["thread"]["title"], "renamed");
    let live_rename = rpc
        .call(
            "thread/rename",
            json!({ "threadId": "live", "title": "new chat" }),
        )
        .await;
    assert_eq!(live_rename["result"]["thread"]["title"], "new chat");
    let deleted = rpc
        .call(
            "thread/delete",
            json!({ "threadId": id, "confirmation": id }),
        )
        .await;
    assert_eq!(deleted["result"]["ok"], true);
    assert!(sessions.archived().is_empty());
}

#[tokio::test]
async fn reasoning_and_goal_project_dock_services() {
    let h = Harness::boot().await;
    let ticket = h.pair_ticket().await;
    let mut rpc = Rpc::connect(h.addr, &ticket).await;
    let _ = rpc.call("initialize", json!({})).await;
    let reasoning = rpc
        .call(
            "thread/reasoning/set",
            json!({ "threadId": "live", "effort": "high" }),
        )
        .await;
    assert_eq!(reasoning["result"]["reasoning"]["effort"], "high");
    // 档位跟着当前模型走：目录里没有这个模型 = 通用档位（含 xhigh）+「关」。
    // 以前写死 none/low/medium/high，GUI 里每个模型的菜单都一样。
    assert_eq!(
        reasoning["result"]["reasoning"]["options"],
        json!(["none", "low", "medium", "high", "xhigh"]),
        "{reasoning}"
    );
    let settings = h.ctx.require::<AppSettings>(SETTINGS).unwrap();
    assert_eq!(settings.effort(), "high");
    assert!(settings.thinking());
    // 选过一档还能回到默认：空字符串 = 模型自己的默认（这里没配，所以不发）。关掉思考之后也回得去。
    assert_eq!(reasoning["result"]["reasoning"]["default"], "");
    for effort in ["none", ""] {
        let set = rpc
            .call(
                "thread/reasoning/set",
                json!({ "threadId": "live", "effort": effort }),
            )
            .await;
        assert_eq!(set["result"]["reasoning"]["effort"], effort, "{set}");
    }
    assert_eq!(settings.effort(), "");
    assert!(settings.thinking(), "回到默认要把思考也打开");
    let started = rpc
        .call(
            "thread/goal/set",
            json!({ "threadId": "live", "content": "ship the gateway" }),
        )
        .await;
    assert_eq!(started["result"]["goal"]["status"], "active");
    assert_eq!(started["result"]["goal"]["summary"], "ship the gateway");
    let paused = rpc
        .call("thread/goal/pause", json!({ "threadId": "live" }))
        .await;
    assert_eq!(paused["result"]["goal"]["status"], "paused");
    assert!(h.ctx.require::<Goal>(GOAL).unwrap().paused());
    let resumed = rpc
        .call("thread/goal/resume", json!({ "threadId": "live" }))
        .await;
    assert_eq!(resumed["result"]["goal"]["status"], "active", "{resumed}");
    let again = rpc
        .call("thread/goal/resume", json!({ "threadId": "live" }))
        .await;
    assert_eq!(
        again["error"]["details"]["code"], "not_found",
        "没暂停的目标没什么可继续：{again}"
    );
    let cleared = rpc
        .call("thread/goal/clear", json!({ "threadId": "live" }))
        .await;
    assert_eq!(cleared["result"]["goal"]["status"], "none");
}

/// 模型报完成后目标不是「没有」：客户端要显示「已完成 · 用时」，所以投影成 `completed`
/// 并带上实际跑的时长；清掉之后才回到 `none`。
#[tokio::test]
async fn goal_completion_projects_completed_with_elapsed_time() {
    let h = Harness::boot().await;
    let ticket = h.pair_ticket().await;
    let mut rpc = Rpc::connect(h.addr, &ticket).await;
    let _ = rpc.call("initialize", json!({})).await;
    let started = rpc
        .call(
            "thread/goal/set",
            json!({ "threadId": "live", "content": "ship the gateway" }),
        )
        .await;
    assert_eq!(started["result"]["goal"]["status"], "active");
    assert!(started["result"]["goal"]["elapsedMs"].is_u64(), "{started}");
    assert_eq!(started["result"]["goal"]["requests"], 0, "{started}");
    assert!(started["result"]["goal"]["budget"].is_null(), "{started}");
    assert!(h
        .ctx
        .require::<Goal>(GOAL)
        .unwrap()
        .set_budget(Some(dock_spine::GoalBudget::Requests(300))));
    let env = rpc
        .call("thread/environment/get", json!({ "threadId": "live" }))
        .await;
    assert_eq!(
        env["result"]["goal"]["budget"],
        json!({ "requests": 300 }),
        "{env}"
    );
    let tools = h.ctx.require::<Tools>(TOOLS).unwrap();
    let done = tools
        .execute(ToolCall {
            id: "g1".into(),
            name: "update_goal".into(),
            arguments: r#"{"completed":true,"message":"shipped"}"#.into(),
        })
        .await;
    assert!(!done.is_error, "{}", done.content);
    let env = rpc
        .call("thread/environment/get", json!({ "threadId": "live" }))
        .await;
    let goal = &env["result"]["goal"];
    assert_eq!(goal["status"], "completed", "{env}");
    assert_eq!(goal["summary"], "ship the gateway");
    assert_eq!(goal["progressSummary"], "shipped");
    let cleared = rpc
        .call("thread/goal/clear", json!({ "threadId": "live" }))
        .await;
    assert_eq!(cleared["result"]["goal"]["status"], "none");
}

/// 打字时的预热：开着的页回 `{}`，没开的不为它打开。
#[tokio::test]
async fn model_prewarm_answers_for_open_threads_only() {
    let h = Harness::boot().await;
    let ticket = h.pair_ticket().await;
    let mut rpc = Rpc::connect(h.addr, &ticket).await;
    let init = rpc.call("initialize", json!({})).await;
    assert_eq!(init["result"]["capabilities"]["modelPrewarm"], true);
    let params = json!({ "threadId": "live" });
    let ok = rpc.call("thread/model/prewarm", params).await;
    assert_eq!(ok["result"], json!({}), "{ok}");
    let params = json!({ "threadId": "no-such-thread" });
    let closed = rpc.call("thread/model/prewarm", params).await;
    assert!(closed.get("error").is_some(), "{closed}");
}

/// `thread/context/get` 的各片互不重叠、加起来正好是整个窗口；每片带明细。
#[tokio::test]
async fn context_breakdown_slices_cover_the_window() {
    let h = Harness::boot().await;
    let ticket = h.pair_ticket().await;
    let mut rpc = Rpc::connect(h.addr, &ticket).await;
    let _ = rpc.call("initialize", json!({})).await;
    let _ = rpc
        .call(
            "turn/start",
            json!({ "threadId": "live", "message": "hello" }),
        )
        .await;
    let r = rpc
        .call("thread/context/get", json!({ "threadId": "live" }))
        .await;
    let c = &r["result"];
    assert!(r.get("error").is_none(), "{r}");
    let total = c["maxContextTokens"].as_u64().unwrap();
    let used = c["usedTokens"].as_u64().unwrap();
    assert!(total > 0, "{c}");
    let slices = c["slices"].as_array().unwrap();
    let ids: Vec<&str> = slices.iter().map(|s| s["id"].as_str().unwrap()).collect();
    for id in ["system", "tools", "messages", "free"] {
        assert!(ids.contains(&id), "缺 {id}：{ids:?}");
    }
    let sum: u64 = slices.iter().map(|s| s["tokens"].as_u64().unwrap()).sum();
    assert_eq!(sum, used.max(total), "各片应当加起来是整个窗口：{c}");
    let used_sum: u64 = slices
        .iter()
        .filter(|s| s["group"] != "free")
        .map(|s| s["tokens"].as_u64().unwrap())
        .sum();
    assert_eq!(used_sum, used, "{c}");
    let system = slices.iter().find(|s| s["id"] == "system").unwrap();
    assert!(
        !system["detail"].as_array().unwrap().is_empty(),
        "系统提示要有分段明细：{system}"
    );
    assert!(c["onDemand"].is_array());
    let caps = rpc.call("initialize", json!({})).await;
    assert_eq!(
        caps["result"]["capabilities"]["contextBreakdown"], true,
        "{caps}"
    );
}

/// #176：有锚点时 `usedTokens` 是上游真账，分项是估算。估算偏高时分项要缩进
/// 已用里——工具定义不能被「已用 − 系统 − 消息」减成 0，各片仍然正好铺满窗口。
#[tokio::test]
async fn context_breakdown_fits_estimates_inside_the_upstream_total() {
    let h = Harness::boot().await;
    let ticket = h.pair_ticket().await;
    let mut rpc = Rpc::connect(h.addr, &ticket).await;
    let _ = rpc.call("initialize", json!({})).await;
    let sessions = h.ctx.require::<Sessions>(SESSIONS).unwrap();
    sessions.append(LogEvent::User("写一页".into()));
    sessions.append(LogEvent::ToolExecute {
        id: "c1".into(),
        name: "read_file".into(),
        arguments: "{}".into(),
        content: "中".repeat(30_000),
        images: Vec::new(),
        is_error: false,
    });
    // 上游报的远小于估算（中文按字估 1 token 偏高）。
    sessions.begin_llm();
    sessions.apply_llm_delta(&StreamDelta::Usage {
        tokens: dock_base::usage::TokenUsage {
            prompt_tokens: 12_000,
            completion_tokens: 100,
            ..Default::default()
        },
        official: true,
        model: "m".into(),
        cost_usd_ticks: None,
    });
    sessions.finish_llm(&LlmOutput {
        text: "ok".into(),
        ..Default::default()
    });

    let r = rpc
        .call("thread/context/get", json!({ "threadId": "live" }))
        .await;
    let c = &r["result"];
    let used = c["usedTokens"].as_u64().unwrap();
    let total = c["maxContextTokens"].as_u64().unwrap();
    let slices = c["slices"].as_array().unwrap();
    let get = |id: &str| {
        slices
            .iter()
            .find(|s| s["id"] == id)
            .map_or(0, |s| s["tokens"].as_u64().unwrap())
    };
    assert!(get("messages") <= used, "消息不能超过已用：{c}");
    assert!(get("tools") > 0, "有工具时工具定义不能是 0：{c}");
    let sum: u64 = slices.iter().map(|s| s["tokens"].as_u64().unwrap()).sum();
    assert_eq!(sum, used.max(total), "{c}");
}

#[tokio::test]
async fn turn_intent_starts_a_goal() {
    let h = Harness::boot().await;
    let ticket = h.pair_ticket().await;
    let mut rpc = Rpc::connect(h.addr, &ticket).await;
    let _ = rpc.call("initialize", json!({})).await;
    let _ = rpc
        .call("thread/subscribe", json!({ "threadId": "live" }))
        .await;
    let started = rpc
        .call(
            "turn/start",
            json!({
                "message": "finish pairing",
                "intent": { "goal": { "operation": "start", "objective": "finish pairing" } }
            }),
        )
        .await;
    assert!(started.get("error").is_none(), "{started}");
    assert_goal_running_or_idle_paused(&h, "finish pairing");
}

/// 计划模式删了：旧客户端的 `intent.mode: "plan"`（「先出方案、别动手」）要明确报错，不能
/// 静默照常开轮——那样旧客户端以为写入还被挡着，「始终允许」下就真改了东西。开轮、插话都拒，
/// 而且什么都不写进会话。
#[tokio::test]
async fn a_plan_intent_is_refused_now_that_plan_mode_is_gone() {
    let h = Harness::boot().await;
    let ticket = h.pair_ticket().await;
    let mut rpc = Rpc::connect(h.addr, &ticket).await;
    let _ = rpc.call("initialize", json!({})).await;
    for method in ["turn/start", "turn/steer"] {
        let refused = rpc
            .call(
                method,
                json!({ "message": "先出方案", "intent": { "mode": "plan" } }),
            )
            .await;
        assert_eq!(
            refused["error"]["details"]["code"], "unsupported",
            "{method}: {refused}"
        );
    }
    let sessions = h.ctx.require::<Sessions>(SESSIONS).unwrap();
    assert!(
        !sessions
            .events()
            .iter()
            .any(|e| matches!(e, LogEvent::User(t) if t.contains("先出方案"))),
        "被拒的那一轮不该进会话"
    );
}

/// 目标开起来了：要么还在跑，要么是被空转检查暂停的——提交的那一轮由 echo 假模型跑，
/// 它从不调工具，几次续跑后就会暂停，早晚看调度。别的原因暂停照样算失败。
fn assert_goal_running_or_idle_paused(h: &Harness, title: &str) {
    let goal = h.ctx.require::<Goal>(GOAL).unwrap();
    assert_eq!(goal.title(), title);
    assert!(
        goal.active() || (goal.paused() && goal.status().contains("空转")),
        "active={} paused={} status={}",
        goal.active(),
        goal.paused(),
        goal.status()
    );
}

#[tokio::test]
async fn mcp_and_model_settings_methods_are_implemented() {
    let h = Harness::boot().await;
    let ticket = h.pair_ticket().await;
    let mut rpc = Rpc::connect(h.addr, &ticket).await;
    let _ = rpc.call("initialize", json!({})).await;
    let reload = rpc.call("mcp/reload", json!({})).await;
    assert_eq!(reload["result"]["ok"], true);
    // 真重载：带这次做了什么和每台服务器的状态（以前只回一个数）。
    assert!(reload["result"]["summary"].is_string(), "{reload}");
    assert!(reload["result"]["servers"].is_array(), "{reload}");
    let listed = rpc.call("mcp/list", json!({})).await;
    assert!(listed["result"]["servers"].is_array(), "{listed}");
    let unknown = rpc
        .call("mcp/reconnect", json!({ "name": "no-such-server" }))
        .await;
    assert_eq!(
        unknown["error"]["details"]["code"], "reconnect_failed",
        "{unknown}"
    );
    let models = rpc.call("model/list", json!({})).await;
    assert!(models["result"]["models"].is_array(), "{models}");
    assert!(models["result"]["default"].is_string(), "{models}");
    assert!(
        !models.to_string().contains("api_key"),
        "不能把密钥字段带出去：{models}"
    );
    let refresh = rpc
        .call("thread/model/refresh", json!({ "threadId": "live" }))
        .await;
    assert!(refresh["result"]["model"]["id"].is_string());
}

#[tokio::test]
async fn slash_list_includes_harness_and_screenshot() {
    let h = Harness::boot().await;
    let ticket = h.pair_ticket().await;
    let mut rpc = Rpc::connect(h.addr, &ticket).await;
    let _ = rpc.call("initialize", json!({})).await;
    let slash = h.ctx.require::<Slash>(SLASH).unwrap();
    let _extra = slash
        .register(SlashEntry {
            command: "memo".into(),
            description: "便签".into(),
            kind: ExtraSlashKind::Overlay,
            text: "hello overlay".into(),
            title: "Memo".into(),
            send: false,
        })
        .unwrap();
    // 终端 UI 挂上时会把自己的命令登记成 terminal；这里照它的样子登记一条。
    let _terminal = slash
        .register_command(dock_spine::SlashCommand::terminal("cd", "切换工作目录"))
        .unwrap();
    let listed = rpc.call("slash/list", json!({})).await;
    assert!(listed.get("error").is_none(), "{listed}");
    let rows = listed["result"]["commands"].as_array().unwrap();
    let row = |name: &str| {
        rows.iter()
            .find(|c| c["name"] == name)
            .unwrap_or_else(|| panic!("missing {name} in {rows:?}"))
    };
    for host in ["new", "goal", "compact", "model", "help", "loop"] {
        assert_eq!(row(host)["surface"], "gateway", "{host}");
        assert_eq!(row(host)["kind"], "command", "{host}");
    }
    assert_eq!(row("model")["aliases"], json!(["m"]));
    assert_eq!(row("goal pause")["surface"], "gateway");
    assert_eq!(row("screenshot --region")["surface"], "embed");
    assert_eq!(row("screenshot --region")["capture"], "region");
    assert_eq!(row("memo")["kind"], "overlay");
    assert_eq!(row("cd")["surface"], "terminal");
}

#[tokio::test]
async fn slash_execute_dispatches_to_spine() {
    let h = Harness::boot().await;
    // 终端 UI 挂上时登记的那几条（这里没挂终端，照它的样子登记）：网关只回
    // 「请在 Dock 终端使用」，不改进程状态。
    let slash = h.ctx.require::<Slash>(SLASH).unwrap();
    let _terminal: Vec<_> = [
        dock_spine::SlashCommand::terminal("pair", "浏览器配对"),
        dock_spine::SlashCommand::terminal("cd", "切换工作目录").takes_args(true),
        dock_spine::SlashCommand::terminal("settings", "打开设置")
            .aliases(&["config", "prefs"])
            .takes_args(true),
    ]
    .into_iter()
    .map(|c| slash.register_command(c).unwrap())
    .collect();
    let ticket = h.pair_ticket().await;
    let mut rpc = Rpc::connect(h.addr, &ticket).await;
    let _ = rpc.call("initialize", json!({})).await;
    let _ = rpc
        .call("thread/subscribe", json!({ "threadId": "live" }))
        .await;

    let filled = rpc.call("slash/execute", json!({ "text": "/goal" })).await;
    assert_eq!(filled["result"]["kind"], "filled");
    assert!(filled["result"]["fill"].as_str().unwrap().contains("/goal"));

    let capture = rpc
        .call(
            "slash/execute",
            json!({ "text": "/screenshot --region 看这里" }),
        )
        .await;
    assert_eq!(capture["result"]["kind"], "capture");

    let passthrough = rpc
        .call("slash/execute", json!({ "text": "/not-a-real-command" }))
        .await;
    assert_eq!(passthrough["result"]["kind"], "passthrough");

    // `/protocol` 空参数列可选协议；没在 api_backends 里声明的协议不能被切进去
    // （harness 的模型不在任何目录里 = 三条通用协议都可选，所以拿一个假名字试）。
    let protocols = rpc
        .call("slash/execute", json!({ "text": "/protocol" }))
        .await;
    assert_eq!(protocols["result"]["kind"], "notice");
    assert!(
        protocols["result"]["notice"]["body"]
            .as_str()
            .unwrap()
            .contains("responses"),
        "{protocols}"
    );
    let switched = rpc
        .call("slash/execute", json!({ "text": "/protocol messages" }))
        .await;
    assert_eq!(switched["result"]["kind"], "applied");
    assert_eq!(
        h.ctx.require::<AppSettings>(SETTINGS).unwrap().backend(),
        dock_spine::ApiBackend::Messages
    );
    let rejected = rpc
        .call("slash/execute", json!({ "text": "/protocol grpc" }))
        .await;
    assert!(rejected["result"]["notice"]["body"]
        .as_str()
        .unwrap()
        .contains("未知协议"));

    let terminal = rpc.call("slash/execute", json!({ "text": "/pair" })).await;
    assert_eq!(terminal["result"]["kind"], "notice");
    assert!(terminal["result"]["notice"]["body"]
        .as_str()
        .unwrap()
        .contains("终端"));

    let cwd_before = std::env::current_dir().unwrap();
    let cd = rpc
        .call("slash/execute", json!({ "text": "/cd /tmp" }))
        .await;
    assert_eq!(cd["result"]["kind"], "notice");
    assert!(cd["result"]["notice"]["body"]
        .as_str()
        .unwrap()
        .contains("终端"));
    assert_eq!(std::env::current_dir().unwrap(), cwd_before);

    let settings_svc = h.ctx.require::<AppSettings>(SETTINGS).unwrap();
    let ts_before = settings_svc.timestamps();
    let settings_cmd = rpc
        .call("slash/execute", json!({ "text": "/settings timestamps" }))
        .await;
    assert_eq!(settings_cmd["result"]["kind"], "notice");
    assert!(settings_cmd["result"]["notice"]["body"]
        .as_str()
        .unwrap()
        .contains("终端"));
    assert_eq!(settings_svc.timestamps(), ts_before);

    let alias = rpc
        .call("slash/execute", json!({ "text": "/config timestamps" }))
        .await;
    assert_eq!(alias["result"]["kind"], "notice");
    assert!(alias["result"]["notice"]["body"]
        .as_str()
        .unwrap()
        .contains("终端"));
    assert_eq!(settings_svc.timestamps(), ts_before);

    let bad_thread = rpc
        .call("slash/execute", json!({ "text": "/new", "threadId": "s1" }))
        .await;
    assert!(
        bad_thread.get("error").is_some(),
        "archived threadId must be rejected: {bad_thread}"
    );

    let live_ok = rpc
        .call(
            "slash/execute",
            json!({ "text": "/help", "threadId": "live" }),
        )
        .await;
    assert_eq!(live_ok["result"]["kind"], "notice");

    let sessions = h.ctx.require::<Sessions>(SESSIONS).unwrap();
    sessions.append(LogEvent::User("keep me".into()));
    let fresh = rpc.call("slash/execute", json!({ "text": "/new" })).await;
    assert_eq!(fresh["result"]["kind"], "applied");
    assert!(sessions.events().is_empty());

    let goal = rpc
        .call("slash/execute", json!({ "text": "/goal ship the gateway" }))
        .await;
    assert_eq!(goal["result"]["kind"], "submitted");
    assert_goal_running_or_idle_paused(&h, "ship the gateway");
}

#[tokio::test]
async fn slash_execute_runs_extra_overlay() {
    let h = Harness::boot().await;
    let ticket = h.pair_ticket().await;
    let mut rpc = Rpc::connect(h.addr, &ticket).await;
    let _ = rpc.call("initialize", json!({})).await;
    let _extra = h
        .ctx
        .require::<Slash>(SLASH)
        .unwrap()
        .register(SlashEntry {
            command: "memo".into(),
            description: "便签".into(),
            kind: ExtraSlashKind::Overlay,
            text: "hello overlay".into(),
            title: "Memo".into(),
            send: false,
        })
        .unwrap();
    let executed = rpc.call("slash/execute", json!({ "text": "/memo" })).await;
    assert_eq!(executed["result"]["kind"], "notice");
    assert_eq!(executed["result"]["notice"]["title"], "Memo");
    assert_eq!(executed["result"]["notice"]["body"], "hello overlay");
}

#[tokio::test]
async fn companion_ipv6_serves_http() {
    let h = Harness::boot().await;
    let status = h.gateway().companion_status();
    let addr = match status {
        dock_spine::CompanionStatus::Listening(addr) => addr,
        dock_spine::CompanionStatus::Failed { addr, error } => {
            panic!("companion {addr} failed: {error}");
        }
        dock_spine::CompanionStatus::Stopped => {
            panic!("companion not listening");
        }
    };
    assert!(addr.is_ipv6(), "{addr}");
    let res = h
        .http
        .get(format!("http://{addr}/nope"))
        .header("Origin", PAGE_ORIGIN)
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 404, "expected HTTP on [::1]:{}", addr.port());
}

#[tokio::test]
async fn pairing_exchange_is_one_shot() {
    let h = Harness::boot().await;
    let created = h
        .post("/v1/pairing/requests", json!({ "application": APP }))
        .await;
    let body: Value = created.json().await.unwrap();
    let id = body["pairingRequestId"].as_str().unwrap();
    h.gateway().pairing_confirm(id).unwrap();
    let first = h
        .post("/v1/pairing/exchanges", json!({ "pairingRequestId": id }))
        .await;
    assert_eq!(first.status(), 200);
    let ticket: Value = first.json().await.unwrap();
    assert!(ticket["ticket"].as_str().unwrap().len() > 8);
    let second = h
        .post("/v1/pairing/exchanges", json!({ "pairingRequestId": id }))
        .await;
    assert_eq!(second.status(), 409);
    let err: Value = second.json().await.unwrap();
    assert_eq!(err["error"]["code"], "consumed");
}

fn tiny_png() -> Vec<u8> {
    vec![
        0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44,
        0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1F,
        0x15, 0xC4, 0x89, 0x00, 0x00, 0x00, 0x0A, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9C, 0x63, 0x00,
        0x01, 0x00, 0x00, 0x05, 0x00, 0x01, 0x0D, 0x0A, 0x2D, 0xB4, 0x00, 0x00, 0x00, 0x00, 0x49,
        0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
    ]
}

fn sha256_hex(data: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(data)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

#[tokio::test]
async fn image_inputs_put_then_turn_projects_attachments() {
    let h = Harness::boot().await;
    let ticket = h.pair_ticket().await;
    let mut rpc = Rpc::connect(h.addr, &ticket).await;
    let init = rpc.call("initialize", json!({})).await;
    let lease = init["result"]["connection"]["connectionLeaseId"]
        .as_str()
        .unwrap();
    let env = rpc
        .call("thread/environment/get", json!({ "threadId": "live" }))
        .await;
    assert_eq!(
        env["result"]["model"]["inputModalities"],
        json!(["text", "image"])
    );
    let sync = rpc
        .call("imageInputs/sync", json!({ "instanceId": "test" }))
        .await;
    assert_eq!(sync["result"]["connectionLeaseId"], lease);
    assert_eq!(sync["result"]["limitsVersion"], 3);

    let data = tiny_png();
    let digest = sha256_hex(&data);
    let put = rpc
        .call(
            "imageInputs/put",
            json!({
                "threadId": "live",
                "workspaceId": "default",
                "captureId": "cap-1",
                "source": "upload",
                "mimeType": "image/png",
                "width": 1,
                "height": 1,
                "byteLength": data.len(),
                "digest": digest,
                "dataBase64": base64::Engine::encode(
                    &base64::engine::general_purpose::STANDARD,
                    &data
                )
            }),
        )
        .await;
    assert!(put.get("error").is_none(), "{put}");
    let id = put["result"]["imageInputId"].as_str().unwrap();
    let _ = rpc
        .call("thread/subscribe", json!({ "threadId": "live" }))
        .await;
    let started = rpc
        .call(
            "turn/start",
            json!({
                "message": "这是什么",
                "imageInputs": [{ "id": id, "digest": digest, "detail": "auto" }]
            }),
        )
        .await;
    assert!(started.get("error").is_none(), "{started}");
    let user = rpc
        .wait_notification("item/user_message", Duration::from_secs(5))
        .await;
    let content = user["params"]["content"].as_str().unwrap();
    assert!(content.contains("[Image #1]"), "{content}");
    assert!(content.contains("这是什么"), "{content}");
    assert_eq!(user["params"]["attachments"][0]["mimeType"], "image/png");
    assert_eq!(user["params"]["attachments"][0]["width"], 1);
    assert!(user["params"]["attachments"][0].get("data").is_none());
}

/// `thread/history` 里各条用户消息的（`turnId`, 正文）。
async fn user_turns(rpc: &mut Rpc) -> Vec<(String, String)> {
    let history = rpc
        .call("thread/history", json!({ "threadId": "live" }))
        .await;
    history["result"]["events"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["method"] == "item/user_message")
        .map(|e| {
            (
                e["turnId"].as_str().unwrap().to_string(),
                e["payload"]["content"].as_str().unwrap().to_string(),
            )
        })
        .collect()
}

/// `thread/rewind`：撤回任意一条用户消息，它和之后的对话全部删掉；正文和图片还回来，
/// 发送时补的 `[Image #1]` 从正文里去掉（图片单独还）。
#[tokio::test]
async fn thread_rewind_drops_that_message_and_everything_after() {
    let h = Harness::boot().await;
    let ticket = h.pair_ticket().await;
    let mut rpc = Rpc::connect(h.addr, &ticket).await;
    let init = rpc.call("initialize", json!({})).await;
    assert_eq!(init["result"]["capabilities"]["threadRewind"], true);
    assert_eq!(init["result"]["capabilities"]["turnSteer"], true);
    let _ = rpc
        .call("thread/subscribe", json!({ "threadId": "live" }))
        .await;
    let data = tiny_png();
    let digest = sha256_hex(&data);
    let put = rpc
        .call(
            "imageInputs/put",
            json!({
                "threadId": "live",
                "workspaceId": "default",
                "captureId": "cap-1",
                "source": "upload",
                "mimeType": "image/png",
                "width": 1,
                "height": 1,
                "byteLength": data.len(),
                "digest": digest,
                "dataBase64": base64::Engine::encode(
                    &base64::engine::general_purpose::STANDARD,
                    &data
                )
            }),
        )
        .await;
    let id = put["result"]["imageInputId"].as_str().unwrap().to_string();
    for (i, message) in ["one", "two", "three"].into_iter().enumerate() {
        let mut params = json!({ "message": message });
        if i == 0 {
            params["imageInputs"] = json!([{ "id": id, "digest": digest }]);
        }
        let started = rpc.call("turn/start", params).await;
        assert!(started.get("error").is_none(), "{started}");
        rpc.wait_notification("turn/completed", Duration::from_secs(5))
            .await;
    }
    let turns = user_turns(&mut rpc).await;
    assert_eq!(turns.len(), 3, "{turns:?}");

    let rewound = rpc
        .call(
            "thread/rewind",
            json!({ "threadId": "live", "turnId": turns[1].0 }),
        )
        .await;
    assert!(rewound.get("error").is_none(), "{rewound}");
    assert_eq!(rewound["result"]["message"], "two");
    assert_eq!(rewound["result"]["images"], json!([]));
    let left = user_turns(&mut rpc).await;
    assert_eq!(left.len(), 1, "第 2 条和之后的都该删掉：{left:?}");
    assert!(left[0].1.contains("one"), "{left:?}");

    let rewound = rpc
        .call(
            "thread/rewind",
            json!({ "threadId": "live", "turnId": left[0].0 }),
        )
        .await;
    assert_eq!(rewound["result"]["message"], "one", "{rewound}");
    let image = &rewound["result"]["images"][0];
    assert_eq!(image["mimeType"], "image/png");
    assert_eq!(
        image["dataBase64"],
        base64::Engine::encode(&base64::engine::general_purpose::STANDARD, &data)
    );
    assert!(user_turns(&mut rpc).await.is_empty());

    let missing = rpc
        .call(
            "thread/rewind",
            json!({ "threadId": "live", "turnId": "t9" }),
        )
        .await;
    assert_eq!(
        missing["error"]["details"]["code"], "not_found",
        "{missing}"
    );
}

/// `thread/history` 里某个线程各条用户消息的（`turnId`, 正文）。
async fn user_turns_of(rpc: &mut Rpc, thread_id: &str) -> Vec<(String, String)> {
    let history = rpc
        .call("thread/history", json!({ "threadId": thread_id }))
        .await;
    history["result"]["events"]
        .as_array()
        .unwrap_or_else(|| panic!("{history}"))
        .iter()
        .filter(|e| e["method"] == "item/user_message")
        .map(|e| {
            (
                e["turnId"].as_str().unwrap().to_string(),
                e["payload"]["content"].as_str().unwrap().to_string(),
            )
        })
        .collect()
}

fn texts(turns: &[(String, String)]) -> Vec<&str> {
    turns.iter().map(|(_, text)| text.as_str()).collect()
}

/// `thread/fork`：从某一轮分叉出一份新会话——历史截到那一轮结束，来源不动，两边之后
/// 各聊各的；新会话落盘，关掉再读还在。不给 `turnId` 是整份。
#[tokio::test]
async fn thread_fork_copies_history_up_to_a_turn_and_leaves_the_source_alone() {
    let h = Harness::boot_with_pages().await;
    let ticket = h.pair_ticket().await;
    let mut rpc = Rpc::connect(h.addr, &ticket).await;
    let init = rpc.call("initialize", json!({})).await;
    assert_eq!(init["result"]["capabilities"]["threadFork"], true);

    let dir = project_dir("fork");
    let started = rpc
        .call("thread/start", json!({ "cwd": dir.display().to_string() }))
        .await;
    let source = started["result"]["thread"]["id"]
        .as_str()
        .unwrap()
        .to_string();
    let _ = rpc
        .call("thread/subscribe", json!({ "threadId": source }))
        .await;
    for message in ["one", "two", "three"] {
        let sent = rpc
            .call(
                "turn/start",
                json!({ "threadId": source, "message": message }),
            )
            .await;
        assert!(sent.get("error").is_none(), "{sent}");
        rpc.wait_notification("turn/completed", Duration::from_secs(5))
            .await;
    }
    let turns = user_turns_of(&mut rpc, &source).await;
    assert_eq!(texts(&turns), ["one", "two", "three"]);

    let forked = rpc
        .call(
            "thread/fork",
            json!({ "threadId": source, "turnId": turns[1].0 }),
        )
        .await;
    assert!(forked.get("error").is_none(), "{forked}");
    let thread = &forked["result"]["thread"];
    let fork = thread["id"].as_str().unwrap().to_string();
    assert_ne!(fork, source);
    assert_eq!(thread["open"], true, "{forked}");
    assert_eq!(thread["title"], "one（分叉）", "{forked}");
    assert_eq!(thread["cwd"], json!(dir.display().to_string()), "{forked}");
    // 来源（docs/SUBAGENT-FORK.md 第 4 节）：从来源的第 2 条用户消息之后分出、用户分的、
    // 沿用来源身份带完整历史；来源是根，所以树根就是来源自己。
    let lineage = &thread["lineage"];
    assert_eq!(lineage["parent"], json!(source), "{forked}");
    assert_eq!(lineage["root"], json!(source), "{forked}");
    assert_eq!(lineage["at"]["turn"], 1, "{forked}");
    assert_eq!(lineage["context"], "fork", "{forked}");
    assert_eq!(lineage["agent"], "self", "{forked}");
    assert_eq!(lineage["by"], "user", "{forked}");
    assert!(lineage["at"]["events"].as_u64().unwrap() > 0, "{forked}");

    // 截到第 2 轮结束：第 2 轮的回复也带上了。
    let history = rpc
        .call("thread/history", json!({ "threadId": fork }))
        .await;
    assert_eq!(texts(&user_turns_of(&mut rpc, &fork).await), ["one", "two"]);
    let mut replied: Vec<&str> = history["result"]["events"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["method"] == "item/message_delta")
        .filter_map(|e| e["turnId"].as_str())
        .collect();
    replied.dedup();
    assert_eq!(replied, ["t1", "t2"], "{history}");

    // 分叉出来的接着聊；来源不受影响。
    let _ = rpc
        .call("thread/subscribe", json!({ "threadId": fork }))
        .await;
    let sent = rpc
        .call("turn/start", json!({ "threadId": fork, "message": "four" }))
        .await;
    assert!(sent.get("error").is_none(), "{sent}");
    rpc.wait_notification("turn/completed", Duration::from_secs(5))
        .await;
    assert_eq!(
        texts(&user_turns_of(&mut rpc, &fork).await),
        ["one", "two", "four"]
    );
    assert_eq!(
        texts(&user_turns_of(&mut rpc, &source).await),
        ["one", "two", "three"]
    );

    // 分叉的分叉：父是那条分叉，树根还是最早的来源。
    let grand = rpc.call("thread/fork", json!({ "threadId": fork })).await;
    let grand_lineage = &grand["result"]["thread"]["lineage"];
    assert_eq!(grand_lineage["parent"], json!(fork), "{grand}");
    assert_eq!(grand_lineage["root"], json!(source), "{grand}");

    // 开着的时候列表里也带来源（GUI 的会话列表 / 矢量工作台的来源线读它）：
    // `thread/list { scope: "all" }` 给开着的页另拼一份摘要，不能漏了这一项。
    let all = rpc.call("thread/list", json!({ "scope": "all" })).await;
    let open_fork = all["result"]["threads"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["id"] == json!(fork))
        .cloned()
        .unwrap_or_else(|| panic!("列表里有开着的分叉：{all}"));
    assert_eq!(open_fork["open"], true, "{open_fork}");
    assert_eq!(open_fork["lineage"]["parent"], json!(source), "{open_fork}");

    // 落盘：关掉再读（从磁盘）还是那份，列表里也有它。
    let closed = rpc.call("thread/close", json!({ "threadId": fork })).await;
    assert!(closed.get("error").is_none(), "{closed}");
    assert_eq!(
        texts(&user_turns_of(&mut rpc, &fork).await),
        ["one", "two", "four"]
    );
    let all = rpc.call("thread/list", json!({ "scope": "all" })).await;
    let listed = all["result"]["threads"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["id"] == json!(fork))
        .cloned()
        .unwrap_or_else(|| panic!("分叉的会话不在列表里：{all}"));
    assert_eq!(listed["open"], false, "{listed}");
    assert_eq!(listed["title"], "one（分叉）", "{listed}");
    // 来源跟着落盘：关着的会话从 meta.json 读回来还是那一份。
    assert_eq!(listed["lineage"]["parent"], json!(source), "{listed}");
    assert_eq!(listed["lineage"]["at"]["turn"], 1, "{listed}");
    // 来源自己是根：没有来源。
    let source_listed = all["result"]["threads"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["id"] == json!(source))
        .cloned()
        .unwrap_or_else(|| panic!("来源不在列表里：{all}"));
    assert!(source_listed["lineage"].is_null(), "{source_listed}");

    // 不给 `turnId`：整份；给了 `title` 就用它。
    let whole = rpc
        .call(
            "thread/fork",
            json!({ "threadId": source, "title": "另一条路" }),
        )
        .await;
    let whole_id = whole["result"]["thread"]["id"]
        .as_str()
        .unwrap_or_else(|| panic!("{whole}"))
        .to_string();
    assert_eq!(whole["result"]["thread"]["title"], "另一条路");
    assert_eq!(
        texts(&user_turns_of(&mut rpc, &whole_id).await),
        ["one", "two", "three"]
    );

    // 关着的来源也能分叉（按需开页）。
    let _ = rpc
        .call("thread/close", json!({ "threadId": source }))
        .await;
    let reopened = rpc
        .call(
            "thread/fork",
            json!({ "threadId": source, "turnId": turns[0].0 }),
        )
        .await;
    let first_only = reopened["result"]["thread"]["id"]
        .as_str()
        .unwrap_or_else(|| panic!("{reopened}"))
        .to_string();
    assert_eq!(texts(&user_turns_of(&mut rpc, &first_only).await), ["one"]);

    let missing = rpc
        .call("thread/fork", json!({ "threadId": source, "turnId": "t9" }))
        .await;
    assert_eq!(
        missing["error"]["details"]["code"], "not_found",
        "{missing}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// 来源还在跑：整份分叉会带上半截的回复，拒绝（`busy`）；从已经结束的轮次分叉照常。
#[tokio::test]
async fn thread_fork_refuses_the_running_turn() {
    let slot = Arc::new(std::sync::OnceLock::new());
    let root = harness_root_with(Some(Arc::new(Hang(slot.clone())))).await;
    slot.set(root.clone()).unwrap();
    let h = Harness::boot_on(root).await;
    let ticket = h.pair_ticket().await;
    let mut rpc = Rpc::connect(h.addr, &ticket).await;
    let _ = rpc.call("initialize", json!({})).await;
    let _ = rpc
        .call("thread/subscribe", json!({ "threadId": "live" }))
        .await;
    let _ = rpc.call("turn/start", json!({ "message": "stuck" })).await;
    rpc.wait_notification("item/user_message", Duration::from_secs(5))
        .await;
    let turns = user_turns(&mut rpc).await;
    for params in [
        json!({ "threadId": "live" }),
        json!({ "threadId": "live", "turnId": turns[0].0 }),
    ] {
        let refused = rpc.call("thread/fork", params).await;
        assert_eq!(refused["error"]["details"]["code"], "busy", "{refused}");
    }
    let _ = rpc.call("turn/cancel", json!({ "threadId": "live" })).await;
}

/// 空闲时手动压缩也会开一轮（没有用户消息）：`turnId` 不能按 `tN` 换算成第几条用户
/// 消息。压缩那一轮撤不了（`not_found`），它后面那条用户消息要撤对。
#[tokio::test]
async fn thread_rewind_maps_turns_past_an_idle_compaction() {
    let root = harness_root_with(Some(Arc::new(EchoLastUser))).await;
    root.plugin(compact(), ()).unwrap().wait().await.unwrap();
    let h = Harness::boot_on(root).await;
    let ticket = h.pair_ticket().await;
    let mut rpc = Rpc::connect(h.addr, &ticket).await;
    let _ = rpc.call("initialize", json!({})).await;
    let _ = rpc
        .call("thread/subscribe", json!({ "threadId": "live" }))
        .await;
    let _ = rpc
        .call("turn/start", json!({ "message": long_prompt("first") }))
        .await;
    rpc.wait_notification("turn/completed", Duration::from_secs(5))
        .await;
    let _ = rpc
        .call("thread/context/compact", json!({ "threadId": "live" }))
        .await;
    rpc.wait_notification("item/compaction", Duration::from_secs(5))
        .await;
    let _ = rpc.call("turn/start", json!({ "message": "second" })).await;
    rpc.wait_notification("turn/completed", Duration::from_secs(5))
        .await;

    let history = rpc
        .call("thread/history", json!({ "threadId": "live" }))
        .await;
    let compaction_turn = history["result"]["events"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["method"] == "item/compaction")
        .and_then(|e| e["turnId"].as_str())
        .unwrap()
        .to_string();
    let turns = user_turns(&mut rpc).await;
    assert_eq!(turns.len(), 2, "{turns:?}");
    // 第 1 条 t1，压缩占 t2，第 2 条用户消息在 t3：按 tN 换算会错位。
    assert_eq!(compaction_turn, "t2");
    assert_eq!(turns[1].0, "t3", "{turns:?}");

    let missing = rpc
        .call(
            "thread/rewind",
            json!({ "threadId": "live", "turnId": compaction_turn }),
        )
        .await;
    assert_eq!(
        missing["error"]["details"]["code"], "not_found",
        "{missing}"
    );

    let rewound = rpc
        .call(
            "thread/rewind",
            json!({ "threadId": "live", "turnId": turns[1].0 }),
        )
        .await;
    assert_eq!(rewound["result"]["message"], "second", "{rewound}");
    let left = user_turns(&mut rpc).await;
    assert_eq!(left.len(), 1, "{left:?}");
    assert!(left[0].1.contains("first"), "{left:?}");
}

/// 一直不回的模型：一个字节都不出，直到这一轮被取消。和 HTTP 采样器一样认
/// `TurnControl`（真采样器在每个 await 上都和取消赛跑）。
struct Hang(Arc<std::sync::OnceLock<Context>>);

impl Sampler for Hang {
    fn sample<'a>(
        &'a self,
        _request: PromptRequest,
        _on_delta: Box<dyn FnMut(StreamDelta) + Send + 'a>,
    ) -> BoxFuture<'a, LlmOutput> {
        let ctx = self.0.clone();
        Box::pin(async move {
            loop {
                let cancelled = ctx
                    .get()
                    .and_then(|c| c.get::<TurnControl>(TURN))
                    .is_some_and(|t| t.is_cancelled());
                if cancelled {
                    return LlmOutput::default();
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
    }
}

/// 第 1 页开新会话（嵌入页的「新会话」）时还在跑一轮：先停下、等它停住再归档。
/// 不停的话这一轮会接着跑进新会话（新会话一开始就「在跑」，新消息只能排队），
/// 收尾的事件也会落进新会话的记录。和 `/new` 一样把旧会话的目标一起清掉。
#[tokio::test]
async fn thread_start_stops_a_running_turn_first() {
    let slot = Arc::new(std::sync::OnceLock::new());
    let root = harness_root_with(Some(Arc::new(Hang(slot.clone())))).await;
    slot.set(root.clone()).unwrap();
    let h = Harness::boot_on(root).await;
    let ticket = h.pair_ticket().await;
    let mut rpc = Rpc::connect(h.addr, &ticket).await;
    let _ = rpc.call("initialize", json!({})).await;
    let _ = rpc
        .call("thread/subscribe", json!({ "threadId": "live" }))
        .await;
    let goal = rpc
        .call(
            "thread/goal/set",
            json!({ "threadId": "live", "content": "old goal" }),
        )
        .await;
    assert_eq!(goal["result"]["goal"]["status"], "active", "{goal}");
    let _ = rpc.call("turn/start", json!({ "message": "stuck" })).await;
    rpc.wait_notification("item/user_message", Duration::from_secs(5))
        .await;
    let port = h.ctx.require::<SessionRef>(SESSION_PORT).unwrap();
    assert!(port.working());

    let started = rpc.call("thread/start", json!({})).await;
    assert!(started.get("error").is_none(), "{started}");
    assert_eq!(started["result"]["thread"]["id"], "live", "{started}");
    assert!(!port.working(), "旧会话那一轮要先停下");
    assert!(user_turns(&mut rpc).await.is_empty(), "新会话是空的");
    let queue = rpc
        .call("turn/queue/list", json!({ "threadId": "live" }))
        .await;
    assert!(queue["result"]["active"].is_null(), "{queue}");
    let sessions = h.ctx.require::<Sessions>(SESSIONS).unwrap();
    assert!(
        sessions
            .archived()
            .iter()
            .any(|a| a.title.contains("stuck")),
        "旧会话归档了"
    );
    assert!(
        !h.ctx.require::<Goal>(GOAL).unwrap().present(),
        "目标跟着旧会话清掉"
    );
}

/// 第 1 页归档时还在跑一轮：同 `thread/start`，先停下、等它停住再归档，
/// 不然这一轮接着跑进新的空会话。目标也和 `/new` 一样跟着旧会话清掉。
#[tokio::test]
async fn thread_archive_stops_a_running_turn_first() {
    let slot = Arc::new(std::sync::OnceLock::new());
    let root = harness_root_with(Some(Arc::new(Hang(slot.clone())))).await;
    slot.set(root.clone()).unwrap();
    let h = Harness::boot_on(root).await;
    let ticket = h.pair_ticket().await;
    let mut rpc = Rpc::connect(h.addr, &ticket).await;
    let _ = rpc.call("initialize", json!({})).await;
    let _ = rpc
        .call("thread/subscribe", json!({ "threadId": "live" }))
        .await;
    let goal = rpc
        .call(
            "thread/goal/set",
            json!({ "threadId": "live", "content": "old goal" }),
        )
        .await;
    assert_eq!(goal["result"]["goal"]["status"], "active", "{goal}");
    let port = h.ctx.require::<SessionRef>(SESSION_PORT).unwrap();
    let _ = rpc.call("turn/start", json!({ "message": "stuck" })).await;
    rpc.wait_notification("item/user_message", Duration::from_secs(5))
        .await;
    assert!(port.working());

    let archived = rpc
        .call("thread/archive", json!({ "threadId": "live" }))
        .await;
    assert!(archived.get("error").is_none(), "{archived}");
    assert!(!port.working(), "归档前要先停下");
    assert_eq!(archived["result"]["thread"]["title"], "stuck", "{archived}");
    assert!(user_turns(&mut rpc).await.is_empty(), "第 1 页换成了空会话");
    assert!(
        !h.ctx.require::<Goal>(GOAL).unwrap().present(),
        "和 /new 一样，目标跟着旧会话清掉"
    );
}

/// 恢复归档的会话时第 1 页还在跑一轮：先停下、等它停住再换上来。
#[tokio::test]
async fn thread_restore_stops_a_running_turn_first() {
    let slot = Arc::new(std::sync::OnceLock::new());
    let root = harness_root_with(Some(Arc::new(Hang(slot.clone())))).await;
    slot.set(root.clone()).unwrap();
    let h = Harness::boot_on(root).await;
    let ticket = h.pair_ticket().await;
    let mut rpc = Rpc::connect(h.addr, &ticket).await;
    let _ = rpc.call("initialize", json!({})).await;
    let sessions = h.ctx.require::<Sessions>(SESSIONS).unwrap();
    sessions.append(LogEvent::User("earlier".into()));
    let earlier = sessions.archive_current().unwrap().id;
    sessions.clear();
    let _ = rpc
        .call("thread/subscribe", json!({ "threadId": "live" }))
        .await;
    let port = h.ctx.require::<SessionRef>(SESSION_PORT).unwrap();
    let _ = rpc.call("turn/start", json!({ "message": "stuck" })).await;
    rpc.wait_notification("item/user_message", Duration::from_secs(5))
        .await;
    assert!(port.working());

    let missing = rpc
        .call("thread/restore", json!({ "threadId": "s-nope" }))
        .await;
    assert_eq!(
        missing["error"]["details"]["code"], "not_found",
        "{missing}"
    );
    assert!(port.working(), "认不出的 id 不该停掉正在跑的一轮");

    let restored = rpc
        .call("thread/restore", json!({ "threadId": earlier }))
        .await;
    assert!(restored.get("error").is_none(), "{restored}");
    assert!(!port.working(), "恢复前要先停下");
    let turns = user_turns(&mut rpc).await;
    assert_eq!(turns.len(), 1, "{turns:?}");
    assert!(
        turns[0].1.contains("earlier"),
        "换上来的是归档的那份：{turns:?}"
    );
}

/// 正在跑的那一条也能撤：先停下这一轮，等它停住再删。
#[tokio::test]
async fn thread_rewind_stops_a_running_turn_first() {
    let slot = Arc::new(std::sync::OnceLock::new());
    let root = harness_root_with(Some(Arc::new(Hang(slot.clone())))).await;
    slot.set(root.clone()).unwrap();
    let h = Harness::boot_on(root).await;
    let ticket = h.pair_ticket().await;
    let mut rpc = Rpc::connect(h.addr, &ticket).await;
    let _ = rpc.call("initialize", json!({})).await;
    let _ = rpc
        .call("thread/subscribe", json!({ "threadId": "live" }))
        .await;
    let _ = rpc.call("turn/start", json!({ "message": "stuck" })).await;
    rpc.wait_notification("item/user_message", Duration::from_secs(5))
        .await;
    let turns = user_turns(&mut rpc).await;
    let rewound = rpc
        .call(
            "thread/rewind",
            json!({ "threadId": "live", "turnId": turns[0].0 }),
        )
        .await;
    assert_eq!(rewound["result"]["message"], "stuck", "{rewound}");
    assert!(user_turns(&mut rpc).await.is_empty());
    let sessions = h.ctx.require::<Sessions>(SESSIONS).unwrap();
    assert!(
        !sessions
            .events()
            .iter()
            .any(|e| matches!(e, LogEvent::User(_))),
        "{:?}",
        sessions.events()
    );
}

#[tokio::test]
async fn gateway_idle_until_start_listen() {
    let root = harness_root().await;
    root.plugin(gateway_idle("127.0.0.1:0"), ())
        .unwrap()
        .wait()
        .await
        .unwrap();
    let gw = root.require::<dock_spine::GatewayRef>(GATEWAY).unwrap();
    assert!(!gw.is_listening(), "plugin should not bind until /pair");
    let preferred = gw.local_addr();
    assert_eq!(preferred.port(), 0);

    let addr = gw.start_listen().expect("start_listen");
    assert!(gw.is_listening());
    assert_ne!(addr.port(), 0);

    let http = http_client();
    let mut ready = false;
    for _ in 0..80 {
        if http
            .get(format!("http://{addr}/nope"))
            .header("Origin", PAGE_ORIGIN)
            .send()
            .await
            .is_ok()
        {
            ready = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(ready, "HTTP did not start on {addr}");

    gw.stop_listen().expect("stop_listen");
    assert!(!gw.is_listening());
    let mut down = false;
    for _ in 0..80 {
        match http
            .get(format!("http://{addr}/nope"))
            .header("Origin", PAGE_ORIGIN)
            .send()
            .await
        {
            Err(_) => {
                down = true;
                break;
            }
            Ok(_) => tokio::time::sleep(Duration::from_millis(25)).await,
        }
    }
    assert!(down, "HTTP still serving {addr} after stop_listen");
}

/// 用户消息里的图：事件带内容摘要，客户端没有本地预览时按摘要取像素。
/// （刷新 / 重开 Dock / 换机器之后，本地预览没了，全靠这条链路。）
/// 排队中的消息带图：等待送达期间，队列项要带图片摘要，客户端按摘要能取到像素。
#[tokio::test]
async fn a_queued_image_is_listed_and_fetchable_while_waiting() {
    let hold = Arc::new(AtomicBool::new(true));
    let root = harness_root_tools_hold(None, false, hold).await;
    let h = Harness::boot_on(root).await;
    let ticket = h.pair_ticket().await;
    let mut rpc = Rpc::connect(h.addr, &ticket).await;
    rpc.call("initialize", json!({})).await;

    // 一轮按住不放：后面的消息只能排队。
    let started = rpc
        .call(
            "turn/start",
            json!({ "threadId": "live", "message": "先跑着" }),
        )
        .await;
    assert!(started.get("error").is_none(), "{started}");

    let data = tiny_png();
    let digest = sha256_hex(&data);
    let put = rpc
        .call(
            "imageInputs/put",
            json!({
                "threadId": "live",
                "workspaceId": "default",
                "captureId": "cap-q",
                "source": "upload",
                "mimeType": "image/png",
                "width": 1,
                "height": 1,
                "byteLength": data.len(),
                "digest": digest,
                "dataBase64": base64::Engine::encode(
                    &base64::engine::general_purpose::STANDARD,
                    &data
                )
            }),
        )
        .await;
    assert!(put.get("error").is_none(), "{put}");
    let id = put["result"]["imageInputId"].as_str().unwrap().to_string();

    let enqueued = rpc
        .call(
            "turn/enqueue",
            json!({
                "threadId": "live",
                "message": "插话，带图",
                "imageInputs": [{ "id": id, "digest": digest }]
            }),
        )
        .await;
    assert!(enqueued.get("error").is_none(), "{enqueued}");
    assert_eq!(enqueued["result"]["status"], "queued", "{enqueued}");

    // 队列项带这张图的摘要（客户端据此显示缩略图）。
    let list = rpc
        .call("turn/queue/list", json!({ "threadId": "live" }))
        .await;
    let items = list["result"]["items"].as_array().unwrap();
    assert_eq!(items.len(), 1, "{list}");
    assert_eq!(items[0]["kind"], "queue", "{list}");
    assert_eq!(items[0]["images"][0]["digest"], digest, "{list}");
    assert_eq!(items[0]["images"][0]["mimeType"], "image/png", "{list}");

    // 还没送达，客户端也能按摘要取到像素（等待期间要显示缩略图）。
    let got = rpc
        .call(
            "item/image",
            json!({ "threadId": "live", "digest": digest }),
        )
        .await;
    assert!(got.get("error").is_none(), "{got}");
    assert_eq!(got["result"]["mimeType"], "image/png", "{got}");
    assert!(!got["result"]["data"].as_str().unwrap().is_empty(), "{got}");
}

#[tokio::test]
async fn user_message_images_are_listed_and_fetched_by_digest() {
    let h = Harness::boot().await;
    let ticket = h.pair_ticket().await;
    let mut rpc = Rpc::connect(h.addr, &ticket).await;
    rpc.call("initialize", json!({})).await;

    let data = tiny_png();
    let digest = sha256_hex(&data);
    let put = rpc
        .call(
            "imageInputs/put",
            json!({
                "threadId": "live",
                "workspaceId": "default",
                "captureId": "cap-1",
                "source": "upload",
                "mimeType": "image/png",
                "width": 1,
                "height": 1,
                "byteLength": data.len(),
                "digest": digest,
                "dataBase64": base64::Engine::encode(
                    &base64::engine::general_purpose::STANDARD,
                    &data
                )
            }),
        )
        .await;
    assert!(put.get("error").is_none(), "{put}");
    let id = put["result"]["imageInputId"].as_str().unwrap().to_string();
    let started = rpc
        .call(
            "turn/start",
            json!({
                "threadId": "live",
                "message": "这张图是什么",
                "imageInputs": [{ "id": id, "digest": digest }]
            }),
        )
        .await;
    assert!(started.get("error").is_none(), "{started}");
    tokio::time::sleep(Duration::from_millis(200)).await;

    // 历史里的用户消息带附件：摘要 + 序号（没有像素）。
    let history = rpc
        .call("thread/history", json!({ "threadId": "live" }))
        .await;
    let user = history["result"]["events"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["method"] == "item/user_message")
        .unwrap_or_else(|| panic!("{history}"))
        .clone();
    assert_eq!(user["payload"]["attachments"][0]["digest"], digest);
    assert_eq!(user["payload"]["attachments"][0]["index"], 0);
    assert!(user["payload"]["attachments"][0].get("data").is_none());

    // 按摘要取像素。
    let got = rpc
        .call(
            "item/image",
            json!({ "threadId": "live", "digest": digest }),
        )
        .await;
    assert_eq!(
        got["result"]["data"],
        base64::Engine::encode(&base64::engine::general_purpose::STANDARD, &data),
        "{got}"
    );
    assert_eq!(got["result"]["width"], 1);
    assert_eq!(got["result"]["mimeType"], "image/png");

    // 摘要是会话级凭据：别的会话拿同一个摘要来要 —— 不给。
    let other = rpc
        .call(
            "item/image",
            json!({ "threadId": "another-thread", "digest": digest }),
        )
        .await;
    assert!(!other["error"].is_null(), "{other}");
    assert!(other["result"].is_null(), "{other}");
}

/// 回归：`live` 线程只投影第 1 页。TUI 开着多页时，第 2 页说的话以前也会混进来
/// （`session/event` 不分 realm、不带页身份）；主会话自己的话照常进来。
#[tokio::test]
async fn live_thread_ignores_other_pages() {
    let h = Harness::boot().await;
    let ticket = h.pair_ticket().await;
    let mut rpc = Rpc::connect(h.addr, &ticket).await;
    let _ = rpc.call("initialize", json!({})).await;

    let page = h.ctx.isolate("sessions");
    let _reg = page
        .provide(SESSIONS, Sessions::tab(page.clone(), 2))
        .unwrap();
    page.get::<Sessions>(SESSIONS)
        .unwrap()
        .append(LogEvent::User("第二页的话".into()));
    tokio::time::sleep(Duration::from_millis(100)).await;

    let history = rpc
        .call("thread/history", json!({ "threadId": "live" }))
        .await;
    let text = history.to_string();
    assert!(
        !text.contains("第二页的话"),
        "第 2 页的话混进了 live：{text}"
    );

    h.ctx
        .get::<Sessions>(SESSIONS)
        .unwrap()
        .append(LogEvent::User("主会话的话".into()));
    tokio::time::sleep(Duration::from_millis(100)).await;
    let history = rpc
        .call("thread/history", json!({ "threadId": "live" }))
        .await;
    assert!(history.to_string().contains("主会话的话"), "{history}");
}

/// 回归：开着的页一个 token 一条增量，`thread/history` 以前原样整份给（一轮几千条，长期
/// 开着的页几十 MB，GUI 和插件每次拉都要整份解析）。连着的增量并成两条再给，正文不变。
#[tokio::test]
async fn history_compacts_streamed_deltas_of_an_open_page() {
    let h = Harness::boot().await;
    let ticket = h.pair_ticket().await;
    let mut rpc = Rpc::connect(h.addr, &ticket).await;
    let _ = rpc.call("initialize", json!({})).await;

    let sessions = h.ctx.get::<Sessions>(SESSIONS).unwrap();
    sessions.append(LogEvent::User("讲个故事".into()));
    let mut text = String::new();
    for piece in ["从前", "有座", "山，", "山里", "有座庙"] {
        text.push_str(piece);
        sessions.append(LogEvent::LlmStream(LlmOutput {
            text: text.clone(),
            ..LlmOutput::default()
        }));
    }
    tokio::time::sleep(Duration::from_millis(100)).await;

    let history = rpc
        .call("thread/history", json!({ "threadId": "live" }))
        .await;
    let deltas: Vec<(String, u64)> = history["result"]["events"]
        .as_array()
        .unwrap_or_else(|| panic!("{history}"))
        .iter()
        .filter(|e| e["method"] == "item/message_delta")
        .map(|e| {
            let delta = e["payload"]["delta"]
                .as_str()
                .unwrap_or_default()
                .to_string();
            (delta, e["seq"].as_u64().unwrap_or_default())
        })
        .collect();
    assert_eq!(deltas.len(), 2, "五条增量应并成两条：{deltas:?}");
    assert_eq!(deltas[0].0, "从前有座山，山里");
    assert_eq!(deltas[1].0, "有座庙");
    assert_eq!(
        deltas[1].1,
        deltas[0].1 + 1,
        "并起来那条的 seq 是倒数第二条的"
    );
}

const GUI_ORIGIN: &str = "tauri://localhost";

/// `dock serve`：父进程从 stdout 拿到的 ticket 直接能连 WS，不走配对；ticket
/// 钉在 GUI 的 Origin 上，换个 Origin 用不了；网关不因此留下绑定，走 HTTP 领
/// ticket 仍然要配对；stdin 关闭时控制循环结束。
#[tokio::test]
async fn serve_hands_the_parent_a_working_ticket() {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

    let root = harness_root().await;
    root.plugin(
        gateway_serve("127.0.0.1:0"),
        ServeConfig {
            application: "dock-gui".into(),
            origin: GUI_ORIGIN.into(),
        },
    )
    .unwrap()
    .wait()
    .await
    .unwrap();
    for feature in dock_gateway::features() {
        root.plugin(feature, ()).unwrap().wait().await.unwrap();
    }
    let control = (*root.require::<ServeControl>(GATEWAY_SERVE).unwrap()).clone();
    let addr = control.addr();
    assert!(addr.ip().is_loopback());

    let (mut to_dock, dock_in) = tokio::io::duplex(4096);
    let (dock_out, from_dock) = tokio::io::duplex(64 * 1024);
    let task = tokio::spawn(async move { control.run(BufReader::new(dock_in), dock_out).await });
    let mut lines = BufReader::new(from_dock).lines();
    async fn next<R: tokio::io::AsyncBufRead + Unpin>(lines: &mut tokio::io::Lines<R>) -> Value {
        let line = tokio::time::timeout(Duration::from_secs(5), lines.next_line())
            .await
            .expect("stdout timeout")
            .unwrap()
            .expect("stdout closed");
        serde_json::from_str::<Value>(&line).unwrap()
    }

    let ready = next(&mut lines).await;
    assert_eq!(ready["event"], "ready");
    assert_eq!(ready["ws"], format!("ws://{addr}/api/ws"));
    let ticket = ready["ticket"].as_str().unwrap().to_string();

    let (_, wrong) = Rpc::connect_as(addr, &ticket, PAGE_ORIGIN).await;
    assert!(
        wrong.get("error").is_some(),
        "换个 Origin 不该认这张 ticket：{wrong}"
    );

    let (mut rpc, auth) = Rpc::connect_as(addr, &ticket, GUI_ORIGIN).await;
    assert_eq!(auth["result"]["ok"], true, "{auth}");
    let init = rpc.call("initialize", json!({})).await;
    assert_eq!(init["result"]["protocolVersion"], PROTOCOL_VERSION);

    let via_http = http_client()
        .post(format!("http://{addr}/v1/connection/tickets"))
        .header("Origin", GUI_ORIGIN)
        .json(&json!({ "application": "dock-gui" }))
        .send()
        .await
        .unwrap();
    assert_eq!(
        via_http.status(),
        403,
        "受信签发不能顺带开放 HTTP 领 ticket"
    );

    to_dock.write_all(b"{\"cmd\":\"ticket\"}\n").await.unwrap();
    let renewed = next(&mut lines).await;
    assert_eq!(renewed["event"], "ticket");
    let (_, auth) = Rpc::connect_as(addr, renewed["ticket"].as_str().unwrap(), GUI_ORIGIN).await;
    assert_eq!(auth["result"]["ok"], true, "{auth}");

    drop(to_dock);
    tokio::time::timeout(Duration::from_secs(5), task)
        .await
        .expect("stdin 关闭后控制循环该结束")
        .unwrap()
        .unwrap();
}

/// `thread/search`：落盘会话按用户消息搜得到（中英文都行），带命中片段。
#[tokio::test]
async fn thread_search_finds_saved_sessions_by_their_messages() {
    let h = Harness::boot_with_pages().await;
    let ticket = h.pair_ticket().await;
    let mut rpc = Rpc::connect(h.addr, &ticket).await;
    let _ = rpc.call("initialize", json!({})).await;

    let dir = project_dir("search-me");
    let started = rpc
        .call("thread/start", json!({ "cwd": dir.display().to_string() }))
        .await;
    let id = started["result"]["thread"]["id"]
        .as_str()
        .unwrap()
        .to_string();
    let _ = rpc
        .call("thread/subscribe", json!({ "threadId": id }))
        .await;
    let _ = rpc
        .call(
            "turn/start",
            json!({ "threadId": id, "message": "把 zebraquokka 模块的登录按钮改成圆角" }),
        )
        .await;
    rpc.wait_notification("turn/completed", Duration::from_secs(5))
        .await;
    let _ = rpc.call("thread/close", json!({ "threadId": id })).await;

    for query in ["zebraquokka", "圆角"] {
        let found = rpc.call("thread/search", json!({ "query": query })).await;
        let hits = found["result"]["hits"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        let hit = hits
            .iter()
            .find(|h| h["threadId"] == json!(id))
            .unwrap_or_else(|| panic!("{query} 没搜到：{found}"));
        assert!(
            hit["snippet"].as_str().unwrap_or("").contains(query),
            "{found}"
        );
    }
    let none = rpc
        .call("thread/search", json!({ "query": "不存在的词xyz" }))
        .await;
    assert_eq!(none["result"]["hits"], json!([]), "{none}");
    let bad = rpc.call("thread/search", json!({})).await;
    assert_eq!(bad["error"]["code"], -32602, "{bad}");
}

/// GUI 的自定义预设：新建（带图标）→ 列表里有 → 能用它开会话 → 删掉。
#[tokio::test]
async fn custom_presets_can_be_created_used_and_deleted() {
    let _presets = presets_disk().await;
    let h = Harness::boot_with_pages().await;
    let ticket = h.pair_ticket().await;
    let mut rpc = Rpc::connect(h.addr, &ticket).await;
    let _ = rpc.call("initialize", json!({})).await;
    let before = rpc.call("preset/list", json!({})).await;
    let default_id = before["result"]["defaultId"].clone();

    let made = rpc
        .call(
            "preset/create",
            json!({ "name": "我的助手", "icon": "rocket", "basedOn": "minimal" }),
        )
        .await;
    let id = made["result"]["preset"]["id"]
        .as_str()
        .unwrap_or_else(|| panic!("{made}"))
        .to_string();
    assert_eq!(made["result"]["preset"]["icon"], "rocket", "{made}");

    let listed = rpc.call("preset/list", json!({})).await;
    let item = listed["result"]["presets"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["id"] == json!(id))
        .cloned()
        .unwrap_or_else(|| panic!("新预设不在列表里：{listed}"));
    assert_eq!(item["label"], "我的助手");
    assert_eq!(item["origin"], "user");
    assert_eq!(item["builtin"], false);
    let code = listed["result"]["presets"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["id"] == "code")
        .cloned()
        .unwrap();
    assert_eq!(code["builtin"], true, "{code}");
    assert_eq!(listed["result"]["defaultId"], default_id, "新建不改默认");

    let dir = project_dir("custom-preset");
    let started = rpc
        .call(
            "thread/start",
            json!({ "cwd": dir.display().to_string(), "presetId": id }),
        )
        .await;
    assert!(started.get("error").is_none(), "{started}");

    let bad = rpc.call("preset/create", json!({ "name": "  " })).await;
    assert_eq!(bad["error"]["details"]["code"], "invalid_params", "{bad}");
    let shipped = rpc.call("preset/delete", json!({ "id": "code" })).await;
    assert!(shipped.get("error").is_some(), "内置的删不掉：{shipped}");

    let deleted = rpc.call("preset/delete", json!({ "id": id })).await;
    assert_eq!(deleted["result"]["ok"], true, "{deleted}");
    let listed = rpc.call("preset/list", json!({})).await;
    assert!(
        !listed.to_string().contains("我的助手"),
        "删了还在：{listed}"
    );
}

/// 会话里让模型写的预设（不是 GUI 的「新建预设」）：文件落盘之后 GUI 就要看得到、
/// 能拿它开会话。以前 `preset/list` 回的是启动时读的那份，`thread/start` 也拿它校验；
/// 而 GUI 的 `dock serve` 跑在应用数据目录，根上的项目层根本不是任何真实项目。
#[tokio::test]
async fn presets_written_to_disk_mid_session_are_listed_and_usable() {
    let _presets = presets_disk().await;
    let h = Harness::boot_with_pages().await;
    let ticket = h.pair_ticket().await;
    let mut rpc = Rpc::connect(h.addr, &ticket).await;
    let _ = rpc.call("initialize", json!({})).await;
    let _ = rpc.call("preset/list", json!({})).await;
    let tag = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();

    // 用户层：写 `$DOCK_HOME/presets/<id>/agent.yml`，像模型用 write_file 那样。
    let user_id = format!("disk-user-{tag}");
    let user_dir = dock_base::config::dock_home()
        .join("presets")
        .join(&user_id);
    std::fs::create_dir_all(&user_dir).unwrap();
    std::fs::write(
        user_dir.join("agent.yml"),
        "name: 落盘用户预设\npersona: 你是测试预设。\n",
    )
    .unwrap();
    let listed = rpc.call("preset/list", json!({})).await;
    assert!(
        listed.to_string().contains(&user_id),
        "写进用户层的预设不在列表里：{listed}"
    );

    // 项目层：写进那个项目的 `.dock/presets/<id>/`（模型新建预设的默认落点）。
    let project = project_dir("disk-project-preset");
    let project_id = format!("disk-proj-{tag}");
    let preset_dir = project.join(".dock").join("presets").join(&project_id);
    std::fs::create_dir_all(&preset_dir).unwrap();
    std::fs::write(
        preset_dir.join("agent.yml"),
        "name: 落盘项目预设\npersona: 你是项目预设。\n",
    )
    .unwrap();
    let started = rpc
        .call(
            "thread/start",
            json!({ "cwd": project.display().to_string(), "presetId": project_id }),
        )
        .await;
    assert!(
        started.get("error").is_none(),
        "项目层预设开不了会话：{started}"
    );
    assert_eq!(
        started["result"]["thread"]["presetId"],
        json!(project_id),
        "{started}"
    );
    // 列表按项目：带 cwd 才列得出项目层的，不带（进程 cwd）列不出。
    let scoped = rpc
        .call(
            "preset/list",
            json!({ "cwd": project.display().to_string() }),
        )
        .await;
    let item = scoped["result"]["presets"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["id"] == json!(project_id))
        .cloned()
        .unwrap_or_else(|| panic!("带 cwd 的列表里没有项目层预设：{scoped}"));
    assert_eq!(item["origin"], "project", "{item}");
    assert!(
        scoped.to_string().contains(&user_id),
        "用户层也要在：{scoped}"
    );
    let global = rpc.call("preset/list", json!({})).await;
    assert!(!global.to_string().contains(&project_id), "{global}");
}

/// 预设编辑器：`tool/catalog` 列可选工具（不含 MCP），`preset/get` 给整份定义，
/// `preset/update` 整份写回（名册增删、工具名单、人设），校验错误回 `invalid_params`；
/// 内置预设改完成覆盖层（`origin: user`、带文件路径），内置子代理删不掉。
#[tokio::test]
async fn preset_editor_reads_and_writes_the_whole_definition() {
    let _presets = presets_disk().await;
    let h = Harness::boot_with_pages().await;
    let ticket = h.pair_ticket().await;
    let mut rpc = Rpc::connect(h.addr, &ticket).await;
    let _ = rpc.call("initialize", json!({})).await;

    let catalog = rpc.call("tool/catalog", json!({})).await;
    let tools = catalog["result"]["tools"].as_array().unwrap().clone();
    assert!(!tools.is_empty(), "{catalog}");
    let first = tools[0]["name"].as_str().unwrap().to_string();
    assert!(
        tools
            .iter()
            .all(|t| t["summary"].is_string() && t["kind"].is_string()),
        "{catalog}"
    );
    // 配置时要能看清每个工具：完整描述 + 参数的 JSON Schema。
    assert!(
        tools.iter().all(|t| t["description"].is_string()
            && t["description"].as_str().unwrap().len() >= t["summary"].as_str().unwrap().len()
            && t["parameters"]["type"] == "object"),
        "{catalog}"
    );

    let made = rpc
        .call(
            "preset/create",
            json!({ "name": "研究员", "basedOn": "minimal" }),
        )
        .await;
    let id = made["result"]["preset"]["id"].as_str().unwrap().to_string();

    let body = json!({
        "name": "深度研究员",
        "description": "跨文档综合",
        "icon": "search",
        "order": 10,
        "persona": "你是研究员。",
        "replacePrompt": false,
        "tools": [first],
        "agents": [
            { "id": "web", "name": "网页", "description": "查网页", "persona": "只查网页",
              "tools": [first], "replacePrompt": false, "listings": true }
        ]
    });
    let saved = rpc
        .call("preset/update", json!({ "id": id, "preset": body }))
        .await;
    assert_eq!(saved["result"]["preset"]["label"], "深度研究员", "{saved}");

    let got = rpc.call("preset/get", json!({ "id": id })).await;
    let p = &got["result"]["preset"];
    assert_eq!(p["name"], "深度研究员", "{got}");
    assert_eq!(p["icon"], "search");
    assert_eq!(p["order"], 10);
    assert_eq!(p["persona"], "你是研究员。");
    assert_eq!(p["tools"], json!([first]));
    assert_eq!(p["agents"][0]["id"], "web");
    assert_eq!(p["agents"][0]["listings"], true);
    assert_eq!(p["agents"][0]["builtin"], false);
    assert!(p["path"].as_str().unwrap().ends_with("agent.yml"), "{got}");

    // 整份替换却没有提示词：拒，不写盘。
    let mut bad = body.clone();
    bad["replacePrompt"] = json!(true);
    bad["persona"] = json!(" ");
    let refused = rpc
        .call("preset/update", json!({ "id": id, "preset": bad }))
        .await;
    assert_eq!(
        refused["error"]["details"]["code"], "invalid_params",
        "{refused}"
    );
    let still = rpc.call("preset/get", json!({ "id": id })).await;
    assert_eq!(still["result"]["preset"]["persona"], "你是研究员。");

    // 内置预设：带内置子代理；删内置子代理被拒；原样保存变成用户层覆盖。
    let code = rpc.call("preset/get", json!({ "id": "code" })).await;
    let code = code["result"]["preset"].clone();
    assert_eq!(code["origin"], "shipped", "{code}");
    assert!(code["path"].is_null(), "没改过没有文件：{code}");
    let agents = code["agents"].as_array().unwrap().clone();
    assert!(agents.iter().all(|a| a["builtin"] == true), "{code}");
    let mut dropped = code.clone();
    dropped["agents"] = json!(agents[1..].to_vec());
    let refused = rpc
        .call("preset/update", json!({ "id": "code", "preset": dropped }))
        .await;
    assert!(refused.get("error").is_some(), "{refused}");
    let saved = rpc
        .call("preset/update", json!({ "id": "code", "preset": code }))
        .await;
    assert_eq!(saved["result"]["preset"]["origin"], "user", "{saved}");
    let restored = rpc.call("preset/delete", json!({ "id": "code" })).await;
    assert_eq!(restored["result"]["ok"], true, "恢复内置：{restored}");

    let missing = rpc.call("preset/get", json!({ "id": "nope" })).await;
    assert_eq!(missing["error"]["details"]["code"], "not_found");
    let _ = rpc.call("preset/delete", json!({ "id": id })).await;
}

/// 预设页的「创建」：`preset/create { preset }` 一次写下整份定义（含技能 / MCP / 插件 /
/// hooks / 开场示例）；校验不过回 `invalid_params`、列表不多一项；老客户端整份写回不带
/// 这些新字段时保持原样；`preset/list` 带开场示例；能力 `presetScopes`。
#[tokio::test]
async fn preset_create_writes_the_whole_definition_and_scopes_survive_old_clients() {
    let _presets = presets_disk().await;
    let h = Harness::boot_with_pages().await;
    let ticket = h.pair_ticket().await;
    let mut rpc = Rpc::connect(h.addr, &ticket).await;
    let init = rpc.call("initialize", json!({})).await;
    assert_eq!(
        init["result"]["capabilities"]["presetScopes"], true,
        "{init}"
    );
    let before = rpc.call("preset/list", json!({})).await["result"]["presets"]
        .as_array()
        .unwrap()
        .len();

    let body = json!({
        "name": "审查员",
        "description": "只读审代码",
        "icon": "shield",
        "persona": "你审代码。",
        "tools": ["read_file", "grep"],
        "skills": ["review-*"],
        "mcpServers": ["github"],
        "plugins": ["guard"],
        "hooks": false,
        "starters": ["审一下最新的提交", "  "],
        "agents": [
            { "id": "explore", "description": "只读找代码", "persona": "你只读。",
              "tools": ["read_file"], "readOnly": true }
        ]
    });
    for (field, wrong) in [
        ("name", json!(" ")),
        ("skills", json!(["*"])),
        ("hooks", json!("off")),
        ("starters", json!(["1", "2", "3", "4", "5", "6", "7"])),
    ] {
        let mut bad = body.clone();
        bad[field] = wrong;
        let refused = rpc.call("preset/create", json!({ "preset": bad })).await;
        assert!(refused.get("error").is_some(), "{field}: {refused}");
    }
    let still = rpc.call("preset/list", json!({})).await["result"]["presets"]
        .as_array()
        .unwrap()
        .len();
    assert_eq!(still, before, "校验不过不留半成品");

    let made = rpc.call("preset/create", json!({ "preset": body })).await;
    let id = made["result"]["preset"]["id"].as_str().unwrap().to_string();
    assert_eq!(
        made["result"]["preset"]["starters"],
        json!(["审一下最新的提交"]),
        "{made}"
    );
    let got = rpc.call("preset/get", json!({ "id": id })).await;
    let p = got["result"]["preset"].clone();
    assert_eq!(p["name"], "审查员", "{got}");
    assert_eq!(p["skills"], json!(["review-*"]));
    assert_eq!(p["mcpServers"], json!(["github"]));
    assert_eq!(p["plugins"], json!(["guard"]));
    assert_eq!(p["hooks"], false);
    assert_eq!(p["agents"][0]["readOnly"], true);
    let listed = rpc.call("preset/list", json!({})).await;
    let row = listed["result"]["presets"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["id"] == json!(id))
        .cloned()
        .unwrap();
    assert_eq!(row["starters"], json!(["审一下最新的提交"]), "{row}");

    // 老客户端：整份写回但不认识新字段。
    let old = json!({
        "name": "审查员 2", "description": "", "persona": "你审代码。", "tools": null,
        "agents": [ { "id": "explore", "persona": "你只读。", "readOnly": true } ]
    });
    let saved = rpc
        .call("preset/update", json!({ "id": id, "preset": old }))
        .await;
    assert!(saved.get("result").is_some(), "{saved}");
    let kept = rpc.call("preset/get", json!({ "id": id })).await;
    let k = &kept["result"]["preset"];
    assert_eq!(k["name"], "审查员 2");
    assert_eq!(k["skills"], json!(["review-*"]), "{kept}");
    assert_eq!(k["mcpServers"], json!(["github"]));
    assert_eq!(k["plugins"], json!(["guard"]));
    assert_eq!(k["hooks"], false);

    // 显式 `null`：回到「全部」/ 默认。
    let mut open = p.clone();
    for key in ["skills", "mcpServers", "plugins", "hooks"] {
        open[key] = Value::Null;
    }
    open["starters"] = json!([]);
    let _ = rpc
        .call("preset/update", json!({ "id": id, "preset": open }))
        .await;
    let cleared = rpc.call("preset/get", json!({ "id": id })).await;
    let c = &cleared["result"]["preset"];
    for key in ["skills", "mcpServers", "plugins", "hooks"] {
        assert!(c[key].is_null(), "{key}: {cleared}");
    }
    let _ = rpc.call("preset/delete", json!({ "id": id })).await;
}

/// 常驻工具：`residentTools` 写得进、读得回（预设和子代理各一份）；不带这个字段整份写回
/// 时保持原样（老客户端不清掉它）；写法不对回 `invalid_params`。`tool/catalog
/// {includeMcp:true}` 才带 MCP 行。
#[tokio::test]
async fn preset_resident_tools_round_trip_and_survive_old_clients() {
    let _presets = presets_disk().await;
    let h = Harness::boot_with_pages().await;
    let ticket = h.pair_ticket().await;
    let mut rpc = Rpc::connect(h.addr, &ticket).await;
    let _ = rpc.call("initialize", json!({})).await;

    let plain = rpc.call("tool/catalog", json!({})).await;
    let with_mcp = rpc
        .call("tool/catalog", json!({ "includeMcp": true }))
        .await;
    let rows = |v: &serde_json::Value| v["result"]["tools"].as_array().unwrap().len();
    assert!(rows(&with_mcp) >= rows(&plain), "{with_mcp}");
    assert!(
        plain["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .all(|t| t["kind"] != "mcp"),
        "{plain}"
    );

    let made = rpc
        .call(
            "preset/create",
            json!({ "name": "通用", "basedOn": "minimal" }),
        )
        .await;
    let id = made["result"]["preset"]["id"].as_str().unwrap().to_string();
    let body = json!({
        "name": "通用",
        "tools": ["read_file"],
        "residentTools": ["mcp_browser__*", "mcp_browser__*"],
        "agents": [
            { "id": "web", "name": "网页", "tools": ["read_file"],
              "residentTools": ["mcp_browser__browser_open"] }
        ]
    });
    let saved = rpc
        .call("preset/update", json!({ "id": id, "preset": body }))
        .await;
    assert!(saved.get("error").is_none(), "{saved}");
    let got = rpc.call("preset/get", json!({ "id": id })).await;
    let p = &got["result"]["preset"];
    assert_eq!(p["residentTools"], json!(["mcp_browser__*"]), "{got}");
    assert_eq!(
        p["agents"][0]["residentTools"],
        json!(["mcp_browser__browser_open"])
    );

    // 老客户端：拿 preset/get 的结果去掉 residentTools 整份写回。
    let mut old = p.clone();
    old.as_object_mut().unwrap().remove("residentTools");
    for a in old["agents"].as_array_mut().unwrap() {
        a.as_object_mut().unwrap().remove("residentTools");
    }
    let saved = rpc
        .call("preset/update", json!({ "id": id, "preset": old }))
        .await;
    assert!(saved.get("error").is_none(), "{saved}");
    let kept = rpc.call("preset/get", json!({ "id": id })).await;
    assert_eq!(
        kept["result"]["preset"]["residentTools"],
        json!(["mcp_browser__*"])
    );
    assert_eq!(
        kept["result"]["preset"]["agents"][0]["residentTools"],
        json!(["mcp_browser__browser_open"])
    );

    let mut bad = body.clone();
    bad["residentTools"] = json!(["*"]);
    let refused = rpc
        .call("preset/update", json!({ "id": id, "preset": bad }))
        .await;
    assert_eq!(
        refused["error"]["details"]["code"], "invalid_params",
        "{refused}"
    );
    let _ = rpc.call("preset/delete", json!({ "id": id })).await;
}

/// `keepAlive` 缺省**沿用已有**：老客户端（没这个开关）整份写回不会把常驻标记抹掉，
/// 显式传 `false` 才关掉。内置 `warden` 的「观」默认常驻，这条也守着。
#[tokio::test]
async fn preset_keep_alive_survives_old_clients() {
    let _presets = presets_disk().await;
    let h = Harness::boot_with_pages().await;
    let ticket = h.pair_ticket().await;
    let mut rpc = Rpc::connect(h.addr, &ticket).await;
    let _ = rpc.call("initialize", json!({})).await;

    // 内置 warden 的「观」是常驻角色。
    let shipped = rpc.call("preset/get", json!({ "id": "warden" })).await;
    let guan = shipped["result"]["preset"]["agents"]
        .as_array()
        .expect("warden agents")
        .iter()
        .find(|a| a["id"] == json!("观"))
        .expect("warden has 观")
        .clone();
    assert_eq!(guan["keepAlive"], json!(true), "{shipped}");

    let made = rpc
        .call(
            "preset/create",
            json!({ "name": "通用", "basedOn": "minimal" }),
        )
        .await;
    let id = made["result"]["preset"]["id"].as_str().unwrap().to_string();
    let body = json!({
        "name": "通用",
        "tools": ["read_file"],
        "agents": [
            { "id": "obs", "name": "观察", "tools": ["read_file"], "keepAlive": true }
        ]
    });
    let saved = rpc
        .call("preset/update", json!({ "id": id, "preset": body }))
        .await;
    assert!(saved.get("error").is_none(), "{saved}");
    let got = rpc.call("preset/get", json!({ "id": id })).await;
    assert_eq!(
        got["result"]["preset"]["agents"][0]["keepAlive"],
        json!(true),
        "{got}"
    );

    // 老客户端：整份写回但不带 keepAlive。
    let mut old = got["result"]["preset"].clone();
    for a in old["agents"].as_array_mut().unwrap() {
        a.as_object_mut().unwrap().remove("keepAlive");
    }
    let saved = rpc
        .call("preset/update", json!({ "id": id, "preset": old }))
        .await;
    assert!(saved.get("error").is_none(), "{saved}");
    let kept = rpc.call("preset/get", json!({ "id": id })).await;
    assert_eq!(
        kept["result"]["preset"]["agents"][0]["keepAlive"],
        json!(true),
        "老客户端不该抹掉常驻标记: {kept}"
    );

    // 显式关掉才真的关。
    let mut off = kept["result"]["preset"].clone();
    off["agents"][0]["keepAlive"] = json!(false);
    let saved = rpc
        .call("preset/update", json!({ "id": id, "preset": off }))
        .await;
    assert!(saved.get("error").is_none(), "{saved}");
    let after = rpc.call("preset/get", json!({ "id": id })).await;
    assert_eq!(
        after["result"]["preset"]["agents"][0]["keepAlive"],
        json!(false),
        "{after}"
    );
    let _ = rpc.call("preset/delete", json!({ "id": id })).await;
}

/// 用户层有一份**升级前落盘**的角色文件（那时还没有 `keep_alive` 键）→ 常驻标记
/// 要沿用内置的 true，不能被整份替换抹掉。
#[tokio::test]
async fn an_old_user_layer_role_file_keeps_the_built_in_keep_alive() {
    let _presets = presets_disk().await;
    isolated_home();
    let home = std::path::PathBuf::from(std::env::var("DOCK_HOME").unwrap());
    let dir = home.join("presets").join("warden").join("agents");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("观.yml"),
        "name: 观\ndescription: 升级前落盘的一份角色文件\npersona: 旧人设\ntools:\n  - read_file\n",
    )
    .unwrap();

    let h = Harness::boot_with_pages().await;
    let ticket = h.pair_ticket().await;
    let mut rpc = Rpc::connect(h.addr, &ticket).await;
    let _ = rpc.call("initialize", json!({})).await;
    let got = rpc.call("preset/get", json!({ "id": "warden" })).await;
    let guan = got["result"]["preset"]["agents"]
        .as_array()
        .expect("warden agents")
        .iter()
        .find(|a| a["id"] == json!("观"))
        .expect("warden has 观")
        .clone();
    assert_eq!(
        guan["keepAlive"],
        json!(true),
        "旧的用户层角色文件不该抹掉内置的常驻标记: {got}"
    );
    std::fs::remove_dir_all(home.join("presets").join("warden")).ok();
}

/// AI 辅助写预设（起草 / 润色 / 推荐工具 / 侧聊）已经删掉：四个方法都是未知方法，
/// 老客户端调到会拿到 -32601，而不是悄悄采样一次。
#[tokio::test]
async fn preset_assist_methods_are_gone() {
    let h = Harness::boot_with_pages().await;
    let ticket = h.pair_ticket().await;
    let mut rpc = Rpc::connect(h.addr, &ticket).await;
    let _ = rpc.call("initialize", json!({})).await;
    for method in [
        "preset/draft",
        "preset/rewrite",
        "preset/suggestTools",
        "preset/ask",
    ] {
        let got = rpc.call(method, json!({ "description": "x" })).await;
        assert_eq!(got["error"]["code"], -32601, "{method}: {got}");
    }
}

/// 关着的会话落在别的目录（GUI 每个项目一个 cwd）：改名、删除要按名册找，
/// 不能只看第 1 页那个目录的历史。
#[tokio::test]
async fn closed_threads_in_other_dirs_can_be_renamed_and_deleted() {
    let h = Harness::boot_with_pages().await;
    let ticket = h.pair_ticket().await;
    let mut rpc = Rpc::connect(h.addr, &ticket).await;
    let _ = rpc.call("initialize", json!({})).await;

    let dir = project_dir("edit-elsewhere");
    let started = rpc
        .call("thread/start", json!({ "cwd": dir.display().to_string() }))
        .await;
    let id = started["result"]["thread"]["id"]
        .as_str()
        .unwrap()
        .to_string();
    let _ = rpc
        .call("thread/subscribe", json!({ "threadId": id }))
        .await;
    let _ = rpc
        .call(
            "turn/start",
            json!({ "threadId": id, "message": "别处的会话" }),
        )
        .await;
    rpc.wait_notification("turn/completed", Duration::from_secs(5))
        .await;
    let closed = rpc.call("thread/close", json!({ "threadId": id })).await;
    assert_eq!(closed["result"]["ok"], true, "{closed}");

    let listed_title = |listed: &Value| -> Option<String> {
        listed["result"]["threads"]
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["id"] == json!(id))
            .map(|t| t["title"].as_str().unwrap_or("").to_string())
    };

    let renamed = rpc
        .call(
            "thread/rename",
            json!({ "threadId": id, "title": "改过的名字" }),
        )
        .await;
    assert!(renamed.get("error").is_none(), "{renamed}");
    assert_eq!(renamed["result"]["thread"]["title"], "改过的名字");
    let listed = rpc.call("thread/list", json!({ "scope": "all" })).await;
    assert_eq!(
        listed_title(&listed).as_deref(),
        Some("改过的名字"),
        "{listed}"
    );

    let deleted = rpc.call("thread/delete", json!({ "threadId": id })).await;
    assert_eq!(deleted["result"]["ok"], true, "{deleted}");
    let listed = rpc.call("thread/list", json!({ "scope": "all" })).await;
    assert_eq!(listed_title(&listed), None, "删了还在：{listed}");

    let again = rpc.call("thread/delete", json!({ "threadId": id })).await;
    assert_eq!(again["error"]["details"]["code"], "not_found", "{again}");
}

/// 关着的会话不用先 `thread/open`：发消息、改设置、订阅都按需开页；停止和队列回
/// 空结果、不开页；应答请求仍回 `thread_not_open`；认不得的 id 是 `not_found`。
#[tokio::test]
async fn closed_threads_open_on_demand() {
    let h = Harness::boot_with_pages().await;
    let ticket = h.pair_ticket().await;
    let mut rpc = Rpc::connect(h.addr, &ticket).await;
    let _ = rpc.call("initialize", json!({})).await;

    let dir = project_dir("on-demand");
    let started = rpc
        .call("thread/start", json!({ "cwd": dir.display().to_string() }))
        .await;
    let id = started["result"]["thread"]["id"]
        .as_str()
        .unwrap()
        .to_string();
    let _ = rpc
        .call("thread/subscribe", json!({ "threadId": id }))
        .await;
    let _ = rpc
        .call("turn/start", json!({ "threadId": id, "message": "第一句" }))
        .await;
    rpc.wait_notification("turn/completed", Duration::from_secs(5))
        .await;
    let closed = rpc.call("thread/close", json!({ "threadId": id })).await;
    assert_eq!(closed["result"]["ok"], true, "{closed}");

    let is_open = |listed: &Value| -> bool {
        listed["result"]["threads"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["id"] == json!(id) && t["open"] == true)
    };

    // 停止、队列：关着的页没有这些，回空结果，也不开页。
    let cancel = rpc.call("turn/cancel", json!({ "threadId": id })).await;
    assert_eq!(cancel["result"]["cancelled"], false, "{cancel}");
    let queue = rpc.call("turn/queue/list", json!({ "threadId": id })).await;
    assert_eq!(queue["result"]["items"], json!([]), "{queue}");
    let removed = rpc
        .call(
            "turn/queue/remove",
            json!({ "threadId": id, "queueId": "1" }),
        )
        .await;
    assert_eq!(removed["result"]["removed"], false, "{removed}");
    let answer = rpc
        .call(
            "interaction/respond",
            json!({ "threadId": id, "answers": [] }),
        )
        .await;
    assert_eq!(
        answer["error"]["details"]["code"], "thread_not_open",
        "{answer}"
    );
    let listed = rpc.call("thread/list", json!({ "scope": "all" })).await;
    assert!(!is_open(&listed), "这些不该开页：{listed}");

    // 改设置：先开页再改，改的是这一页。
    let set = rpc
        .call(
            "thread/model/set",
            json!({ "threadId": id, "modelId": "on-demand" }),
        )
        .await;
    assert!(set.get("error").is_none(), "{set}");
    let listed = rpc.call("thread/list", json!({ "scope": "all" })).await;
    assert!(is_open(&listed), "改设置该开页：{listed}");
    let env = rpc
        .call("thread/environment/get", json!({ "threadId": id }))
        .await;
    assert_eq!(env["result"]["model"]["id"], "on-demand", "{env}");

    // 关掉后直接订阅 + 发消息：接着原来的对话跑，推送照常到。
    let _ = rpc.call("thread/close", json!({ "threadId": id })).await;
    let sub = rpc
        .call("thread/subscribe", json!({ "threadId": id }))
        .await;
    assert_eq!(sub["result"]["ok"], true, "{sub}");
    let turn = rpc
        .call("turn/start", json!({ "threadId": id, "message": "第二句" }))
        .await;
    assert_eq!(turn["result"]["threadId"], json!(id), "{turn}");
    let done = rpc
        .wait_notification("turn/completed", Duration::from_secs(5))
        .await;
    assert_eq!(done["params"]["threadId"], json!(id), "{done}");
    let history = rpc.call("thread/history", json!({ "threadId": id })).await;
    let text = history.to_string();
    assert!(
        text.contains("第一句") && text.contains("第二句"),
        "{history}"
    );
    let listed = rpc.call("thread/list", json!({ "scope": "all" })).await;
    let pages = listed["result"]["threads"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|t| t["id"] == json!(id))
        .count();
    assert_eq!(pages, 1, "同一个会话只开一页：{listed}");

    let unknown = rpc
        .call(
            "turn/start",
            json!({ "threadId": "no-such-thread", "message": "x" }),
        )
        .await;
    assert_eq!(
        unknown["error"]["details"]["code"], "not_found",
        "{unknown}"
    );
}

/// 多线程：在一个目录开一页 → 在那一页跑一轮（只推给它的订阅，不进 `live`）→
/// 设置按页 → 关页后不能再发 → 从磁盘重新打开，对话还在。
#[tokio::test]
async fn threads_open_run_close_and_reopen_per_page() {
    let h = Harness::boot_with_pages().await;
    let ticket = h.pair_ticket().await;
    let mut rpc = Rpc::connect(h.addr, &ticket).await;
    let init = rpc.call("initialize", json!({})).await;
    assert_eq!(init["result"]["capabilities"]["openThreads"], true);

    let dir = project_dir("a");
    let started = rpc
        .call("thread/start", json!({ "cwd": dir.display().to_string() }))
        .await;
    let id = started["result"]["thread"]["id"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(!id.is_empty() && id != "live", "{started}");
    assert_eq!(
        started["result"]["thread"]["cwd"],
        dir.display().to_string()
    );

    let listed = rpc.call("thread/list", json!({ "scope": "all" })).await;
    let threads = listed["result"]["threads"].as_array().unwrap().clone();
    assert!(
        threads
            .iter()
            .any(|t| t["alias"] == "live" && t["open"] == true),
        "{listed}"
    );
    assert!(
        threads
            .iter()
            .any(|t| t["id"] == json!(id) && t["open"] == true),
        "{listed}"
    );

    let sub = rpc
        .call("thread/subscribe", json!({ "threadId": id }))
        .await;
    assert_eq!(sub["result"]["ok"], true, "{sub}");
    let turn = rpc
        .call(
            "turn/start",
            json!({ "threadId": id, "message": "A 页的话" }),
        )
        .await;
    assert_eq!(turn["result"]["threadId"], json!(id), "{turn}");
    let said = rpc
        .wait_notification("item/user_message", Duration::from_secs(5))
        .await;
    assert_eq!(said["params"]["threadId"], json!(id), "{said}");
    // 一轮跑完（`LoopHandle` 发 `session/turn-end`）才有 turn/completed，且只一次。
    let done = rpc
        .wait_notification("turn/completed", Duration::from_secs(5))
        .await;
    assert_eq!(done["params"]["threadId"], json!(id), "{done}");
    assert_eq!(done["params"]["turnId"], said["params"]["turnId"], "{done}");

    let live = rpc
        .call("thread/history", json!({ "threadId": "live" }))
        .await;
    assert!(
        !live.to_string().contains("A 页的话"),
        "不该进 live：{live}"
    );

    rpc.call(
        "thread/model/set",
        json!({ "threadId": id, "modelId": "only-a" }),
    )
    .await;
    let env_a = rpc
        .call("thread/environment/get", json!({ "threadId": id }))
        .await;
    let env_live = rpc
        .call("thread/environment/get", json!({ "threadId": "live" }))
        .await;
    assert_eq!(env_a["result"]["model"]["id"], "only-a");
    assert_ne!(env_live["result"]["model"]["id"], "only-a", "设置按页");

    let closed = rpc.call("thread/close", json!({ "threadId": id })).await;
    assert_eq!(closed["result"]["ok"], true, "{closed}");
    // 发消息会按需开页（见 `closed_threads_open_on_demand`）；应答请求不会。
    let refused = rpc
        .call(
            "permission/resolve",
            json!({ "threadId": id, "decision": "approve" }),
        )
        .await;
    assert_eq!(refused["error"]["details"]["code"], "thread_not_open");
    let live_close = rpc
        .call("thread/close", json!({ "threadId": "live" }))
        .await;
    assert!(
        live_close.get("error").is_some(),
        "第 1 页关不掉：{live_close}"
    );

    // 关着的会话也回放成事件（以前只有纯文本 messages），每轮都收了尾。
    let methods = |h: &Value| -> Vec<String> {
        h["result"]["events"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["method"].as_str().unwrap_or("").to_string())
            .collect()
    };
    let closed_history = rpc.call("thread/history", json!({ "threadId": id })).await;
    let closed_methods = methods(&closed_history);
    assert!(
        closed_methods.iter().any(|m| m == "item/user_message"),
        "{closed_history}"
    );
    assert_eq!(
        closed_methods.last().map(String::as_str),
        Some("turn/completed"),
        "{closed_methods:?}"
    );

    let reopened = rpc.call("thread/open", json!({ "threadId": id })).await;
    assert_eq!(reopened["result"]["thread"]["id"], json!(id), "{reopened}");
    let history = rpc.call("thread/history", json!({ "threadId": id })).await;
    assert!(history.to_string().contains("A 页的话"), "{history}");
    // 重开时按落盘重建投影：最后一轮不能挂着（以前只有 turn/started）。
    assert_eq!(
        methods(&history).last().map(String::as_str),
        Some("turn/completed"),
        "{history}"
    );

    let workspaces = rpc.call("workspace/list", json!({ "scope": "all" })).await;
    assert!(
        workspaces.to_string().contains(&dir.display().to_string()),
        "{workspaces}"
    );
}

/// `thread/start { presetId }` 只在新页切预设（第 1 页不动），列表里带出来；关页
/// 后从磁盘名册读回来的也是它。不存在的预设直接拒，不留空页。
#[tokio::test]
async fn thread_start_with_preset_is_per_page_and_listed() {
    let h = Harness::boot_with_pages().await;
    let ticket = h.pair_ticket().await;
    let mut rpc = Rpc::connect(h.addr, &ticket).await;
    rpc.call("initialize", json!({})).await;
    let root_preset = h
        .ctx
        .require::<AgentPresets>(AGENT_PRESETS)
        .unwrap()
        .current_id();
    let other = if root_preset == "warden" {
        "minimal"
    } else {
        "warden"
    };

    let dir = project_dir("preset");
    let started = rpc
        .call(
            "thread/start",
            json!({ "cwd": dir.display().to_string(), "presetId": other }),
        )
        .await;
    let thread = &started["result"]["thread"];
    assert_eq!(thread["presetId"], other, "{started}");
    let id = thread["id"].as_str().unwrap().to_string();

    let listed = rpc.call("thread/list", json!({ "scope": "all" })).await;
    let threads = listed["result"]["threads"].as_array().unwrap().clone();
    let find = |key: &str, val: &str| {
        threads
            .iter()
            .find(|t| t[key] == val)
            .unwrap_or_else(|| panic!("{listed}"))
            .clone()
    };
    assert_eq!(find("id", &id)["presetId"], other);
    assert_eq!(
        find("alias", "live")["presetId"],
        json!(root_preset),
        "第 1 页不动"
    );

    // 跑一轮让它落盘，关掉后名册里读回预设。
    rpc.call("thread/subscribe", json!({ "threadId": id }))
        .await;
    rpc.call("turn/start", json!({ "threadId": id, "message": "预设页" }))
        .await;
    rpc.wait_notification("item/user_message", Duration::from_secs(5))
        .await;
    rpc.call("thread/close", json!({ "threadId": id })).await;
    let listed = rpc.call("thread/list", json!({ "scope": "all" })).await;
    let closed = listed["result"]["threads"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["id"] == json!(id))
        .cloned()
        .unwrap_or_else(|| panic!("{listed}"));
    assert_eq!(closed["open"], false, "{closed}");
    assert_eq!(closed["presetId"], other, "{closed}");

    // 预设跟着会话走：重新打开，这一页用的还是创建时选的，不是开它的那一页的。
    let reopened = rpc.call("thread/open", json!({ "threadId": id })).await;
    assert_eq!(
        reopened["result"]["thread"]["presetId"], other,
        "{reopened}"
    );
    rpc.call("thread/close", json!({ "threadId": id })).await;

    // 给新会话选预设不改全局默认：下次启动 / 新开的页仍是原来的。
    let roster_yml = std::fs::read_to_string(
        std::path::PathBuf::from(std::env::var("DOCK_HOME").unwrap())
            .join("presets")
            .join("roster.yml"),
    )
    .unwrap_or_default();
    assert!(!roster_yml.contains(other), "默认预设被改了：{roster_yml}");

    let before = rpc.call("thread/list", json!({ "scope": "all" })).await;
    let bad = rpc
        .call(
            "thread/start",
            json!({ "cwd": dir.display().to_string(), "presetId": "no-such-preset" }),
        )
        .await;
    assert!(bad.get("error").is_some(), "{bad}");
    let after = rpc.call("thread/list", json!({ "scope": "all" })).await;
    let open = |v: &Value| {
        v["result"]["threads"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|t| t["open"] == true)
            .count()
    };
    assert_eq!(open(&before), open(&after), "不该留下空页");
}

/// `preset/list`：新对话页选预设。内置四个都在、顺序和 TUI 一样从「编码」开始，
/// `defaultId` 是不带 `presetId` 开新会话时用的那个；列出来的 id 能直接拿去开会话。
#[tokio::test]
async fn preset_list_feeds_thread_start() {
    let _presets = presets_disk().await;
    let h = Harness::boot_with_pages().await;
    let ticket = h.pair_ticket().await;
    let mut rpc = Rpc::connect(h.addr, &ticket).await;
    let init = rpc.call("initialize", json!({})).await;
    assert_eq!(init["result"]["capabilities"]["presets"], true, "{init}");

    let listed = rpc.call("preset/list", json!({})).await;
    let presets = listed["result"]["presets"].as_array().unwrap().clone();
    let ids: Vec<&str> = presets.iter().filter_map(|p| p["id"].as_str()).collect();
    for id in ["code", "minimal", "cordis", "warden"] {
        assert!(ids.contains(&id), "{listed}");
    }
    assert_eq!(ids[0], "code", "{listed}");
    let warden = presets.iter().find(|p| p["id"] == "warden").unwrap();
    assert_eq!(warden["origin"], "shipped", "{warden}");
    assert_eq!(warden["available"], true, "{warden}");
    assert!(!warden["label"].as_str().unwrap().is_empty(), "{warden}");
    let default = listed["result"]["defaultId"].as_str().unwrap();
    assert!(ids.contains(&default), "{listed}");

    let dir = project_dir("preset-list");
    let started = rpc
        .call(
            "thread/start",
            json!({ "cwd": dir.display().to_string(), "presetId": ids[1] }),
        )
        .await;
    assert_eq!(started["result"]["thread"]["presetId"], ids[1], "{started}");
}

/// `browser/view/*` 的错误路径（不需要 Chrome）：会话还没开标签页回 `no_tab`；
/// 视图 id 不对回 `not_found`；缺 viewId 回 `invalid_params`；没鉴权的连接用不了。
#[tokio::test]
async fn browser_view_errors_without_a_tab() {
    let h = Harness::boot().await;
    let ticket = h.pair_ticket().await;
    let mut rpc = Rpc::connect(h.addr, &ticket).await;
    let init = rpc.call("initialize", json!({})).await;
    assert_eq!(
        init["result"]["capabilities"]["browserView"], true,
        "{init}"
    );

    let opened = rpc.call("browser/view/open", json!({})).await;
    assert_eq!(opened["error"]["details"]["code"], "no_tab", "{opened}");
    let input = rpc
        .call(
            "browser/view/input",
            json!({ "viewId": "nope", "event": { "type": "text", "text": "x" } }),
        )
        .await;
    assert_eq!(input["error"]["details"]["code"], "not_found", "{input}");
    let missing = rpc.call("browser/view/close", json!({})).await;
    assert_eq!(
        missing["error"]["details"]["code"], "invalid_params",
        "{missing}"
    );
    assert_eq!(
        init["result"]["capabilities"]["browserTabs"], true,
        "{init}"
    );
    let tab = rpc
        .call(
            "browser/view/tab",
            json!({ "viewId": "nope", "action": "switch", "targetId": "T" }),
        )
        .await;
    assert_eq!(tab["error"]["details"]["code"], "not_found", "{tab}");
    let tab = rpc
        .call("browser/view/tab", json!({ "action": "new" }))
        .await;
    assert_eq!(tab["error"]["details"]["code"], "invalid_params", "{tab}");

    let (mut stranger, _) = Rpc::connect_as(h.addr, "bogus", PAGE_ORIGIN).await;
    let refused = stranger.call("browser/view/open", json!({})).await;
    assert_eq!(
        refused["error"]["details"]["code"], "unauthenticated",
        "{refused}"
    );
}

/// 面板跟随与替会话开页（不需要 Chrome）：能力位在；`url` 开页要经浏览器 MCP，没连上回
/// `browser_unavailable`（不是 `no_tab`）；视口参数不合法回 `invalid_params`；`resize`
/// 认不得的视图回 `not_found`。
#[tokio::test]
async fn browser_view_url_and_viewport_errors() {
    let h = Harness::boot().await;
    let ticket = h.pair_ticket().await;
    let mut rpc = Rpc::connect(h.addr, &ticket).await;
    let init = rpc.call("initialize", json!({})).await;
    assert_eq!(
        init["result"]["capabilities"]["browserViewport"], true,
        "{init}"
    );

    let opened = rpc
        .call("browser/view/open", json!({ "url": "example.com" }))
        .await;
    assert_eq!(
        opened["error"]["details"]["code"], "browser_unavailable",
        "{opened}"
    );
    let bad_viewport = rpc
        .call("browser/view/open", json!({ "viewport": { "width": 10 } }))
        .await;
    assert_eq!(
        bad_viewport["error"]["details"]["code"], "invalid_params",
        "{bad_viewport}"
    );
    let empty_viewport = rpc
        .call("browser/view/open", json!({ "viewport": {} }))
        .await;
    assert_eq!(
        empty_viewport["error"]["details"]["code"], "invalid_params",
        "{empty_viewport}"
    );
    let resize = rpc
        .call(
            "browser/view/resize",
            json!({ "viewId": "nope", "width": 800, "height": 600 }),
        )
        .await;
    assert_eq!(resize["error"]["details"]["code"], "not_found", "{resize}");
    // 只换静止帧倍数（不改页面尺寸）也是合法的 resize。
    let scale_only = rpc
        .call(
            "browser/view/resize",
            json!({ "viewId": "nope", "deviceScaleFactor": 2 }),
        )
        .await;
    assert_eq!(
        scale_only["error"]["details"]["code"], "not_found",
        "{scale_only}"
    );
    let nothing = rpc
        .call("browser/view/resize", json!({ "viewId": "nope" }))
        .await;
    assert_eq!(
        nothing["error"]["details"]["code"], "invalid_params",
        "{nothing}"
    );
}

/// cua-driver 的结果并进工具文本时截到 8KB：`"key": [...]` 里截断之前完整的那些对象。
fn objects_after(text: &str, key: &str) -> Vec<Value> {
    let Some(at) = text.find(&format!("\"{key}\"")) else {
        return Vec::new();
    };
    let Some(open) = text[at..].find('[') else {
        return Vec::new();
    };
    let mut rest = &text[at + open + 1..];
    let mut out = Vec::new();
    loop {
        rest = rest.trim_start_matches(|c: char| c.is_whitespace() || c == ',');
        if !rest.starts_with('{') {
            return out;
        }
        let mut stream = serde_json::Deserializer::from_str(rest).into_iter::<Value>();
        match stream.next() {
            Some(Ok(v)) => {
                out.push(v);
                rest = &rest[stream.byte_offset()..];
            }
            _ => return out,
        }
    }
}

/// 工具文本里 `"key": 数字` 的第一个值。
fn number_after(text: &str, key: &str) -> Option<i64> {
    let at = text.find(&format!("\"{key}\""))? + key.len() + 2;
    let rest = text[at..].trim_start_matches(|c: char| c == ':' || c.is_whitespace());
    let end = rest
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(rest.len());
    rest[..end].parse().ok()
}

/// 真 cua-driver（macOS，要辅助功能 + 屏幕录制权限；会在后台开一个计算器）：agent 按了
/// 计算器的「1」之后，桌面画面推计算器的帧，再推一次光标——落在「1」的中心（窗口里的
/// 相对位置），动作是 `click`。
#[tokio::test]
#[ignore = "needs cua-driver with Accessibility + Screen Recording; launches Calculator"]
async fn desktop_view_follows_the_agent_cursor() {
    isolated_home();
    // 测试进程默认关掉内置 cua-driver 行；这里按 PATH 找真的那个。
    let Some(driver) = dock_base::cua::discover_with(
        None,
        std::env::var_os("PATH"),
        std::env::var_os("HOME").map(std::path::PathBuf::from),
    ) else {
        eprintln!("skip: cua-driver not installed");
        return;
    };
    std::env::set_var("DOCK_CUA_DRIVER", &driver);
    let h = Harness::boot().await;
    let ticket = h.pair_ticket().await;
    let mut rpc = Rpc::connect(h.addr, &ticket).await;
    rpc.call("initialize", json!({})).await;

    let mcp = h.ctx.require::<Mcp>(MCP).unwrap();
    let call = |tool: &'static str, args: Value| {
        let mcp = mcp.clone();
        let ctx = h.ctx.clone();
        async move {
            let out = mcp.call_as(&ctx, "cua-driver", tool, args).await.unwrap();
            assert!(!out.is_error, "{tool}: {}", out.content);
            out.content
        }
    };
    // MCP 客户端连上 cua-driver 要一会儿。
    let mut launched = None;
    for _ in 0..40 {
        let out = mcp
            .call_as(
                &h.ctx,
                "cua-driver",
                "launch_app",
                json!({ "bundle_id": "com.apple.calculator" }),
            )
            .await;
        if let Ok(out) = out {
            if !out.is_error {
                launched = number_after(&out.content, "pid");
                break;
            }
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    let pid = launched.expect("cua-driver connects");
    tokio::time::sleep(Duration::from_millis(1500)).await;
    let windows = objects_after(
        &call("list_windows", json!({ "pid": pid })).await,
        "windows",
    );
    let window_id = windows[0]["window_id"].as_i64().unwrap();
    let elements = objects_after(
        &call(
            "get_window_state",
            json!({ "pid": pid, "window_id": window_id, "query": "1" }),
        )
        .await,
        "elements",
    );
    let one = elements
        .into_iter()
        .find(|e| e["label"] == "1")
        .expect("button 1");

    let opened = rpc
        .call("desktop/view/open", json!({ "maxDimension": 640 }))
        .await;
    assert!(opened["result"]["viewId"].is_string(), "{opened}");

    // agent 按下「1」：真点一下，再照 agent 的样子记进会话日志。
    let args = json!({ "pid": pid, "window_id": window_id, "element_token": one["element_token"] });
    call("click", args.clone()).await;
    h.ctx
        .require::<Sessions>(SESSIONS)
        .unwrap()
        .append(LogEvent::ToolExecute {
            id: "click-1".into(),
            name: "use_tool".into(),
            arguments: json!({ "tool_name": "mcp_cua-driver__click", "tool_input": args })
                .to_string(),
            content: String::new(),
            images: Vec::new(),
            is_error: false,
        });

    // 开画面时还没有 agent 的窗口，先推的是最前面的窗口；等到计算器那一帧。
    let frame = loop {
        let frame = rpc
            .wait_notification("desktop/view/frame", Duration::from_secs(10))
            .await;
        if frame["params"]["window"]["pid"] == pid {
            break frame;
        }
    };
    assert_eq!(
        frame["params"]["source"], "agent",
        "{}",
        frame["params"]["window"]
    );
    let cursor = rpc
        .wait_notification("desktop/view/cursor", Duration::from_secs(10))
        .await;
    let p = &cursor["params"];
    assert_eq!(p["action"], "click", "{p}");
    assert_eq!(p["windowId"], window_id, "{p}");
    let bounds = &frame["params"]["window"]["bounds"];
    let frame_of = |k: &str| one["frame"][k].as_f64().unwrap();
    let expect_x = (frame_of("x") + frame_of("w") / 2.0 - bounds["x"].as_f64().unwrap())
        / bounds["width"].as_f64().unwrap();
    let expect_y = (frame_of("y") + frame_of("h") / 2.0 - bounds["y"].as_f64().unwrap())
        / bounds["height"].as_f64().unwrap();
    assert!(
        (p["x"].as_f64().unwrap() - expect_x).abs() < 0.03
            && (p["y"].as_f64().unwrap() - expect_y).abs() < 0.03,
        "cursor {p} vs button center ({expect_x}, {expect_y})"
    );

    // 收拾：⌘Q 退出这个计算器（和 agent 平时关应用一样，不强杀）。
    call(
        "hotkey",
        json!({ "pid": pid, "window_id": window_id, "keys": ["cmd", "q"] }),
    )
    .await;
}

/// 真 cua-driver 冒烟：同一会话连发多次 `desktop/view/open`（GUI 开发模式下 StrictMode 双挂载
/// 就是这样），客户端像 GUI 一样把先发的关掉——最后发的那个必须还活着、接着出帧。
/// 注意：这里 cua-driver 基本按先来先完成，「旧 open 晚做完、把新的顶掉」的竞态造不出来
/// （GUI 里实测出现过），排序本身由 `desktop_view` 的单元测试 `only_the_last_received_open_counts` 管。
#[tokio::test]
#[ignore = "needs cua-driver with Screen Recording"]
async fn desktop_view_concurrent_opens_keep_the_latest() {
    isolated_home();
    let Some(driver) = dock_base::cua::discover_with(
        None,
        std::env::var_os("PATH"),
        std::env::var_os("HOME").map(std::path::PathBuf::from),
    ) else {
        eprintln!("skip: cua-driver not installed");
        return;
    };
    std::env::set_var("DOCK_CUA_DRIVER", &driver);
    let h = Harness::boot().await;
    let ticket = h.pair_ticket().await;
    let mut rpc = Rpc::connect(h.addr, &ticket).await;
    rpc.call("initialize", json!({})).await;
    // MCP 客户端连上 cua-driver 要一会儿。
    for _ in 0..40 {
        let probe = rpc
            .call("desktop/view/open", json!({ "maxDimension": 320 }))
            .await;
        if let Some(id) = probe["result"]["viewId"].as_str() {
            rpc.call("desktop/view/close", json!({ "viewId": id }))
                .await;
            break;
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }

    for round in 0..6 {
        // 一口气发 8 个：并发越多，旧 open 晚做完的机会越大。
        let mut ids = Vec::new();
        for _ in 0..8 {
            ids.push(
                rpc.send("desktop/view/open", json!({ "maxDimension": 320 }))
                    .await,
            );
        }
        let (replies, _) = rpc.collect(&ids, Duration::from_secs(20)).await;
        let last = ids[ids.len() - 1];
        let live = replies[&last]["result"]["viewId"]
            .as_str()
            .unwrap_or_else(|| panic!("round {round}: 最后发的 open 要成功：{replies:?}"))
            .to_string();
        for id in &ids[..ids.len() - 1] {
            match replies[id]["result"]["viewId"].as_str() {
                // 先发的也成功了（它先做完、随后被顶掉）：GUI 会把它关掉。
                Some(stale) => {
                    rpc.call("desktop/view/close", json!({ "viewId": stale }))
                        .await;
                }
                None => assert_eq!(
                    replies[id]["error"]["details"]["code"], "superseded",
                    "round {round}: {replies:?}"
                ),
            }
        }
        loop {
            let frame = rpc
                .wait_notification("desktop/view/frame", Duration::from_secs(5))
                .await;
            if frame["params"]["viewId"] == live.as_str() {
                break;
            }
        }
        rpc.call("desktop/view/close", json!({ "viewId": live }))
            .await;
    }
}

/// 桌面实时画面（不需要 cua-driver）：能力位在；驱动没连上 `open` 直接回
/// `driver_unavailable`，不先给一个马上就死的 viewId；`close` 缺 viewId 回 `invalid_params`。
#[tokio::test]
async fn desktop_view_errors_without_a_driver() {
    let h = Harness::boot().await;
    let ticket = h.pair_ticket().await;
    let mut rpc = Rpc::connect(h.addr, &ticket).await;
    let init = rpc.call("initialize", json!({})).await;
    assert_eq!(
        init["result"]["capabilities"]["desktopView"], true,
        "{init}"
    );
    assert_eq!(
        init["result"]["capabilities"]["desktopControl"], true,
        "{init}"
    );

    let opened = rpc.call("desktop/view/open", json!({})).await;
    assert_eq!(
        opened["error"]["details"]["code"], "driver_unavailable",
        "{opened}"
    );
    let missing = rpc.call("desktop/view/close", json!({})).await;
    assert_eq!(
        missing["error"]["details"]["code"], "invalid_params",
        "{missing}"
    );
    let unknown = rpc
        .call("desktop/view/close", json!({ "viewId": "nope" }))
        .await;
    assert_eq!(
        unknown["error"]["details"]["code"], "not_found",
        "{unknown}"
    );
    // 配对来的网页可以申请看画面（没有驱动就是 driver_unavailable），
    // 但不能列窗口、钉住或往本机打点击和按键。
    let windows = rpc.call("desktop/view/windows", json!({})).await;
    assert_eq!(
        windows["error"]["details"]["code"], "forbidden",
        "{windows}"
    );
    let input = rpc
        .call(
            "desktop/view/input",
            json!({ "viewId": "nope", "event": { "type": "click", "x": 1, "y": 1 } }),
        )
        .await;
    assert_eq!(input["error"]["details"]["code"], "forbidden", "{input}");
    let pin = rpc
        .call("desktop/view/pin", json!({ "viewId": "nope", "pid": 1 }))
        .await;
    assert_eq!(pin["error"]["details"]["code"], "forbidden", "{pin}");
}

/// 真 Chrome：agent（这里直接用浏览器 MCP 的 hub）给第 1 页开了标签页 → 客户端
/// `browser/view/open` 收到帧 → 以用户身份点按钮 → 地址栏导航推 `status` →
/// agent 关掉自己的标签页，视图推 `closed { reason: "no_tab" }`。
#[tokio::test]
#[ignore = "needs a real Chrome"]
async fn browser_view_streams_the_agents_tab() {
    if dock_browser::session::discover_chrome().is_err() {
        eprintln!("skip: chrome not installed");
        return;
    }
    let h = Harness::boot().await;
    let sessions = h.ctx.require::<Sessions>(SESSIONS).unwrap();
    let key = dock_spine::mcp_session_key(&sessions);
    let hub = dock_browser::BrowserHub::new();
    let opened = hub
        .call(
            &key,
            "browser_open",
            &json!({"url": "data:text/html,<title>Before</title><button style='position:fixed;left:0;top:0;width:200px;height:100px' onclick=\"document.title='Clicked'\">Go</button>"}),
        )
        .await;
    assert!(!opened.is_error, "{}", opened.text);

    let ticket = h.pair_ticket().await;
    let mut rpc = Rpc::connect(h.addr, &ticket).await;
    let _ = rpc.call("initialize", json!({})).await;
    let view = rpc
        .call("browser/view/open", json!({ "maxWidth": 640 }))
        .await;
    let view_id = view["result"]["viewId"]
        .as_str()
        .unwrap_or_else(|| panic!("{view}"))
        .to_string();
    assert_eq!(view["result"]["title"], "Before", "{view}");
    let frame = rpc
        .wait_notification("browser/view/frame", Duration::from_secs(10))
        .await;
    assert_eq!(frame["params"]["viewId"], view_id.as_str());
    assert_eq!(frame["params"]["mime"], "image/jpeg");
    assert!(frame["params"]["data"].as_str().unwrap().len() > 100);
    assert!(frame["params"]["width"].as_f64().unwrap() > 0.0, "{frame}");

    let click = rpc
        .call(
            "browser/view/input",
            json!({ "viewId": view_id, "event": { "type": "mouse", "action": "click", "x": 50, "y": 50 } }),
        )
        .await;
    assert_eq!(click["result"]["ok"], true, "{click}");
    let status = rpc
        .wait_notification("browser/view/status", Duration::from_secs(5))
        .await;
    assert_eq!(status["params"]["title"], "Clicked", "{status}");

    let nav = rpc
        .call(
            "browser/view/navigate",
            json!({ "viewId": view_id, "url": "data:text/html,<title>Second</title>" }),
        )
        .await;
    assert_eq!(nav["result"]["ok"], true, "{nav}");
    let bad = rpc
        .call(
            "browser/view/navigate",
            json!({ "viewId": view_id, "url": "javascript:alert(1)" }),
        )
        .await;
    assert_eq!(bad["error"]["details"]["code"], "invalid_params", "{bad}");
    loop {
        let status = rpc
            .wait_notification("browser/view/status", Duration::from_secs(5))
            .await;
        if status["params"]["title"] == "Second" {
            break;
        }
    }

    // agent 关掉自己的标签页：视图跟着结束。
    let closed = hub.call(&key, "browser_close", &json!({})).await;
    assert!(!closed.is_error, "{}", closed.text);
    let ended = rpc
        .wait_notification("browser/view/closed", Duration::from_secs(5))
        .await;
    assert_eq!(ended["params"]["reason"], "no_tab", "{ended}");
    hub.shutdown().await;
}

/// 真 Chrome：标签栏。`open` 回会话的 `tabs`；agent 新开一页（这里直接用浏览器 MCP 的
/// hub）→ 推 `browser/view/tabs`（两页、新页是当前页）且画面切到新页；页面自己开的新页
/// （`target=_blank`）经 agent 下一次调用收进会话后同样出现在标签栏。
#[tokio::test]
#[ignore = "needs a real Chrome"]
async fn browser_view_pushes_the_sessions_tabs() {
    if dock_browser::session::discover_chrome().is_err() {
        eprintln!("skip: chrome not installed");
        return;
    }
    let h = Harness::boot().await;
    let sessions = h.ctx.require::<Sessions>(SESSIONS).unwrap();
    let key = dock_spine::mcp_session_key(&sessions);
    let hub = dock_browser::BrowserHub::new();
    let opened = hub
        .call(
            &key,
            "browser_open",
            &json!({"url": "data:text/html,<title>One</title><a href='about:blank%23three' target='_blank' style='position:fixed;left:0;top:0;width:200px;height:100px;display:block'>Pop</a>"}),
        )
        .await;
    assert!(!opened.is_error, "{}", opened.text);

    let ticket = h.pair_ticket().await;
    let mut rpc = Rpc::connect(h.addr, &ticket).await;
    let _ = rpc.call("initialize", json!({})).await;
    let view = rpc.call("browser/view/open", json!({})).await;
    let tabs = view["result"]["tabs"]
        .as_array()
        .unwrap_or_else(|| panic!("{view}"));
    assert_eq!(tabs.len(), 1, "{view}");
    assert_eq!(tabs[0]["title"], "One");
    assert_eq!(tabs[0]["active"], true);
    let first = tabs[0]["targetId"].as_str().unwrap().to_string();

    let new = hub
        .call(
            &key,
            "browser_tabs",
            &json!({"action": "new", "url": "data:text/html,<title>Two</title>"}),
        )
        .await;
    assert!(!new.is_error, "{}", new.text);
    // 画面先切过去（status），标签栏下一拍跟上。
    loop {
        let status = rpc
            .wait_notification("browser/view/status", Duration::from_secs(5))
            .await;
        if status["params"]["title"] == "Two" {
            break;
        }
    }
    let pushed = loop {
        let note = rpc
            .wait_notification("browser/view/tabs", Duration::from_secs(5))
            .await;
        let tabs = note["params"]["tabs"].as_array().unwrap().clone();
        if tabs.len() == 2 && tabs[1]["title"] == "Two" {
            break tabs;
        }
    };
    assert_eq!(pushed[0]["targetId"], first.as_str());
    assert_eq!(pushed[1]["active"], true, "{pushed:?}");

    // 回第一页，点 target=_blank 链接：agent 下一次调用把新页收进会话，插在第一页右边。
    let back = hub
        .call(
            &key,
            "browser_tabs",
            &json!({"action": "switch", "index": 0}),
        )
        .await;
    assert!(!back.is_error, "{}", back.text);
    let snap = hub.call(&key, "browser_snapshot", &json!({})).await.text;
    let line = snap
        .lines()
        .find(|l| l.contains("\"Pop\""))
        .unwrap_or_else(|| panic!("{snap}"));
    let r = &line[line.find("[ref=").unwrap() + 5..line.rfind(']').unwrap()];
    let click = hub.call(&key, "browser_click", &json!({ "ref": r })).await;
    assert!(!click.is_error, "{}", click.text);
    tokio::time::sleep(Duration::from_millis(800)).await;
    let _ = hub.call(&key, "browser_tabs", &json!({})).await;
    loop {
        let note = rpc
            .wait_notification("browser/view/tabs", Duration::from_secs(5))
            .await;
        let tabs = note["params"]["tabs"].as_array().unwrap().clone();
        if tabs.len() == 3 {
            assert_eq!(tabs[1]["url"], "about:blank#three", "{tabs:?}");
            assert_eq!(tabs[1]["active"], true, "{tabs:?}");
            break;
        }
    }
    hub.shutdown().await;
}

/// 真 Chrome + 真浏览器 MCP（`target/debug/dock mcp browser`，先 `cargo build -p dock-cli`）：
/// 标签栏经 `browser/view/tab` 新开、关掉非最后一页、再关最后一页。关最后一页以前回
/// `tab_failed`（`browser_tabs` 不让关），现在改调 `browser_close`：回 ok 并推
/// `closed { reason: "no_tab" }`，之后再 open 回 `no_tab`。
#[tokio::test]
#[ignore = "needs a real Chrome and a built dock binary"]
async fn browser_view_tab_closes_the_last_tab() {
    if dock_browser::session::discover_chrome().is_err() {
        eprintln!("skip: chrome not installed");
        return;
    }
    // 测试二进制在 target/debug/deps/ 下，dock 在 target/debug/。
    let dock = std::env::current_exe()
        .unwrap()
        .parent()
        .and_then(|deps| deps.parent())
        .map(|dir| dir.join("dock"))
        .filter(|p| p.is_file());
    let Some(dock) = dock else {
        eprintln!("skip: target/debug/dock not built (cargo build -p dock-cli)");
        return;
    };
    dock_base::config::register_builtin_browser_mcp(dock);
    let h = Harness::boot().await;
    let ticket = h.pair_ticket().await;
    let mut rpc = Rpc::connect(h.addr, &ticket).await;
    let _ = rpc.call("initialize", json!({})).await;

    // MCP 客户端拉起 `dock mcp browser` 要一会儿；开页还要拉起 Chromium。
    let page = "data:text/html,<title>One</title><h1>one</h1>";
    let mut view = Value::Null;
    for _ in 0..40 {
        view = rpc.call("browser/view/open", json!({ "url": page })).await;
        if view.get("result").is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    let view_id = view["result"]["viewId"]
        .as_str()
        .unwrap_or_else(|| panic!("{view}"))
        .to_string();
    let tab = |action: &str, extra: Value| {
        let mut params = json!({ "viewId": view_id, "action": action });
        params
            .as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        params
    };
    let tabs_of = |note: &Value| note["params"]["tabs"].as_array().unwrap().clone();

    let new = rpc
        .call(
            "browser/view/tab",
            tab("new", json!({ "url": "data:text/html,<title>Two</title>" })),
        )
        .await;
    assert_eq!(new["result"]["ok"], true, "{new}");
    let two = loop {
        let note = rpc
            .wait_notification("browser/view/tabs", Duration::from_secs(5))
            .await;
        if tabs_of(&note).len() == 2 {
            break tabs_of(&note);
        }
    };
    let first = two[0]["targetId"].as_str().unwrap().to_string();
    let closed = rpc
        .call(
            "browser/view/tab",
            tab("close", json!({ "targetId": first })),
        )
        .await;
    assert_eq!(closed["result"]["ok"], true, "{closed}");
    let one = loop {
        let note = rpc
            .wait_notification("browser/view/tabs", Duration::from_secs(5))
            .await;
        if tabs_of(&note).len() == 1 {
            break tabs_of(&note);
        }
    };
    assert_eq!(one[0]["title"], "Two", "{one:?}");

    let last = one[0]["targetId"].as_str().unwrap().to_string();
    let closed = rpc
        .call(
            "browser/view/tab",
            tab("close", json!({ "targetId": last })),
        )
        .await;
    assert_eq!(closed["result"]["ok"], true, "{closed}");
    let ended = rpc
        .wait_notification("browser/view/closed", Duration::from_secs(5))
        .await;
    assert_eq!(ended["params"]["reason"], "no_tab", "{ended}");
    let again = rpc.call("browser/view/open", json!({})).await;
    assert_eq!(again["error"]["details"]["code"], "no_tab", "{again}");
}

/// 真 Chrome + 真浏览器 MCP（同上，先 `cargo build -p dock-cli`）：同一页同时开着两个画面
/// （GUI 的面板和拖出去的独立窗口、两台设备……各是一条连接）。以前每个画面按自己的面板定页面
/// 尺寸，`open` 就改、之后各自隔 1.5 秒按自己的改回去，页面在两个尺寸之间来回跳。现在：
/// 默认是浏览器 MCP 给的笔记本大小；一个画面 `resize` 改了尺寸，另一个画面 `open`（带着它自己
/// 想要的视口）不会改回去，过了好几个重设周期两边看到的仍是同一个尺寸。
#[tokio::test]
#[ignore = "needs a real Chrome and a built dock binary"]
async fn browser_view_viewers_share_one_page_size() {
    if dock_browser::session::discover_chrome().is_err() {
        eprintln!("skip: chrome not installed");
        return;
    }
    let dock = std::env::current_exe()
        .unwrap()
        .parent()
        .and_then(|deps| deps.parent())
        .map(|dir| dir.join("dock"))
        .filter(|p| p.is_file());
    let Some(dock) = dock else {
        eprintln!("skip: target/debug/dock not built (cargo build -p dock-cli)");
        return;
    };
    dock_base::config::register_builtin_browser_mcp(dock);
    let h = Harness::boot().await;
    let mut a = Rpc::connect(h.addr, &h.pair_ticket().await).await;
    let _ = a.call("initialize", json!({})).await;
    let mut b = Rpc::connect(h.addr, &h.pair_ticket().await).await;
    let _ = b.call("initialize", json!({})).await;
    // 两边的面板大小不一样：以前 open 时各按各的改页面。
    let wants = |width: i64, height: i64| json!({ "width": width, "height": height, "deviceScaleFactor": 1 });

    let page = "data:text/html,<title>Shared</title><div style='height:3000px'>shared</div>";
    let mut view = Value::Null;
    for _ in 0..40 {
        view = a
            .call(
                "browser/view/open",
                json!({ "url": page, "viewport": wants(1000, 700) }),
            )
            .await;
        if view.get("result").is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    let a_view = view["result"]["viewId"]
        .as_str()
        .unwrap_or_else(|| panic!("{view}"))
        .to_string();
    let thread = view["result"]["threadId"].as_str().unwrap().to_string();
    // 先等到 a 的画面：默认是浏览器 MCP 给的笔记本大小，不是 a 的面板大小。
    let (w, hgt) = dock_browser::session::DEFAULT_VIEWPORT;
    let first = a
        .wait_notification("browser/view/frame", Duration::from_secs(5))
        .await;
    assert_eq!(
        first["params"]["width"], w as f64,
        "{}",
        first["params"]["width"]
    );
    assert_eq!(
        first["params"]["height"], hgt as f64,
        "{}",
        first["params"]["height"]
    );

    // a 里用户改了尺寸。
    let resized = a
        .call(
            "browser/view/resize",
            json!({ "viewId": a_view, "width": 900, "height": 642, "deviceScaleFactor": 1 }),
        )
        .await;
    assert_eq!(resized["result"]["ok"], true, "{resized}");

    // b 开同一页，带着它自己的面板大小：不能把 a 定的尺寸改掉。
    let opened = b
        .call(
            "browser/view/open",
            json!({ "threadId": thread, "viewport": wants(1600, 1000) }),
        )
        .await;
    assert!(opened["result"]["viewId"].is_string(), "{opened}");

    // 过好几个重设周期（1.5s 一次）：两边收到的帧都是 900 宽。
    let until = tokio::time::Instant::now() + Duration::from_millis(4500);
    let (mut seen_a, mut seen_b) = (0, 0);
    while tokio::time::Instant::now() < until {
        for (rpc, seen, who) in [(&mut a, &mut seen_a, "a"), (&mut b, &mut seen_b, "b")] {
            let left = until.saturating_duration_since(tokio::time::Instant::now());
            let Ok(frame) = tokio::time::timeout(
                left.min(Duration::from_millis(300)),
                rpc.wait_notification("browser/view/frame", Duration::from_secs(10)),
            )
            .await
            else {
                continue;
            };
            let width = frame["params"]["width"].as_f64().unwrap();
            // a 改尺寸之前推出来的那几帧还可能在路上。
            if who == "a" && width == w as f64 && *seen == 0 {
                continue;
            }
            assert_eq!(width, 900.0, "{who} 收到 {width} 宽的帧：页面被改回去了");
            *seen += 1;
        }
    }
    assert!(seen_b > 0, "b 一帧都没收到");
    // 让页面动一下：两边都会再推帧，看是不是还是 900。
    let _ = a
        .call(
            "browser/view/input",
            json!({ "viewId": a_view, "event": { "type": "wheel", "x": 100, "y": 100, "deltaX": 0, "deltaY": 400 } }),
        )
        .await;
    for (rpc, who) in [(&mut a, "a"), (&mut b, "b")] {
        let frame = rpc
            .wait_notification("browser/view/frame", Duration::from_secs(5))
            .await;
        assert_eq!(
            frame["params"]["width"], 900.0,
            "{who}: {}",
            frame["params"]["width"]
        );
    }
    // 收尾：关掉这个会话的标签页（浏览器 MCP 把它从名册里去掉）。不关的话 MCP 进程随用例
    // 退出、名册文件留下，后面的用例（同一个会话身份）会挂到这张已经没人管的页上。
    let target = view["result"]["targetId"].as_str().unwrap().to_string();
    let closed = a
        .call(
            "browser/view/tab",
            json!({ "viewId": a_view, "action": "close", "targetId": target }),
        )
        .await;
    assert_eq!(closed["result"]["ok"], true, "{closed}");
}

/// 真 Chrome + 真浏览器 MCP（同上）：两个画面按不同倍数补静止帧（`clip.scale`）。补帧那一下
/// Chrome 临时把视口放大，另一个画面的流里会混进一帧「倍数 × 页面」大小的过渡帧；以前照推，
/// 客户端以为页面变了大小、重排画面、换倍数，又让对方补帧，几个画面来回闪。远程网关默认
/// 不开清晰画面（流里的帧照推），这里同样 `crisp: false`。
#[tokio::test]
#[ignore = "needs a real Chrome and a built dock binary"]
async fn browser_view_other_viewers_stills_do_not_leak_scaled_frames() {
    if dock_browser::session::discover_chrome().is_err() {
        eprintln!("skip: chrome not installed");
        return;
    }
    let dock = std::env::current_exe()
        .unwrap()
        .parent()
        .and_then(|deps| deps.parent())
        .map(|dir| dir.join("dock"))
        .filter(|p| p.is_file());
    let Some(dock) = dock else {
        eprintln!("skip: target/debug/dock not built (cargo build -p dock-cli)");
        return;
    };
    dock_base::config::register_builtin_browser_mcp(dock);
    let h = Harness::boot().await;
    let mut a = Rpc::connect(h.addr, &h.pair_ticket().await).await;
    let _ = a.call("initialize", json!({})).await;
    let mut b = Rpc::connect(h.addr, &h.pair_ticket().await).await;
    let _ = b.call("initialize", json!({})).await;
    let page = "data:text/html,<title>Leak</title><div style='height:6000px;background:linear-gradient(red,blue)'>tall</div>";
    let mut view = Value::Null;
    for _ in 0..40 {
        view = a
            .call(
                "browser/view/open",
                json!({ "url": page, "crisp": false, "viewport": { "deviceScaleFactor": 1.5 } }),
            )
            .await;
        if view.get("result").is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    let a_view = view["result"]["viewId"]
        .as_str()
        .unwrap_or_else(|| panic!("{view}"))
        .to_string();
    let thread = view["result"]["threadId"].as_str().unwrap().to_string();
    let opened = b
        .call(
            "browser/view/open",
            json!({ "threadId": thread, "crisp": false, "viewport": { "deviceScaleFactor": 2 } }),
        )
        .await;
    let b_view = opened["result"]["viewId"]
        .as_str()
        .unwrap_or_else(|| panic!("{opened}"))
        .to_string();
    let (w, hgt) = dock_browser::session::DEFAULT_VIEWPORT;
    let page_size = (w as f64, hgt as f64);

    // 两边轮流滚：画面变了、停下来各自按自己的倍数补静止帧。
    let mut sizes = std::collections::BTreeSet::new();
    for round in 0..6 {
        for (rpc, id) in [(&mut a, &a_view), (&mut b, &b_view)] {
            let _ = rpc
                .call(
                    "browser/view/input",
                    json!({ "viewId": id, "event": { "type": "wheel", "x": 200, "y": 200, "deltaX": 0, "deltaY": 300 } }),
                )
                .await;
        }
        let until = tokio::time::Instant::now() + Duration::from_millis(600);
        while tokio::time::Instant::now() < until {
            for rpc in [&mut a, &mut b] {
                let left = until.saturating_duration_since(tokio::time::Instant::now());
                if let Ok(frame) = tokio::time::timeout(
                    left.min(Duration::from_millis(150)),
                    rpc.wait_notification("browser/view/frame", Duration::from_secs(10)),
                )
                .await
                {
                    let size = (
                        frame["params"]["width"].as_f64().unwrap(),
                        frame["params"]["height"].as_f64().unwrap(),
                    );
                    sizes.insert(format!("{}x{} (round {round})", size.0, size.1));
                    assert_eq!(size, page_size, "收到了放大的过渡帧：{sizes:?}");
                }
            }
        }
    }
    assert!(!sizes.is_empty(), "一帧都没收到");
    // 收尾：关掉这个会话的标签页（浏览器 MCP 把它从名册里去掉）。不关的话 MCP 进程随用例
    // 退出、名册文件留下，后面的用例（同一个会话身份）会挂到这张已经没人管的页上。
    let target = view["result"]["targetId"].as_str().unwrap().to_string();
    let closed = a
        .call(
            "browser/view/tab",
            json!({ "viewId": a_view, "action": "close", "targetId": target }),
        )
        .await;
    assert_eq!(closed["result"]["ok"], true, "{closed}");
}

/// 真 Chrome：页面早就加载完、一动不动时打开视图。无头 screencast 只出 CSS 像素、页面
/// 不动时可能一帧都不推（以前面板会一直停在骨架屏）；现在画面停下来一定补一张静止帧
/// （`still: true`），并按 `viewport.deviceScaleFactor` 倍截（`open` 不改页面尺寸，页面是
/// 浏览器 MCP 给的默认大小，静止帧就是它的 2 倍宽）。
#[tokio::test]
#[ignore = "needs a real Chrome"]
async fn browser_view_static_page_still_gets_a_frame() {
    if dock_browser::session::discover_chrome().is_err() {
        eprintln!("skip: chrome not installed");
        return;
    }
    let h = Harness::boot().await;
    let sessions = h.ctx.require::<Sessions>(SESSIONS).unwrap();
    let key = dock_spine::mcp_session_key(&sessions);
    let hub = dock_browser::BrowserHub::new();
    let opened = hub
        .call(
            &key,
            "browser_open",
            &json!({"url": "data:text/html,<title>Still</title><h1>nothing moves</h1>"}),
        )
        .await;
    assert!(!opened.is_error, "{}", opened.text);
    tokio::time::sleep(Duration::from_secs(1)).await;

    let ticket = h.pair_ticket().await;
    let mut rpc = Rpc::connect(h.addr, &ticket).await;
    let _ = rpc.call("initialize", json!({})).await;
    let view = rpc
        .call(
            "browser/view/open",
            json!({ "viewport": { "width": 800, "height": 600, "deviceScaleFactor": 2 } }),
        )
        .await;
    assert!(view["result"]["viewId"].is_string(), "{view}");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    let still = loop {
        let left = deadline.saturating_duration_since(tokio::time::Instant::now());
        let frame = rpc.wait_notification("browser/view/frame", left).await;
        if frame["params"]["still"] == true {
            break frame;
        }
    };
    let width = dock_browser::session::DEFAULT_VIEWPORT.0;
    assert_eq!(still["params"]["width"], width as f64, "{still}");
    let jpeg = base64::Engine::decode(
        &base64::engine::general_purpose::STANDARD,
        still["params"]["data"].as_str().unwrap(),
    )
    .unwrap();
    assert_eq!(jpeg_width(&jpeg), Some(width as u16 * 2));
    hub.shutdown().await;
}

/// JPEG 的像素宽（第一个 SOF 段里）。
fn jpeg_width(bytes: &[u8]) -> Option<u16> {
    let mut i = 2;
    while i + 9 < bytes.len() {
        if bytes[i] != 0xFF {
            return None;
        }
        let marker = bytes[i + 1];
        let len = u16::from_be_bytes([bytes[i + 2], bytes[i + 3]]) as usize;
        if (0xC0..=0xC2).contains(&marker) {
            return Some(u16::from_be_bytes([bytes[i + 7], bytes[i + 8]]));
        }
        i += 2 + len;
    }
    None
}

/// 真 Chrome：同一会话连发两次 `browser/view/open`，后发的那个一定活着；先发的要么回
/// `superseded`，要么成功后收到 `closed { reason: "replaced" }`——不会悄悄死掉。
/// 不等回包连发的文字，按发送顺序进页面（网关每个请求各开任务，以前会乱序）。
// 多线程运行时：`dock serve` 就是这样跑的；单线程下任务按开的顺序轮到，乱序复现不了。
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs a real Chrome"]
async fn browser_view_concurrent_opens_and_inputs_keep_order() {
    if dock_browser::session::discover_chrome().is_err() {
        eprintln!("skip: chrome not installed");
        return;
    }
    let h = Harness::boot().await;
    let sessions = h.ctx.require::<Sessions>(SESSIONS).unwrap();
    let key = dock_spine::mcp_session_key(&sessions);
    let hub = dock_browser::BrowserHub::new();
    let opened = hub
        .call(
            &key,
            "browser_open",
            &json!({"url": "data:text/html,<input id=i style='position:fixed;left:0;top:0;width:300px;height:40px'>"}),
        )
        .await;
    assert!(!opened.is_error, "{}", opened.text);

    let ticket = h.pair_ticket().await;
    let mut rpc = Rpc::connect(h.addr, &ticket).await;
    let _ = rpc.call("initialize", json!({})).await;

    let mut live = String::new();
    for round in 0..6 {
        let a = rpc
            .send("browser/view/open", json!({ "maxWidth": 320 }))
            .await;
        let b = rpc
            .send("browser/view/open", json!({ "maxWidth": 320 }))
            .await;
        let (replies, mut notes) = rpc.collect(&[a, b], Duration::from_secs(20)).await;
        live = replies[&b]["result"]["viewId"]
            .as_str()
            .unwrap_or_else(|| panic!("round {round}: 后发的 open 要成功：{replies:?}"))
            .to_string();
        let first = &replies[&a];
        if let Some(stale) = first["result"]["viewId"].as_str() {
            // 先发的成功了，就一定要被告知它被顶掉了。
            let replaced =
                |n: &Value| n["method"] == "browser/view/closed" && n["params"]["viewId"] == stale;
            if !notes.iter().any(replaced) {
                loop {
                    let n = rpc
                        .wait_notification("browser/view/closed", Duration::from_secs(5))
                        .await;
                    notes.push(n.clone());
                    if replaced(&n) {
                        break;
                    }
                }
            }
            let note = notes.iter().find(|n| replaced(n)).unwrap();
            assert_eq!(note["params"]["reason"], "replaced", "{note}");
        } else {
            assert_eq!(first["error"]["details"]["code"], "superseded", "{first}");
        }
        let ok = rpc
            .call(
                "browser/view/input",
                json!({ "viewId": live, "event": { "type": "mouse", "action": "move", "x": 5, "y": 5 } }),
            )
            .await;
        assert_eq!(
            ok["result"]["ok"], true,
            "round {round}: 活着的视图要能用：{ok}"
        );
    }

    let click = rpc
        .call(
            "browser/view/input",
            json!({ "viewId": live, "event": { "type": "mouse", "action": "click", "x": 20, "y": 20 } }),
        )
        .await;
    assert_eq!(click["result"]["ok"], true, "{click}");
    let typed = "abcdefghijklmnopqrstuvwxyz0123456789".repeat(4);
    let mut ids = Vec::new();
    for ch in typed.chars() {
        ids.push(
            rpc.send(
                "browser/view/input",
                json!({ "viewId": live, "event": { "type": "text", "text": ch.to_string() } }),
            )
            .await,
        );
    }
    let (replies, _) = rpc.collect(&ids, Duration::from_secs(20)).await;
    assert!(
        replies.values().all(|r| r["result"]["ok"] == true),
        "{replies:?}"
    );
    let value = hub
        .call(
            &key,
            "browser_js",
            &json!({ "code": "return await page.locator('#i').inputValue()" }),
        )
        .await;
    assert!(
        value.text.contains(&typed),
        "文字要按发送顺序进页面：{}",
        value.text
    );
    hub.shutdown().await;
}

/// 远程模式：配对 HTTP 不挂；ticket 不认；设备令牌能进，`initialize` 报 `device:<名字>`；
/// 撤销后几秒内连接被服务端关掉（4401）。
#[tokio::test]
async fn remote_gateway_accepts_only_device_tokens_and_drops_revoked() {
    let h = Harness::boot_remote().await;
    let pairing = h
        .post("/v1/pairing/requests", json!({ "application": APP }))
        .await;
    assert_eq!(pairing.status(), 404, "远程模式没有配对入口");
    let tickets = h.post("/v1/connection/tickets", json!({})).await;
    assert_eq!(tickets.status(), 404);

    let mut stranger = Rpc::open(h.addr, PAGE_ORIGIN).await;
    let refused = stranger
        .call("connection/authenticate", json!({ "ticket": "whatever" }))
        .await;
    assert_eq!(
        refused["error"]["details"]["code"], "unauthenticated",
        "{refused}"
    );
    assert!(refused.to_string().contains("设备令牌"), "{refused}");

    let (device, token) = devices::add("remote-test-laptop").unwrap();
    // 设备令牌不绑 Origin：换一个页面来源照样能进。
    let mut rpc = Rpc::open(h.addr, "https://dock.example.com").await;
    let auth = rpc
        .call("connection/authenticate", json!({ "token": token }))
        .await;
    assert_eq!(auth["result"]["ok"], true, "{auth}");
    let init = rpc.call("initialize", json!({})).await;
    assert_eq!(
        init["result"]["connection"]["application"], "device:remote-test-laptop",
        "{init}"
    );
    assert_eq!(
        init["result"]["connection"]["origin"],
        "https://dock.example.com"
    );
    let listed = rpc.call("thread/list", json!({})).await;
    assert!(listed.get("result").is_some(), "{listed}");
    // 设备令牌是受信连接：远程 GUI 的设置页、选目录都要用 `trusted_only` 的方法。
    let status = rpc.call("config/status", json!({})).await;
    assert!(
        status.get("result").is_some(),
        "设备令牌该能读设置：{status}"
    );
    let dirs = rpc
        .call(
            "fs/dirs",
            json!({ "path": std::env::temp_dir().display().to_string() }),
        )
        .await;
    assert!(
        dirs["result"]["entries"].is_array(),
        "设备令牌该能选目录：{dirs}"
    );

    devices::revoke(&device.id).unwrap();
    let code = rpc.wait_closed(Duration::from_secs(8)).await;
    assert_eq!(code, Some(4401), "撤销后断开");
    let mut again = Rpc::open(h.addr, PAGE_ORIGIN).await;
    let denied = again
        .call("connection/authenticate", json!({ "token": token }))
        .await;
    assert_eq!(
        denied["error"]["details"]["code"], "unauthenticated",
        "{denied}"
    );
}

/// 同一条连接鉴权失败 5 次就被断开（4429）。
#[tokio::test]
async fn repeated_failed_authentication_closes_the_connection() {
    let h = Harness::boot_remote().await;
    let mut rpc = Rpc::open(h.addr, PAGE_ORIGIN).await;
    for _ in 0..4 {
        let bad = rpc
            .call("connection/authenticate", json!({ "token": "dock_wrong" }))
            .await;
        assert_eq!(bad["error"]["details"]["code"], "unauthenticated", "{bad}");
    }
    rpc.write
        .send(Message::Text(
            json!({ "id": 99, "method": "connection/authenticate", "params": { "token": "dock_wrong" } })
                .to_string()
                .into(),
        ))
        .await
        .unwrap();
    assert_eq!(rpc.wait_closed(Duration::from_secs(5)).await, Some(4429));
}

/// 本机网关也认设备令牌（凭据就是凭据）；本机的 ticket 配对照旧。
#[tokio::test]
async fn local_gateway_also_accepts_device_tokens() {
    let h = Harness::boot().await;
    let (_device, token) = devices::add("local-test-device").unwrap();
    let mut rpc = Rpc::open(h.addr, PAGE_ORIGIN).await;
    let auth = rpc
        .call("connection/authenticate", json!({ "token": token }))
        .await;
    assert_eq!(auth["result"]["ok"], true, "{auth}");
    let ticket = h.pair_ticket().await;
    let _ = Rpc::connect(h.addr, &ticket).await;
    devices::revoke("local-test-device").unwrap();
}

/// `fs/*`：只读看会话 cwd 里的文件。列目录照 `.gitignore`、目录在前；读文本 / 图片 /
/// 二进制、`raw` 分块读字节；按名字找；出了工作区、没开的会话、缺参数都拒绝。
#[tokio::test]
async fn fs_methods_browse_the_sessions_workspace_read_only() {
    let h = Harness::boot_with_pages().await;
    let ticket = h.pair_ticket().await;
    let mut rpc = Rpc::connect(h.addr, &ticket).await;
    let init = rpc.call("initialize", json!({})).await;
    assert_eq!(
        init["result"]["capabilities"]["workspaceFiles"], true,
        "{init}"
    );

    let dir = project_dir("fs-panel");
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::create_dir_all(dir.join("target")).unwrap();
    std::fs::write(dir.join(".gitignore"), "target/\n").unwrap();
    std::fs::write(dir.join("notes.md"), "# 笔记\n").unwrap();
    std::fs::write(dir.join("src/lib.rs"), "pub fn x() {}\n").unwrap();
    std::fs::write(dir.join("target/app"), [0u8, 1]).unwrap();
    std::fs::write(dir.join("dot.png"), [0x89, b'P', b'N', b'G']).unwrap();
    let started = rpc
        .call("thread/start", json!({ "cwd": dir.display().to_string() }))
        .await;
    let id = started["result"]["thread"]["id"]
        .as_str()
        .unwrap()
        .to_string();

    let root = rpc.call("fs/list", json!({ "threadId": id })).await;
    let names: Vec<&str> = root["result"]["entries"]
        .as_array()
        .unwrap_or_else(|| panic!("{root}"))
        .iter()
        .map(|e| e["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["src", "dot.png", "notes.md"], "{root}");
    assert_eq!(root["result"]["entries"][0]["kind"], "dir");

    let sub = rpc
        .call("fs/list", json!({ "threadId": id, "path": "src" }))
        .await;
    assert_eq!(sub["result"]["entries"][0]["path"], "src/lib.rs", "{sub}");

    let text = rpc
        .call("fs/read", json!({ "threadId": id, "path": "notes.md" }))
        .await;
    assert_eq!(text["result"]["kind"], "text", "{text}");
    assert_eq!(text["result"]["text"], "# 笔记\n");
    let image = rpc
        .call("fs/read", json!({ "threadId": id, "path": "dot.png" }))
        .await;
    assert_eq!(image["result"]["kind"], "image", "{image}");
    assert_eq!(image["result"]["data"], "iVBORw==");

    // `raw`：分块原样读，二进制也给字节；最后一块 `eof`。
    assert_eq!(
        init["result"]["capabilities"]["workspaceFilesRaw"], true,
        "{init}"
    );
    let head = rpc
        .call(
            "fs/read",
            json!({ "threadId": id, "path": "target/app", "raw": true, "length": 1 }),
        )
        .await;
    assert_eq!(head["result"]["kind"], "bytes", "{head}");
    assert_eq!(head["result"]["data"], "AA==");
    assert_eq!(head["result"]["size"], 2);
    assert_eq!(head["result"]["eof"], false);
    let tail = rpc
        .call(
            "fs/read",
            json!({ "threadId": id, "path": "target/app", "raw": true, "offset": 1 }),
        )
        .await;
    assert_eq!(tail["result"]["offset"], 1, "{tail}");
    assert_eq!(tail["result"]["data"], "AQ==");
    assert_eq!(tail["result"]["eof"], true);
    let raw_escape = rpc
        .call(
            "fs/read",
            json!({ "threadId": id, "path": "../x", "raw": true }),
        )
        .await;
    assert_eq!(
        raw_escape["error"]["details"]["code"], "invalid_params",
        "{raw_escape}"
    );

    let found = rpc
        .call("fs/find", json!({ "threadId": id, "query": "lib" }))
        .await;
    assert_eq!(found["result"]["paths"], json!(["src/lib.rs"]), "{found}");

    let escape = rpc
        .call("fs/read", json!({ "threadId": id, "path": "../x" }))
        .await;
    assert_eq!(
        escape["error"]["details"]["code"], "invalid_params",
        "{escape}"
    );
    let missing = rpc.call("fs/read", json!({ "threadId": id })).await;
    assert_eq!(
        missing["error"]["details"]["code"], "invalid_params",
        "{missing}"
    );
    let closed = rpc
        .call("fs/list", json!({ "threadId": "no-such-thread" }))
        .await;
    assert_eq!(
        closed["error"]["details"]["code"], "thread_not_open",
        "{closed}"
    );
}

/// 回这一轮历史里所有 system-reminder（拼起来），看 agent 这一步被提醒了什么。
struct EchoReminders;

impl Sampler for EchoReminders {
    fn sample<'a>(
        &'a self,
        request: PromptRequest,
        mut on_delta: Box<dyn FnMut(StreamDelta) + Send + 'a>,
    ) -> BoxFuture<'a, LlmOutput> {
        let text = request
            .history
            .iter()
            .filter_map(|e| match e {
                LogEvent::SystemReminder(t) => Some(t.clone()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n");
        Box::pin(async move {
            on_delta(StreamDelta::Text(text.clone()));
            LlmOutput {
                text,
                ..LlmOutput::default()
            }
        })
    }
}

/// `mcp/app/*`：MCP Apps 的宿主接口，只认受信连接。界面经 `mcp/app/context` 交来的状态，
/// 下一轮在 agent 的提醒里（同一界面只留最新一份）；`mcp/app/result` 读模型那次调用存在
/// 会话目录里的原始结果；没有那台服务器时 `tools` 为空、`resource` / `call` 回 `mcp` 错误。
#[tokio::test]
async fn mcp_app_methods_are_trusted_and_feed_context_to_the_agent() {
    let root = harness_root_with(Some(Arc::new(EchoReminders))).await;
    root.plugin(agent_presets(), ())
        .unwrap()
        .wait()
        .await
        .unwrap();
    root.plugin(
        dock_spine::tabs(),
        dock_spine::TabsConfig::headless(test_page_mount()),
    )
    .unwrap()
    .wait()
    .await
    .unwrap();
    root.plugin(dock_spine::mcp_app_context(), ())
        .unwrap()
        .wait()
        .await
        .unwrap();
    let (addr, ticket, _serve) = serve_trusted(&root).await;
    let (mut gui, _) = Rpc::connect_as(addr, &ticket, GUI_ORIGIN).await;
    let _ = gui.call("initialize", json!({})).await;
    let dir = project_dir("mcp-app");
    let started = gui
        .call("thread/start", json!({ "cwd": dir.display().to_string() }))
        .await;
    let id = started["result"]["thread"]["id"]
        .as_str()
        .unwrap_or_else(|| panic!("{started}"))
        .to_string();

    let tools = gui.call("mcp/app/tools", json!({})).await;
    assert_eq!(tools["result"]["tools"], json!([]), "{tools}");
    let read = gui
        .call(
            "mcp/app/resource",
            json!({ "server": "board", "uri": "ui://board/app.html" }),
        )
        .await;
    assert_eq!(read["error"]["details"]["code"], "mcp", "{read}");
    let not_ui = gui
        .call(
            "mcp/app/resource",
            json!({ "server": "board", "uri": "file:///etc/passwd" }),
        )
        .await;
    assert_eq!(
        not_ui["error"]["details"]["code"], "invalid_params",
        "{not_ui}"
    );
    let read_any = gui
        .call(
            "mcp/app/read",
            json!({ "server": "board", "uri": "videos://clip" }),
        )
        .await;
    assert_eq!(
        read_any["error"]["details"]["code"], "mcp",
        "不限 ui://，到了 MCP 那层才报没有服务器：{read_any}"
    );
    let called = gui
        .call(
            "mcp/app/call",
            json!({ "threadId": id, "server": "board", "tool": "save" }),
        )
        .await;
    assert_eq!(called["error"]["details"]["code"], "mcp", "{called}");

    for text in ["3 个方框", "5 个方框，选中了「登录」"] {
        let set = gui
            .call(
                "mcp/app/context",
                json!({
                    "threadId": id,
                    "server": "board",
                    "resourceUri": "ui://board/app.html",
                    "content": [{ "type": "text", "text": text }],
                    "structuredContent": { "shapes": 5 }
                }),
            )
            .await;
        assert_eq!(set["result"], json!({}), "{set}");
    }
    let _ = gui
        .call("thread/subscribe", json!({ "threadId": id }))
        .await;
    let _ = gui
        .call("turn/start", json!({ "threadId": id, "message": "继续" }))
        .await;
    let mut reply = String::new();
    let start = tokio::time::Instant::now();
    loop {
        let left = Duration::from_secs(5).saturating_sub(start.elapsed());
        let msg = tokio::time::timeout(left, gui.read.next())
            .await
            .unwrap_or_else(|_| panic!("等这一轮结束超时：{reply}"))
            .unwrap()
            .unwrap();
        let note: Value = serde_json::from_str(&msg.into_text().unwrap()).unwrap();
        if note["method"] == "item/message_delta" {
            reply.push_str(note["params"]["delta"].as_str().unwrap_or(""));
        }
        if note["method"] == "turn/completed" {
            break;
        }
    }
    assert!(reply.contains("MCP App 界面更新了它的状态"), "{reply}");
    assert!(reply.contains("选中了「登录」"), "{reply}");
    assert!(reply.contains(r#"{"shapes":5}"#), "{reply}");
    assert!(!reply.contains("3 个方框"), "同一界面只留最新一份：{reply}");

    // 模型那次调用的原始结果（spine 存在会话目录的 `mcp-apps/` 里）。
    let missing = gui
        .call(
            "mcp/app/result",
            json!({ "threadId": id, "toolCallId": "call-1" }),
        )
        .await;
    assert_eq!(missing["result"]["call"], Value::Null, "{missing}");
    let records = dock_spine::sessions_cwd_dir(&dir)
        .join(&id)
        .join(dock_spine::APP_RECORD_DIR);
    std::fs::create_dir_all(&records).unwrap();
    std::fs::write(
        records.join("call-1.json"),
        json!({ "server": "board", "tool": "draw", "resourceUri": "ui://board/app.html",
                "arguments": {}, "result": { "content": [], "structuredContent": { "shapes": 5 } } })
        .to_string(),
    )
    .unwrap();
    let got = gui
        .call(
            "mcp/app/result",
            json!({ "threadId": id, "toolCallId": "call-1" }),
        )
        .await;
    assert_eq!(
        got["result"]["call"]["result"]["structuredContent"]["shapes"], 5,
        "{got}"
    );

    let h = Harness::boot().await;
    let page_ticket = h.pair_ticket().await;
    let mut page = Rpc::connect(h.addr, &page_ticket).await;
    let _ = page.call("initialize", json!({})).await;
    for (method, params) in [
        ("mcp/app/tools", json!({})),
        (
            "mcp/app/resource",
            json!({ "server": "board", "uri": "ui://board/app.html" }),
        ),
        ("mcp/app/call", json!({ "server": "board", "tool": "save" })),
        (
            "mcp/app/read",
            json!({ "server": "board", "uri": "videos://clip" }),
        ),
        ("mcp/app/result", json!({ "toolCallId": "call-1" })),
        (
            "mcp/app/context",
            json!({ "server": "board", "resourceUri": "ui://board/app.html" }),
        ),
    ] {
        let denied = page.call(method, params).await;
        assert_eq!(
            denied["error"]["details"]["code"], "forbidden",
            "配对网页不该能用 {method}：{denied}"
        );
    }
}

/// `mcp/app/view/*`：界面自己登记的工具。GUI 报上来后，下一轮模型的提醒里有它；模型调用
/// 时 Dock 只往受信连接推 `mcp/app/view/call`（配对网页收不到、也调不了这几个方法），GUI 用
/// `mcp/app/view/result` 送回结果；GUI 的连接断了，它报的工具一并收回，在等的调用马上报错。
#[tokio::test]
async fn mcp_app_view_tools_round_trip_through_the_trusted_gui_only() {
    let root = harness_root_with(Some(Arc::new(EchoReminders))).await;
    root.plugin(agent_presets(), ())
        .unwrap()
        .wait()
        .await
        .unwrap();
    root.plugin(
        dock_spine::tabs(),
        dock_spine::TabsConfig::headless(test_page_mount()),
    )
    .unwrap()
    .wait()
    .await
    .unwrap();
    root.plugin(dock_spine::mcp_app_views(), ())
        .unwrap()
        .wait()
        .await
        .unwrap();
    let (addr, ticket, _serve) = serve_trusted(&root).await;
    let (mut gui, _) = Rpc::connect_as(addr, &ticket, GUI_ORIGIN).await;
    let init = gui.call("initialize", json!({})).await;
    assert_eq!(
        init["result"]["capabilities"]["mcpAppViewTools"], true,
        "{init}"
    );
    let dir = project_dir("mcp-app-view");
    let started = gui
        .call("thread/start", json!({ "cwd": dir.display().to_string() }))
        .await;
    let id = started["result"]["thread"]["id"]
        .as_str()
        .unwrap_or_else(|| panic!("{started}"))
        .to_string();

    let exposed = gui
        .call(
            "mcp/app/view/expose",
            json!({
                "threadId": id,
                "viewId": "view-1",
                // 租约由网关按这条连接定：客户端给个假的也不能让断开收不回。
                "connectionLeaseId": "not-my-lease",
                "server": "board",
                "resourceUri": "ui://board/app.html",
                "tools": [{
                    "name": "get_selection",
                    "description": "用户在白板上选中的元素",
                    "inputSchema": { "type": "object", "properties": {} }
                }]
            }),
        )
        .await;
    assert_eq!(
        exposed["result"]["tools"],
        json!(["app_board__get_selection"]),
        "{exposed}"
    );

    // 下一轮：模型的提醒里有这颗工具和怎么调。
    let _ = gui
        .call("thread/subscribe", json!({ "threadId": id }))
        .await;
    let _ = gui
        .call("turn/start", json!({ "threadId": id, "message": "继续" }))
        .await;
    let mut reply = String::new();
    let start = tokio::time::Instant::now();
    loop {
        let left = Duration::from_secs(5).saturating_sub(start.elapsed());
        let msg = tokio::time::timeout(left, gui.read.next())
            .await
            .unwrap_or_else(|_| panic!("等这一轮结束超时：{reply}"))
            .unwrap()
            .unwrap();
        let note: Value = serde_json::from_str(&msg.into_text().unwrap()).unwrap();
        if note["method"] == "item/message_delta" {
            reply.push_str(note["params"]["delta"].as_str().unwrap_or(""));
        }
        if note["method"] == "turn/completed" {
            break;
        }
    }
    assert!(reply.contains("app_board__get_selection"), "{reply}");
    assert!(reply.contains("用户在白板上选中的元素"), "{reply}");

    // 同一网关上配对来的网页：调不了这几个方法，也收不到调用推送。
    let h = Harness {
        ctx: root.clone(),
        addr,
        http: http_client(),
    };
    let page_ticket = h.pair_ticket().await;
    let mut page = Rpc::connect(addr, &page_ticket).await;
    let _ = page.call("initialize", json!({})).await;
    for (method, params) in [
        (
            "mcp/app/view/expose",
            json!({ "viewId": "x", "server": "board", "resourceUri": "ui://board/app.html" }),
        ),
        (
            "mcp/app/view/result",
            json!({ "callId": "x", "error": "no" }),
        ),
    ] {
        let denied = page.call(method, params).await;
        assert_eq!(
            denied["error"]["details"]["code"], "forbidden",
            "配对网页不该能用 {method}：{denied}"
        );
    }

    // 模型调这颗工具（直接走登记处，页键取 GUI 那个线程的页）：推给 GUI，GUI 回结果。
    let views = root
        .require::<dock_spine::McpAppViews>(dock_spine::MCP_APP_VIEWS)
        .unwrap();
    let page_key = views.page_of("view-1").expect("view-1 记在线程那一页上");
    let running = {
        let views = (*views).clone();
        let page_key = page_key.clone();
        tokio::spawn(async move {
            views
                .call(
                    &page_key,
                    dock_base::types::ToolCall {
                        id: "c1".into(),
                        name: "app_board__get_selection".into(),
                        arguments: "{}".into(),
                    },
                )
                .await
        })
    };
    let pushed = gui
        .wait_notification("mcp/app/view/call", Duration::from_secs(5))
        .await;
    assert_eq!(pushed["params"]["viewId"], "view-1", "{pushed}");
    assert_eq!(pushed["params"]["name"], "get_selection", "{pushed}");
    assert!(
        pushed.get("__dockTrustedOnly").is_none(),
        "内部记号不上线：{pushed}"
    );
    let call_id = pushed["params"]["callId"].as_str().unwrap().to_string();
    let sent = gui
        .call(
            "mcp/app/view/result",
            json!({
                "callId": call_id,
                "result": { "content": [{ "type": "text", "text": "选中了「登录」" }] }
            }),
        )
        .await;
    assert_eq!(sent["result"]["delivered"], true, "{sent}");
    let out = running.await.unwrap();
    assert!(!out.is_error, "{}", out.content);
    assert!(out.content.contains("选中了「登录」"), "{}", out.content);
    // 配对网页那条连接上没有调用推送（它之后再问一个方法，收到的回包之前不该夹着推送）。
    let probe = page.send("mcp/app/tools", json!({})).await;
    let (_, notes) = page.collect(&[probe], Duration::from_secs(2)).await;
    assert!(
        notes.iter().all(|n| n["method"] != "mcp/app/view/call"),
        "配对网页收到了界面工具调用：{notes:?}"
    );

    // GUI 断开：在等的调用马上报错，工具收回。
    let running = {
        let views = (*views).clone();
        tokio::spawn(async move {
            views
                .call(
                    &page_key,
                    dock_base::types::ToolCall {
                        id: "c2".into(),
                        name: "app_board__get_selection".into(),
                        arguments: "{}".into(),
                    },
                )
                .await
        })
    };
    let _ = gui
        .wait_notification("mcp/app/view/call", Duration::from_secs(5))
        .await;
    drop(gui);
    let out = tokio::time::timeout(Duration::from_secs(5), running)
        .await
        .expect("断开后在等的调用要马上结束")
        .unwrap();
    assert!(
        out.is_error && out.content.contains("断开"),
        "{}",
        out.content
    );
    assert!(views.page_of("view-1").is_none(), "断开后收回");
}

/// `fs/write|mkdir|rename|trash`：GUI（受信连接）在文件面板里改工作区——保存（打开后被改过
/// 回 `conflict`）、新建、改名 / 移动、出不了工作区；改完下一轮 agent 收到一条提醒。配对来的
/// 网页一律 `forbidden`。废纸篓只测拒绝的路径：真扔会往跑测试那台机器的废纸篓里塞东西。
#[tokio::test]
async fn fs_edit_methods_write_for_trusted_clients_and_tell_the_agent() {
    let root = harness_root_with(Some(Arc::new(EchoReminders))).await;
    root.plugin(agent_presets(), ())
        .unwrap()
        .wait()
        .await
        .unwrap();
    root.plugin(
        dock_spine::tabs(),
        dock_spine::TabsConfig::headless(test_page_mount()),
    )
    .unwrap()
    .wait()
    .await
    .unwrap();
    root.plugin(dock_spine::user_edits(), ())
        .unwrap()
        .wait()
        .await
        .unwrap();
    let (addr, ticket, _serve) = serve_trusted(&root).await;
    let (mut gui, _) = Rpc::connect_as(addr, &ticket, GUI_ORIGIN).await;
    let init = gui.call("initialize", json!({})).await;
    assert_eq!(
        init["result"]["capabilities"]["workspaceEdit"], true,
        "{init}"
    );

    let dir = project_dir("fs-edit");
    std::fs::write(dir.join("notes.md"), "旧\n").unwrap();
    let started = gui
        .call("thread/start", json!({ "cwd": dir.display().to_string() }))
        .await;
    let id = started["result"]["thread"]["id"]
        .as_str()
        .unwrap_or_else(|| panic!("{started}"))
        .to_string();

    let read = gui
        .call("fs/read", json!({ "threadId": id, "path": "notes.md" }))
        .await;
    let base = read["result"]["modifiedMs"].as_u64().unwrap();
    let saved = gui
        .call(
            "fs/write",
            json!({ "threadId": id, "path": "notes.md", "text": "新\n", "baseModifiedMs": base }),
        )
        .await;
    assert_eq!(saved["result"]["path"], "notes.md", "{saved}");
    assert_eq!(
        std::fs::read_to_string(dir.join("notes.md")).unwrap(),
        "新\n"
    );
    let stale = gui
        .call(
            "fs/write",
            json!({ "threadId": id, "path": "notes.md", "text": "覆盖", "baseModifiedMs": 1 }),
        )
        .await;
    assert_eq!(stale["error"]["details"]["code"], "conflict", "{stale}");
    assert_eq!(
        std::fs::read_to_string(dir.join("notes.md")).unwrap(),
        "新\n"
    );

    // 字节（表格之类）：`data` 直接写；大的经 `fs/upload` 分块暂存再提交。
    assert_eq!(
        init["result"]["capabilities"]["workspaceEditBytes"], true,
        "{init}"
    );
    std::fs::write(dir.join("t.csv"), "a\n").unwrap();
    let bytes = gui
        .call(
            "fs/write",
            json!({ "threadId": id, "path": "t.csv", "data": "YSxiCg==" }),
        )
        .await;
    assert_eq!(bytes["result"]["size"], 4, "{bytes}");
    assert_eq!(std::fs::read_to_string(dir.join("t.csv")).unwrap(), "a,b\n");
    for (offset, data) in [(0, "eCx5"), (3, "Cg==")] {
        let up = gui
            .call(
                "fs/upload",
                json!({ "threadId": id, "uploadId": "gui-upload-1", "offset": offset, "data": data }),
            )
            .await;
        assert!(up["result"]["size"].as_u64().is_some(), "{up}");
    }
    // 漏了 offset：不能当成 0 把已经传好的清掉（提交后文件只剩最后一块）。
    let no_offset = gui
        .call(
            "fs/upload",
            json!({ "threadId": id, "uploadId": "gui-upload-1", "data": "eg==" }),
        )
        .await;
    assert_eq!(
        no_offset["error"]["details"]["code"], "invalid_params",
        "{no_offset}"
    );
    // 提交时带上总大小：对不上（少传了块）就不写。
    let short = gui
        .call(
            "fs/write",
            json!({ "threadId": id, "path": "t.csv", "uploadId": "gui-upload-1", "size": 9 }),
        )
        .await;
    assert_eq!(
        short["error"]["details"]["code"], "invalid_params",
        "{short}"
    );
    assert_eq!(std::fs::read_to_string(dir.join("t.csv")).unwrap(), "a,b\n");
    let committed = gui
        .call(
            "fs/write",
            json!({ "threadId": id, "path": "t.csv", "uploadId": "gui-upload-1", "size": 4 }),
        )
        .await;
    assert_eq!(committed["result"]["size"], 4, "{committed}");
    assert_eq!(std::fs::read_to_string(dir.join("t.csv")).unwrap(), "x,y\n");
    let both = gui
        .call(
            "fs/write",
            json!({ "threadId": id, "path": "t.csv", "text": "x", "data": "eA==" }),
        )
        .await;
    assert_eq!(both["error"]["details"]["code"], "invalid_params", "{both}");
    let create_bytes = gui
        .call(
            "fs/write",
            json!({ "threadId": id, "path": "new.bin", "data": "eA==", "create": true }),
        )
        .await;
    assert_eq!(
        create_bytes["error"]["details"]["code"], "invalid_params",
        "{create_bytes}"
    );
    use base64::Engine as _;
    let too_big = base64::engine::general_purpose::STANDARD.encode(vec![0u8; 4 * 1024 * 1024 + 1]);
    let big_chunk = gui
        .call(
            "fs/upload",
            json!({ "threadId": id, "uploadId": "gui-upload-2", "offset": 0, "data": too_big }),
        )
        .await;
    assert_eq!(
        big_chunk["error"]["details"]["code"], "invalid_params",
        "一块最多 4 MiB"
    );

    let made = gui
        .call(
            "fs/write",
            json!({ "threadId": id, "path": "docs/plan.md", "text": "# 计划", "create": true }),
        )
        .await;
    assert_eq!(made["result"]["path"], "docs/plan.md", "{made}");
    let again = gui
        .call(
            "fs/write",
            json!({ "threadId": id, "path": "docs/plan.md", "text": "x", "create": true }),
        )
        .await;
    assert_eq!(
        again["error"]["details"]["code"], "invalid_params",
        "{again}"
    );
    let mkdir = gui
        .call("fs/mkdir", json!({ "threadId": id, "path": "archive" }))
        .await;
    assert_eq!(mkdir["result"]["path"], "archive", "{mkdir}");
    let moved = gui
        .call(
            "fs/rename",
            json!({ "threadId": id, "from": "docs/plan.md", "to": "archive/plan.md" }),
        )
        .await;
    assert_eq!(moved["result"]["path"], "archive/plan.md", "{moved}");
    assert!(dir.join("archive/plan.md").exists());
    let escape = gui
        .call(
            "fs/write",
            json!({ "threadId": id, "path": "../out.md", "text": "x", "create": true }),
        )
        .await;
    assert_eq!(
        escape["error"]["details"]["code"], "invalid_params",
        "{escape}"
    );
    let trash_root = gui
        .call("fs/trash", json!({ "threadId": id, "path": "" }))
        .await;
    assert_eq!(
        trash_root["error"]["details"]["code"], "invalid_params",
        "{trash_root}"
    );

    // 下一轮：agent 这一步的历史里有一条列着这些改动的提醒（失败的不算）。
    let _ = gui
        .call("thread/subscribe", json!({ "threadId": id }))
        .await;
    let _ = gui
        .call("turn/start", json!({ "threadId": id, "message": "继续" }))
        .await;
    let mut reply = String::new();
    let start = tokio::time::Instant::now();
    loop {
        let left = Duration::from_secs(5).saturating_sub(start.elapsed());
        let msg = tokio::time::timeout(left, gui.read.next())
            .await
            .unwrap_or_else(|_| panic!("等这一轮结束超时：{reply}"))
            .unwrap()
            .unwrap();
        let note: Value = serde_json::from_str(&msg.into_text().unwrap()).unwrap();
        if note["method"] == "item/message_delta" {
            reply.push_str(note["params"]["delta"].as_str().unwrap_or(""));
        }
        if note["method"] == "turn/completed" {
            break;
        }
    }
    for want in [
        "用户刚在文件面板里直接改了工作区文件",
        "编辑 notes.md",
        "新建 docs/plan.md",
        "新建文件夹 archive/",
        "改名 / 移动 docs/plan.md → archive/plan.md",
        "编辑 t.csv",
    ] {
        assert!(reply.contains(want), "缺「{want}」：{reply}");
    }
    assert!(!reply.contains("out.md"), "失败的改动不该提醒：{reply}");

    let h = Harness::boot_with_pages().await;
    let page_ticket = h.pair_ticket().await;
    let mut page = Rpc::connect(h.addr, &page_ticket).await;
    let _ = page.call("initialize", json!({})).await;
    for (method, params) in [
        (
            "fs/write",
            json!({ "path": "x.md", "text": "x", "create": true }),
        ),
        ("fs/mkdir", json!({ "path": "x" })),
        ("fs/rename", json!({ "from": "a", "to": "b" })),
        ("fs/trash", json!({ "path": "a" })),
        (
            "fs/upload",
            json!({ "uploadId": "page-upload-1", "offset": 0, "data": "eA==" }),
        ),
    ] {
        let denied = page.call(method, params).await;
        assert_eq!(
            denied["error"]["details"]["code"], "forbidden",
            "配对网页不该能改文件（{method}）：{denied}"
        );
    }
}

/// `fs/dirs`：选目录。受信连接能列任意绝对路径下的子目录（不限会话、不照 `.gitignore`，
/// 只列目录、默认不列隐藏的、按名字排、超过上限截断前先排序）；相对路径拒绝、读不了回
/// `read_failed`；配对来的网页 `forbidden`。
#[cfg(unix)] // 用到权限位
#[tokio::test]
async fn fs_dirs_lists_subdirectories_for_trusted_connections_only() {
    let root = harness_root().await;
    let (addr, ticket, _serve) = serve_trusted(&root).await;
    let (mut gui, _) = Rpc::connect_as(addr, &ticket, GUI_ORIGIN).await;
    let init = gui.call("initialize", json!({})).await;
    assert_eq!(
        init["result"]["capabilities"]["directoryPicker"], true,
        "{init}"
    );

    let dir = project_dir("fs-dirs");
    for sub in ["beta", "Alpha", ".hidden", "target"] {
        std::fs::create_dir_all(dir.join(sub)).unwrap();
    }
    std::fs::write(dir.join(".gitignore"), "target/\n").unwrap();
    std::fs::write(dir.join("notes.md"), "x").unwrap();
    let path = dir.display().to_string();

    let listed = gui.call("fs/dirs", json!({ "path": path })).await;
    let names: Vec<&str> = listed["result"]["entries"]
        .as_array()
        .unwrap_or_else(|| panic!("{listed}"))
        .iter()
        .map(|e| e["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["Alpha", "beta", "target"], "{listed}");
    assert_eq!(listed["result"]["path"], path, "{listed}");
    assert_eq!(
        listed["result"]["parent"],
        dir.parent().unwrap().display().to_string(),
        "{listed}"
    );
    assert_eq!(
        listed["result"]["entries"][0]["path"],
        dir.join("Alpha").display().to_string(),
        "{listed}"
    );

    let with_hidden = gui
        .call("fs/dirs", json!({ "path": path, "hidden": true }))
        .await;
    assert_eq!(
        with_hidden["result"]["entries"].as_array().unwrap().len(),
        4,
        "{with_hidden}"
    );

    let relative = gui.call("fs/dirs", json!({ "path": "some/where" })).await;
    assert_eq!(
        relative["error"]["details"]["code"], "invalid_params",
        "{relative}"
    );
    let file = gui
        .call("fs/dirs", json!({ "path": dir.join("notes.md") }))
        .await;
    assert_eq!(file["error"]["details"]["code"], "invalid_params", "{file}");

    // 超过上限：回的是按名字排的前 1000 个，不是 read_dir 顺序里随便哪 1000 个。
    let many = project_dir("fs-dirs-many");
    for i in (0..1001).rev() {
        std::fs::create_dir(many.join(format!("d{i:04}"))).unwrap();
    }
    let capped = gui
        .call("fs/dirs", json!({ "path": many.display().to_string() }))
        .await;
    assert_eq!(capped["result"]["truncated"], true, "{capped}");
    let capped_names: Vec<&str> = capped["result"]["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["name"].as_str().unwrap())
        .collect();
    let expected: Vec<String> = (0..1000).map(|i| format!("d{i:04}")).collect();
    assert_eq!(capped_names, expected, "截断前要先排序");

    // 读不了（没权限）不是参数错：回 read_failed。root 读得了就不测这条。
    let locked = project_dir("fs-dirs-locked");
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).unwrap();
    }
    if std::fs::read_dir(&locked).is_err() {
        let unreadable = gui
            .call("fs/dirs", json!({ "path": locked.display().to_string() }))
            .await;
        assert_eq!(
            unreadable["error"]["details"]["code"], "read_failed",
            "{unreadable}"
        );
    }
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    let h = Harness::boot().await;
    let page_ticket = h.pair_ticket().await;
    let mut page = Rpc::connect(h.addr, &page_ticket).await;
    let _ = page.call("initialize", json!({})).await;
    let denied = page.call("fs/dirs", json!({ "path": path })).await;
    assert_eq!(
        denied["error"]["details"]["code"], "forbidden",
        "配对网页不该能列任意目录：{denied}"
    );
}

/// 工具结果里的图（cua-driver 截图之类）：`item/tool_completed` 带 `attachments`
/// 元数据（`index` 是在这次结果里的位置），像素走 `item/image`；归档后从落盘读也一样。
#[tokio::test]
async fn tool_images_are_listed_and_fetched_by_item() {
    let h = Harness::boot().await;
    let ticket = h.pair_ticket().await;
    let mut rpc = Rpc::connect(h.addr, &ticket).await;
    let init = rpc.call("initialize", json!({})).await;
    assert_eq!(init["result"]["capabilities"]["toolImages"], true, "{init}");

    // 1×1 PNG。
    let png: Vec<u8> = vec![
        0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0, 0, 0, 13, 0x49, 0x48, 0x44, 0x52, 0, 0,
        0, 1, 0, 0, 0, 1, 8, 6, 0, 0, 0, 0x1F, 0x15, 0xC4, 0x89, 0, 0, 0, 13, 0x49, 0x44, 0x41,
        0x54, 0x78, 0xDA, 0x63, 0xF8, 0xCF, 0xC0, 0xF0, 0x1F, 0, 0x05, 0x00, 0x01, 0xFF, 0x89,
        0x99, 0x3D, 0x1D, 0, 0, 0, 0, 0x49, 0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
    ];
    let image = |data: Vec<u8>| dock_spine::UserImage {
        digest: None,
        mime: "image/png".into(),
        data: data.into(),
        width: 1,
        height: 1,
    };
    let sessions = h.ctx.require::<Sessions>(SESSIONS).unwrap();
    sessions.append(LogEvent::User("看看桌面".into()));
    sessions.append(LogEvent::ToolExecute {
        id: "shot-1".into(),
        name: "mcp_cua-driver__get_window_state".into(),
        arguments: "{}".into(),
        content: "window tree".into(),
        // 第 0 张是空的（不投影、不占号），第 1 张才是真图。
        images: vec![image(Vec::new()), image(png.clone())],
        is_error: false,
    });
    tokio::time::sleep(Duration::from_millis(100)).await;

    let history = rpc
        .call("thread/history", json!({ "threadId": "live" }))
        .await;
    let completed = history["result"]["events"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["method"] == "item/tool_completed")
        .unwrap_or_else(|| panic!("{history}"))
        .clone();
    let attachments = &completed["payload"]["attachments"];
    assert_eq!(attachments.as_array().map(Vec::len), Some(1), "{completed}");
    assert_eq!(attachments[0]["index"], 1);
    assert_eq!(attachments[0]["mimeType"], "image/png");

    use base64::Engine;
    let want = base64::engine::general_purpose::STANDARD.encode(&png);
    let got = rpc
        .call(
            "item/image",
            json!({ "threadId": "live", "itemId": "shot-1", "index": 1 }),
        )
        .await;
    assert_eq!(got["result"]["data"], want, "{got}");
    assert_eq!(got["result"]["width"], 1);

    let empty = rpc
        .call(
            "item/image",
            json!({ "threadId": "live", "itemId": "shot-1", "index": 0 }),
        )
        .await;
    assert_eq!(empty["error"]["details"]["code"], "not_found", "{empty}");
    let missing = rpc
        .call(
            "item/image",
            json!({ "threadId": "live", "itemId": "nope" }),
        )
        .await;
    assert_eq!(missing["error"]["details"]["code"], "not_found");

    // 归档（关掉）之后从落盘读回来。
    let archived = rpc
        .call("thread/archive", json!({ "threadId": "live" }))
        .await;
    let id = archived["result"]["thread"]["id"]
        .as_str()
        .unwrap_or_else(|| panic!("{archived}"))
        .to_string();
    let from_disk = rpc
        .call(
            "item/image",
            json!({ "threadId": id, "itemId": "shot-1", "index": 1 }),
        )
        .await;
    assert_eq!(from_disk["result"]["data"], want, "{from_disk}");
}

/// 旧的内置画布（`canvas/*`）已经收口到画布 MCP App：能力不再声明、方法不认。
/// `mcp/app/result` 按会话目录找模型那次调用的原始结果：开着的页用它正在写的会话，
/// 关掉的会话从名册找目录。
#[tokio::test]
async fn app_records_follow_the_session_dir_and_old_canvas_methods_are_gone() {
    let root = harness_root_with(None).await;
    root.plugin(agent_presets(), ())
        .unwrap()
        .wait()
        .await
        .unwrap();
    root.plugin(
        dock_spine::tabs(),
        dock_spine::TabsConfig::headless(test_page_mount()),
    )
    .unwrap()
    .wait()
    .await
    .unwrap();
    let (addr, ticket, _serve) = serve_trusted(&root).await;
    let (mut gui, _) = Rpc::connect_as(addr, &ticket, GUI_ORIGIN).await;
    let init = gui.call("initialize", json!({})).await;
    assert!(
        init["result"]["capabilities"].get("canvas").is_none(),
        "{init}"
    );
    let gone = gui.call("canvas/list", json!({})).await;
    assert_eq!(gone["error"]["code"], -32601, "{gone}");

    let dir = project_dir("app-records");
    let started = gui
        .call("thread/start", json!({ "cwd": dir.display().to_string() }))
        .await;
    let id = started["result"]["thread"]["id"]
        .as_str()
        .unwrap_or_else(|| panic!("{started}"))
        .to_string();
    // 聊一句：会话落盘、进名册（关掉之后要从名册找回目录）。
    let _ = gui
        .call("thread/subscribe", json!({ "threadId": id }))
        .await;
    let sent = gui
        .call(
            "turn/start",
            json!({ "threadId": id, "message": "画个看板" }),
        )
        .await;
    assert!(sent.get("error").is_none(), "{sent}");
    gui.wait_notification("turn/completed", Duration::from_secs(5))
        .await;
    let records = dock_spine::sessions_cwd_dir(&dir)
        .join(&id)
        .join(dock_spine::APP_RECORD_DIR);
    std::fs::create_dir_all(&records).unwrap();
    std::fs::write(
        records.join("call-1.json"),
        json!({ "server": "canvas", "tool": "canvas_html", "resourceUri": "ui://canvas/board.html",
                "arguments": {}, "result": { "content": [], "structuredContent": { "rev": 3 } } })
        .to_string(),
    )
    .unwrap();
    let open = gui
        .call(
            "mcp/app/result",
            json!({ "threadId": id, "toolCallId": "call-1" }),
        )
        .await;
    assert_eq!(
        open["result"]["call"]["result"]["structuredContent"]["rev"], 3,
        "{open}"
    );

    let closed = gui.call("thread/close", json!({ "threadId": id })).await;
    assert!(closed.get("error").is_none(), "{closed}");
    let closed = gui
        .call(
            "mcp/app/result",
            json!({ "threadId": id, "toolCallId": "call-1" }),
        )
        .await;
    assert_eq!(
        closed["result"]["call"]["tool"], "canvas_html",
        "关掉的会话从名册找目录：{closed}"
    );
}

/// 收推送直到 `done` 命中，回途中收到的全部推送（含命中那条）。
async fn notes_until(
    rpc: &mut Rpc,
    deadline: Duration,
    done: impl Fn(&Value) -> bool,
) -> Vec<Value> {
    let start = tokio::time::Instant::now();
    let mut seen = Vec::new();
    loop {
        let left = deadline.saturating_sub(start.elapsed());
        let msg = tokio::time::timeout(left, rpc.read.next())
            .await
            .unwrap_or_else(|_| panic!("timed out; got {seen:#?}"))
            .expect("ws closed")
            .unwrap();
        let value: Value = serde_json::from_str(&msg.into_text().unwrap()).unwrap();
        let hit = done(&value);
        seen.push(value);
        if hit {
            return seen;
        }
    }
}

/// 收掉眼下已经到了的推送（一条都没有就马上回）。
async fn drain_notes(rpc: &mut Rpc) -> Vec<Value> {
    let mut seen = Vec::new();
    while let Ok(Some(Ok(msg))) =
        tokio::time::timeout(Duration::from_millis(50), rpc.read.next()).await
    {
        if let Ok(text) = msg.into_text() {
            if let Ok(value) = serde_json::from_str::<Value>(&text) {
                seen.push(value);
            }
        }
    }
    seen
}

fn agent_status_is(note: &Value, status: &str) -> bool {
    note["method"] == "subagent/updated" && note["params"]["agent"]["status"] == status
}

fn run_status_is(note: &Value, status: &str) -> bool {
    note["method"] == "workflow/updated" && note["params"]["run"]["status"] == status
}

/// 工作流在 dock.1 上看得见，而且归起它的那个线程：桌面端每个会话都是一页（`main#N`），
/// 以前 run 一律按第 1 页走，起工作流的会话什么都收不到。run 的变化推 `workflow/updated`，
/// 它派的子代理照常推 `subagent/updated`（`toolCallId` 为 `null`）；`workflow/list` 补中途
/// 接入，别的线程查不到、停不了。
#[tokio::test]
async fn workflows_project_onto_the_thread_that_started_them() {
    let root = harness_root_with(Some(Arc::new(EchoLastUser))).await;
    root.plugin(agent_presets(), ())
        .unwrap()
        .wait()
        .await
        .unwrap();
    root.plugin(tool_task(), TaskConfig::default())
        .unwrap()
        .wait()
        .await
        .unwrap();
    root.plugin(dock_spine::tool_workflow(), ())
        .unwrap()
        .wait()
        .await
        .unwrap();
    root.plugin(
        dock_spine::tabs(),
        dock_spine::TabsConfig::headless(test_page_mount()),
    )
    .unwrap()
    .wait()
    .await
    .unwrap();
    let h = Harness::boot_on(root).await;
    let ticket = h.pair_ticket().await;
    let mut rpc = Rpc::connect(h.addr, &ticket).await;
    let init = rpc.call("initialize", json!({})).await;
    assert_eq!(init["result"]["capabilities"]["workflows"], true, "{init}");
    let dir = project_dir("workflow-page");
    let started = rpc
        .call("thread/start", json!({ "cwd": dir.display().to_string() }))
        .await;
    let id = started["result"]["thread"]["id"]
        .as_str()
        .unwrap_or_else(|| panic!("{started}"))
        .to_string();
    let _ = rpc
        .call("thread/subscribe", json!({ "threadId": id }))
        .await;
    let page = h
        .ctx
        .require::<dock_spine::Tabs>(dock_spine::TABS)
        .unwrap()
        .contexts()
        .into_iter()
        .find(|c| {
            c.get::<Sessions>(SESSIONS)
                .is_some_and(|s| s.identity() != "main")
        })
        .expect("thread/start 开出的那一页");

    let script = r#"
let meta = #{ name: "page-probe", title: "探一下", description: "两个子代理", phases: [#{ title: "Look" }] };
phase("Look");
let a = agent("first", #{ label: "a", title: "先看  一遍" });
let b = agent("second", #{ label: "b" });
log("看了 2 处");
complete(#{ report: "done", data: #{ kind: "probe", n: 2 } });
"#;
    let tools = h.ctx.require::<Tools>(TOOLS).unwrap();
    let launched = tools
        .execute_on(
            &page,
            ToolCall {
                id: "call-wf".into(),
                name: "workflow".into(),
                arguments: json!({ "source": { "type": "script", "script": script } }).to_string(),
            },
        )
        .await;
    assert!(launched.content.contains("run_id"), "{}", launched.content);

    let notes = notes_until(&mut rpc, Duration::from_secs(10), |n| {
        run_status_is(n, "completed")
    })
    .await;
    let done = &notes.last().unwrap()["params"];
    assert_eq!(done["threadId"], id.as_str(), "推给起它的那个线程");
    let run = &done["run"];
    assert_eq!(run["toolCallId"], "call-wf");
    let revisions: Vec<u64> = notes
        .iter()
        .filter(|n| n["method"] == "workflow/updated")
        .map(|n| n["params"]["run"]["revision"].as_u64().unwrap())
        .collect();
    // 两个孩子几乎同时变时，两次推送可能都读到最新那份：不减即可，最后一份最新。
    assert!(
        revisions.windows(2).all(|w| w[0] <= w[1]) && revisions.first() < revisions.last(),
        "revision 不能倒退：{revisions:?}"
    );
    assert_eq!(run["name"], "page-probe");
    assert_eq!(run["phases"][0]["title"], "Look");
    assert_eq!(run["title"], "探一下");
    assert_eq!(run["phaseRuns"][0]["title"], "Look");
    assert_eq!(run["phaseRuns"][0]["note"], "看了 2 处");
    assert!(run["phaseRuns"][0]["durationMs"].is_u64(), "{run}");
    assert_eq!(run["agents"][0]["title"], "先看 一遍", "多余的空白收掉");
    assert!(run["agents"][1]["title"].is_null(), "{run}");
    assert_eq!(run["resultView"]["report"], "done");
    assert_eq!(run["result"], "report: done", "data 不进给人看的结果");
    assert_eq!(run["resultData"], json!({ "kind": "probe", "n": 2 }));
    let agents = run["agents"].as_array().unwrap();
    assert_eq!(agents.len(), 2, "{run}");
    for (agent, label) in agents.iter().zip(["a", "b"]) {
        assert_eq!(agent["label"], label);
        assert_eq!(agent["status"], "completed", "{agent}");
        assert_eq!(agent["phase"], "Look");
        let agent_id = agent["agentId"].as_str().unwrap();
        assert!(
            notes.iter().any(|n| n["method"] == "subagent/updated"
                && n["params"]["agent"]["agentId"] == agent_id
                && n["params"]["agent"]["toolCallId"].is_null()),
            "run 派的子代理也要推到这个线程：{agent_id}"
        );
    }
    assert!(
        notes.iter().any(|n| run_status_is(n, "running")),
        "跑的过程中也要推：{notes:#?}"
    );

    let listed = rpc.call("workflow/list", json!({ "threadId": id })).await;
    let runs = listed["result"]["runs"].as_array().unwrap();
    assert_eq!(runs.len(), 1, "{listed}");
    let run_id = runs[0]["runId"].as_str().unwrap().to_string();
    let other = rpc
        .call("workflow/list", json!({ "threadId": "live" }))
        .await;
    assert_eq!(
        other["result"]["runs"],
        json!([]),
        "第 1 页不该看到别的线程的 run"
    );

    // 内联脚本按名字查不回来：流程图按 run 启动时那份脚本画。
    let outlined = rpc
        .call(
            "workflow/outline",
            json!({ "threadId": id, "runId": run_id }),
        )
        .await;
    let nodes = &outlined["result"]["nodes"];
    assert_eq!(nodes[0]["type"], "phase", "{outlined}");
    assert_eq!(nodes[1]["agent"]["label"], "a", "{outlined}");
    assert_eq!(nodes[2]["agent"]["label"], "b", "{outlined}");
    assert_eq!(nodes[3]["type"], "log", "{outlined}");
    assert_eq!(nodes[4]["type"], "finish", "{outlined}");
    assert_eq!(outlined["result"]["meta"]["name"], "page-probe");
    let foreign_outline = rpc
        .call(
            "workflow/outline",
            json!({ "threadId": "live", "runId": run_id }),
        )
        .await;
    assert_eq!(
        foreign_outline["error"]["details"]["code"], "not_found",
        "{foreign_outline}"
    );

    let stopped = rpc
        .call("workflow/stop", json!({ "threadId": id, "runId": run_id }))
        .await;
    assert_eq!(
        stopped["result"]["stopped"], false,
        "已经结束的停不了：{stopped}"
    );
    let foreign = rpc
        .call(
            "workflow/stop",
            json!({ "threadId": "live", "runId": run_id }),
        )
        .await;
    assert_eq!(
        foreign["error"]["details"]["code"], "not_found",
        "{foreign}"
    );
}

/// `vcs/diff`：受信连接在项目目录里拿到一条只读 diff 命令的输出（code-review 的批注靠它画到
/// 差异视图上）；不是只读 diff 形状的命令拒掉；配对来的网页连接不能用。
#[tokio::test]
async fn vcs_diff_runs_only_read_only_diff_commands_for_trusted_clients() {
    let root = harness_root().await;
    root.plugin(agent_presets(), ())
        .unwrap()
        .wait()
        .await
        .unwrap();
    root.plugin(
        dock_spine::tabs(),
        dock_spine::TabsConfig::headless(test_page_mount()),
    )
    .unwrap()
    .wait()
    .await
    .unwrap();
    let (addr, ticket, _serve) = serve_trusted(&root).await;
    let (mut gui, _) = Rpc::connect_as(addr, &ticket, GUI_ORIGIN).await;
    let _ = gui.call("initialize", json!({})).await;
    let dir = project_dir("vcs-diff");
    let git = |args: &[&str]| {
        let ok = std::process::Command::new("git")
            .args(args)
            .current_dir(&dir)
            .output()
            .unwrap()
            .status
            .success();
        assert!(ok, "git {args:?}");
    };
    git(&["init", "-q"]);
    git(&["config", "user.email", "t@t"]);
    git(&["config", "user.name", "t"]);
    std::fs::write(dir.join("a.txt"), "one\n").unwrap();
    git(&["add", "."]);
    git(&["commit", "-qm", "base"]);
    std::fs::write(dir.join("a.txt"), "one\ntwo\n").unwrap();
    let started = gui
        .call("thread/start", json!({ "cwd": dir.display().to_string() }))
        .await;
    let id = started["result"]["thread"]["id"]
        .as_str()
        .unwrap()
        .to_string();

    let got = gui
        .call(
            "vcs/diff",
            json!({ "threadId": id, "command": "git diff HEAD" }),
        )
        .await;
    assert_eq!(got["result"]["available"], true, "{got}");
    assert!(
        got["result"]["diff"].as_str().unwrap().contains("+two"),
        "{got}"
    );

    for bad in [
        "rm -rf .",
        "git diff --output=x",
        "git push",
        "gh api repos/o/r",
    ] {
        let refused = gui
            .call("vcs/diff", json!({ "threadId": id, "command": bad }))
            .await;
        assert_eq!(
            refused["error"]["details"]["code"], "invalid_params",
            "{bad}: {refused}"
        );
    }
    assert!(!dir.join("x").exists(), "--output 不能真的写出文件");

    // 配对来的网页（不受信）不能用。
    let h = Harness::boot().await;
    let page_ticket = h.pair_ticket().await;
    let mut page = Rpc::connect(h.addr, &page_ticket).await;
    let _ = page.call("initialize", json!({})).await;
    let denied = page
        .call(
            "vcs/diff",
            json!({ "threadId": "live", "command": "git diff HEAD" }),
        )
        .await;
    assert_eq!(denied["error"]["details"]["code"], "forbidden", "{denied}");
}

/// 子代理在 dock.1 上看得见：状态推 `subagent/updated`，它自己的对话包成父线程上的
/// `subagent/event`，`subagent/list` / `history` 补中途接入，`send` / `stop` 能用。
#[tokio::test]
async fn subagents_project_onto_the_thread_that_started_them() {
    let root = harness_root_with(Some(Arc::new(EchoLastUser))).await;
    root.plugin(agent_presets(), ())
        .unwrap()
        .wait()
        .await
        .unwrap();
    root.plugin(tool_task(), TaskConfig::default())
        .unwrap()
        .wait()
        .await
        .unwrap();
    let h = Harness::boot_on(root).await;
    let ticket = h.pair_ticket().await;
    let mut rpc = Rpc::connect(h.addr, &ticket).await;
    let _ = rpc.call("initialize", json!({})).await;
    let _ = rpc
        .call("thread/subscribe", json!({ "threadId": "live" }))
        .await;

    let tools = h.ctx.require::<Tools>(TOOLS).unwrap();
    let started = tools
        .execute(ToolCall {
            id: "call-1".into(),
            name: "task".into(),
            arguments: json!({
                "prompt": "hi kid",
                "description": "看一眼",
                "subagent_type": "explore",
                "run_in_background": true,
            })
            .to_string(),
        })
        .await;
    assert!(started.content.contains("agent_id:"), "{}", started.content);

    let notes = notes_until(&mut rpc, Duration::from_secs(5), |n| {
        agent_status_is(n, "idle")
    })
    .await;
    let idle = notes.last().unwrap()["params"]["agent"].clone();
    assert_eq!(idle["toolCallId"], "call-1");
    assert_eq!(idle["description"], "看一眼");
    assert_eq!(idle["role"], "探索");
    assert_eq!(idle["threadId"], Value::Null, "agent 里不该混进线程字段");
    let agent_id = idle["agentId"].as_str().unwrap().to_string();
    assert!(
        notes.iter().any(|n| agent_status_is(n, "running")),
        "{notes:#?}"
    );
    let child: Vec<&Value> = notes
        .iter()
        .filter(|n| n["method"] == "subagent/event")
        .inspect(|n| assert_eq!(n["params"]["agentId"], agent_id.as_str()))
        .map(|n| &n["params"]["event"])
        .collect();
    assert!(
        child.iter().any(|e| e["method"] == "item/user_message"
            && e["payload"]["content"].as_str().unwrap().contains("hi kid")),
        "子代理的任务要作为它的第一条消息推出来：{child:#?}"
    );
    assert!(child.iter().any(|e| e["method"] == "item/message_delta"));
    assert_eq!(
        child.last().unwrap()["method"],
        "turn/completed",
        "子代理停下要收掉它那一轮"
    );
    // 子代理的事件不进父线程自己的历史。
    let parent = rpc
        .call("thread/history", json!({ "threadId": "live" }))
        .await;
    assert!(
        !parent["result"]["events"].to_string().contains("hi kid"),
        "{parent}"
    );

    let listed = rpc
        .call("subagent/list", json!({ "threadId": "live" }))
        .await;
    let agents = listed["result"]["agents"].as_array().unwrap();
    assert_eq!(agents.len(), 1, "{listed}");
    assert_eq!(agents[0]["agentId"], agent_id.as_str());
    assert_eq!(agents[0]["status"], "idle");
    assert_eq!(agents[0]["toolCalls"], 0);
    assert_eq!(agents[0]["approval"], "inherit", "没单独设过就跟这一页");
    assert_eq!(agents[0]["readOnly"], true, "探索是只读角色");

    // 放宽权限门：配对来的网页（不受信）不能设。
    let denied = rpc
        .call(
            "subagent/approval/set",
            json!({ "threadId": "live", "agentId": agent_id, "mode": "auto" }),
        )
        .await;
    assert_eq!(denied["error"]["details"]["code"], "forbidden", "{denied}");
    let listed = rpc
        .call("subagent/list", json!({ "threadId": "live" }))
        .await;
    assert_eq!(
        listed["result"]["agents"][0]["approval"], "inherit",
        "被拒的不能生效：{listed}"
    );
    // 受信连接（设备令牌）才能设。
    let (_device, token) = devices::add("subagent-approval-test").unwrap();
    let mut gui = Rpc::open(h.addr, PAGE_ORIGIN).await;
    let auth = gui
        .call("connection/authenticate", json!({ "token": token }))
        .await;
    assert_eq!(auth["result"]["ok"], true, "{auth}");
    let _ = gui.call("initialize", json!({})).await;

    // 单独给它设档位：回新档位，活着的另推一条 subagent/updated，列表跟着变。
    let set = gui
        .call(
            "subagent/approval/set",
            json!({ "threadId": "live", "agentId": agent_id, "mode": "auto" }),
        )
        .await;
    assert_eq!(set["result"]["approval"], "auto", "{set}");
    notes_until(&mut rpc, Duration::from_secs(5), |n| {
        n["method"] == "subagent/updated" && n["params"]["agent"]["approval"] == "auto"
    })
    .await;
    let listed = rpc
        .call("subagent/list", json!({ "threadId": "live" }))
        .await;
    assert_eq!(
        listed["result"]["agents"][0]["approval"], "auto",
        "{listed}"
    );
    let bad = gui
        .call(
            "subagent/approval/set",
            json!({ "threadId": "live", "agentId": agent_id, "mode": "yolo" }),
        )
        .await;
    assert!(bad["error"].is_object(), "{bad}");
    let nobody = gui
        .call(
            "subagent/approval/set",
            json!({ "threadId": "live", "agentId": "nobody", "mode": "ask" }),
        )
        .await;
    assert_eq!(nobody["error"]["details"]["code"], "not_found", "{nobody}");
    let back = gui
        .call(
            "subagent/approval/set",
            json!({ "threadId": "live", "agentId": agent_id, "mode": "inherit" }),
        )
        .await;
    assert_eq!(back["result"]["approval"], "inherit", "{back}");
    devices::revoke("subagent-approval-test").unwrap();

    let history = rpc
        .call(
            "subagent/history",
            json!({ "threadId": "live", "agentId": agent_id }),
        )
        .await;
    let events = history["result"]["events"].as_array().unwrap();
    assert_eq!(events.len(), child.len(), "历史和推送是同一份投影");
    assert_eq!(events[0]["seq"], child[0]["seq"]);

    let sent = rpc
        .call(
            "subagent/send",
            json!({ "threadId": "live", "agentId": agent_id, "message": "again" }),
        )
        .await;
    assert_eq!(sent["result"]["ok"], true, "{sent}");
    let notes = notes_until(&mut rpc, Duration::from_secs(5), |n| {
        agent_status_is(n, "idle")
    })
    .await;
    assert!(notes.iter().any(|n| n["method"] == "subagent/event"
        && n["params"]["event"]["method"] == "item/user_message"
        && n["params"]["event"]["payload"]["content"] == "again"));

    let stopped = rpc
        .call(
            "subagent/stop",
            json!({ "threadId": "live", "agentId": agent_id }),
        )
        .await;
    assert_eq!(stopped["result"]["stopped"], true, "{stopped}");
    notes_until(&mut rpc, Duration::from_secs(5), |n| {
        n["method"] == "subagent/updated"
            && matches!(
                n["params"]["agent"]["status"].as_str(),
                Some("completed" | "cancelled")
            )
    })
    .await;
    let started_before = rpc
        .call("subagent/list", json!({ "threadId": "live" }))
        .await["result"]["agents"][0]["startedAt"]
        .clone();
    // 收掉的子代理：同一个 id 复活接着聊；用户开的这一轮结果不叫醒父级。
    let after = rpc
        .call(
            "subagent/send",
            json!({ "threadId": "live", "agentId": agent_id, "message": "revived" }),
        )
        .await;
    assert_eq!(after["result"]["revived"], true, "{after}");
    let notes = notes_until(&mut rpc, Duration::from_secs(5), |n| {
        agent_status_is(n, "idle") && n["params"]["agent"]["agentId"] == agent_id.as_str()
    })
    .await;
    assert!(
        notes.iter().any(|n| n["method"] == "subagent/event"
            && n["params"]["event"]["method"] == "item/user_message"
            && n["params"]["event"]["payload"]["content"] == "revived"),
        "复活的这一轮以用户原话开头：{notes:#?}"
    );
    tokio::time::sleep(Duration::from_millis(300)).await;
    let quiet = drain_notes(&mut rpc).await;
    assert!(
        !notes
            .iter()
            .chain(quiet.iter())
            .any(|n| n["method"] == "turn/started"),
        "用户开的一轮不叫醒父级：{notes:#?} {quiet:#?}"
    );
    let listed = rpc
        .call("subagent/list", json!({ "threadId": "live" }))
        .await;
    let agents = listed["result"]["agents"].as_array().unwrap();
    assert_eq!(agents.len(), 1, "复活不多出一个：{listed}");
    assert_eq!(agents[0]["agentId"], agent_id.as_str());
    assert_eq!(
        agents[0]["startedAt"], started_before,
        "启动时刻沿用第一次的"
    );
    assert_eq!(agents[0]["toolCallId"], "call-1");
    // 再停掉，后面的历史回放照旧。
    let _ = rpc
        .call(
            "subagent/stop",
            json!({ "threadId": "live", "agentId": agent_id }),
        )
        .await;
    notes_until(&mut rpc, Duration::from_secs(5), |n| {
        n["method"] == "subagent/updated"
            && matches!(
                n["params"]["agent"]["status"].as_str(),
                Some("completed" | "cancelled")
            )
    })
    .await;
    // 收掉后网关丢了它的实时投影，历史改按它的会话回放：还得看得到整段过程。
    let replayed = rpc
        .call(
            "subagent/history",
            json!({ "threadId": "live", "agentId": agent_id }),
        )
        .await;
    let replayed = replayed["result"]["events"].as_array().unwrap();
    for needle in ["hi kid", "again", "revived"] {
        assert!(
            replayed.iter().any(|e| e["method"] == "item/user_message"
                && e["payload"]["content"].as_str().unwrap().contains(needle)),
            "收掉后的历史里少了 {needle}：{replayed:#?}"
        );
    }

    let missing = rpc
        .call(
            "subagent/history",
            json!({ "threadId": "live", "agentId": "nope" }),
        )
        .await;
    assert!(missing.get("error").is_some(), "{missing}");
}

/// 父会话落盘时，子代理的对话落在 `<会话>/subagents/<id>/`：会话关掉（这里用归档，
/// 和 `/new` 一样）后 `thread/list` 带子代理计数，`subagent/list` / `history` 从盘上读。
#[tokio::test]
async fn subagents_of_a_closed_thread_are_read_from_disk() {
    let root = harness_root_with(Some(Arc::new(EchoLastUser))).await;
    root.plugin(agent_presets(), ())
        .unwrap()
        .wait()
        .await
        .unwrap();
    root.plugin(tool_task(), TaskConfig::default())
        .unwrap()
        .wait()
        .await
        .unwrap();
    let h = Harness::boot_on(root).await;
    let sessions = h.ctx.require::<Sessions>(SESSIONS).unwrap();
    // 和真会话一样记下落盘时的预设（`meta.json` 的 `preset_id`）。
    sessions.seed_preset_if_unset("code");
    sessions.attach_disk();
    sessions.append(LogEvent::User("派个子代理看看".into()));
    let parent_id = sessions.live_session_id();
    let ticket = h.pair_ticket().await;
    let mut rpc = Rpc::connect(h.addr, &ticket).await;
    let _ = rpc.call("initialize", json!({})).await;
    let _ = rpc
        .call("thread/subscribe", json!({ "threadId": "live" }))
        .await;

    let tools = h.ctx.require::<Tools>(TOOLS).unwrap();
    let started = tools
        .execute(ToolCall {
            id: "call-disk".into(),
            name: "task".into(),
            arguments: json!({
                "prompt": "落盘的孩子",
                "description": "落盘测试",
                "subagent_type": "explore",
                "run_in_background": true,
            })
            .to_string(),
        })
        .await;
    assert!(started.content.contains("agent_id:"), "{}", started.content);
    let notes = notes_until(&mut rpc, Duration::from_secs(5), |n| {
        agent_status_is(n, "idle")
    })
    .await;
    let agent_id = notes.last().unwrap()["params"]["agent"]["agentId"]
        .as_str()
        .unwrap()
        .to_string();

    let dir = sessions
        .existing_session_dir()
        .expect("parent is on disk")
        .join("subagents")
        .join(&agent_id);
    let meta: Value =
        serde_json::from_str(&std::fs::read_to_string(dir.join("subagent.json")).unwrap()).unwrap();
    assert_eq!(meta["status"], "idle", "{meta}");
    assert_eq!(meta["toolCallId"], "call-disk", "{meta}");
    assert_eq!(meta["description"], "落盘测试", "{meta}");
    let history = std::fs::read_to_string(dir.join("chat_history.jsonl")).unwrap();
    assert!(history.contains("落盘的孩子"), "{history}");

    // 归档：父会话不再是开着的页，只在名册里。
    sessions.archive_current();
    assert_ne!(sessions.live_session_id(), parent_id);
    // 根上换成没有 explore 角色的预设：关着的线程要按它自己落盘时的预设叫角色（「探索」），
    // 不是跟着根上现在的预设走（那样会退成原始的 `explore`）。用 `pin` 不用 `apply`：
    // `apply` 会写共用 `$DOCK_HOME` 的 roster.yml，并行的别的用例会读到 warden。
    h.ctx
        .require::<AgentPresets>(AGENT_PRESETS)
        .unwrap()
        .pin("warden")
        .unwrap();

    let listed = rpc.call("thread/list", json!({ "scope": "all" })).await;
    let row = listed["result"]["threads"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["id"] == json!(parent_id))
        .cloned()
        .unwrap_or_else(|| panic!("closed parent missing: {listed}"));
    assert_eq!(row["open"], false, "{row}");
    assert_eq!(row["subagentCount"], 1, "{row}");

    let agents = rpc
        .call("subagent/list", json!({ "threadId": parent_id }))
        .await;
    let agents = agents["result"]["agents"].as_array().unwrap().clone();
    assert_eq!(agents.len(), 1, "{agents:?}");
    assert_eq!(agents[0]["role"], "探索", "{agents:?}");
    assert_eq!(agents[0]["agentId"], agent_id.as_str());
    assert_eq!(agents[0]["persisted"], true);
    // 盘上停在 idle、人已不在这一页：报 completed。
    assert_eq!(agents[0]["status"], "completed");
    assert_eq!(agents[0]["role"], "探索");

    let replayed = rpc
        .call(
            "subagent/history",
            json!({ "threadId": parent_id, "agentId": agent_id }),
        )
        .await;
    let events = replayed["result"]["events"].as_array().unwrap();
    assert!(
        events.iter().any(|e| e["method"] == "item/user_message"
            && e["payload"]["content"]
                .as_str()
                .unwrap()
                .contains("落盘的孩子")),
        "{replayed}"
    );
    assert_eq!(replayed["result"]["agent"]["persisted"], true);
    // 盘上的不能发消息（复活是另一件事）。
    let sent = rpc
        .call(
            "subagent/send",
            json!({ "threadId": parent_id, "agentId": agent_id, "message": "x" }),
        )
        .await;
    assert!(sent.get("error").is_some(), "{sent}");
    // 别的会话拿这个 id 查不到。
    let other = rpc
        .call(
            "subagent/history",
            json!({ "threadId": "live", "agentId": "../../etc" }),
        )
        .await;
    assert!(other.get("error").is_some(), "{other}");
}

/// `auth/status` 里有账号邮箱：**只给受信连接**。早先它是核心方法，不进方法表，
/// 拿到的是默认策略（`trusted_only: false`）——配对来的网页也能读。`"auth/"` 前缀
/// 只管「登记进方法表时必须受信」，管不到核心方法。
#[tokio::test]
async fn auth_status_is_for_the_trusted_gui_only() {
    let root = harness_root().await;
    root.plugin(dock_spine::auth_manager(), ())
        .unwrap()
        .wait()
        .await
        .unwrap();
    root.plugin(dock_spine::chatgpt_auth(), ())
        .unwrap()
        .wait()
        .await
        .unwrap();
    // 隔离的 DOCK_HOME 里摆一个已登录的账号。
    let store = dock_spine::CredentialStore::default_store();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    store
        .save(&dock_spine::Credential {
            schema_version: 1,
            generation: 1,
            email: Some("someone@example.com".into()),
            issuer: "https://auth.openai.com".into(),
            subject: "sub-1".into(),
            client_id: "oaiapp_gw".into(),
            id_token: "id-SECRET".into(),
            access_token: "at-SECRET".into(),
            refresh_token: "rt-SECRET".into(),
            expires_at: now + 3600,
            scopes: vec!["openid".into(), "chatgpt.tokens.use.direct".into()],
            saved_at: now,
            ext_agent_host_id: "urn:uuid:test".into(),
        })
        .unwrap();
    store.set_active("oaiapp_gw").unwrap();
    let (addr, ticket, _serve) = serve_trusted(&root).await;

    let (mut gui, auth) = Rpc::connect_as(addr, &ticket, GUI_ORIGIN).await;
    assert_eq!(auth["result"]["ok"], true, "{auth}");
    let _ = gui.call("initialize", json!({})).await;
    let status = gui.call("auth/status", json!({})).await;
    let provider = &status["result"]["providers"][0];
    assert_eq!(provider["id"], "chatgpt", "{status}");
    assert_eq!(provider["displayName"], "ChatGPT", "{status}");
    assert_eq!(provider["activeClientId"], "oaiapp_gw", "{status}");
    assert_eq!(provider["accounts"][0]["email"], "someone@example.com");
    assert_eq!(provider["accounts"][0]["signedIn"], true);
    assert_eq!(provider["accounts"][0]["planUsage"], true);
    // 自动发现的模型：还没拉过就是空表（字段在，界面不用判断有没有）。
    assert_eq!(provider["models"], json!([]), "{status}");
    assert!(
        !status.to_string().contains("SECRET"),
        "不给任何 token：{status}"
    );
    // ChatGPT 那条没有额度接口：`usage` 是 null（不是错误），也不发网络请求。
    let usage = gui
        .call("auth/usage", json!({ "provider": "chatgpt" }))
        .await;
    assert_eq!(usage["result"]["provider"], "chatgpt", "{usage}");
    assert!(usage["result"]["usage"].is_null(), "{usage}");

    // 配对来的网页：GUI 批准一次配对，拿网页的 ticket。
    let http = http_client();
    let created: Value = http
        .post(format!("http://{addr}/v1/pairing/requests"))
        .header("Origin", PAGE_ORIGIN)
        .json(&json!({ "application": "page" }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let request_id = created["pairingRequestId"].as_str().unwrap().to_string();
    let approved = gui
        .call(
            "pairing/resolve",
            json!({ "id": request_id, "approve": true }),
        )
        .await;
    assert!(approved.get("error").is_none(), "{approved}");
    let exchanged: Value = http
        .post(format!("http://{addr}/v1/pairing/exchanges"))
        .header("Origin", PAGE_ORIGIN)
        .json(&json!({ "pairingRequestId": request_id }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let page_ticket = exchanged["ticket"].as_str().unwrap().to_string();
    let mut page = Rpc::connect(addr, &page_ticket).await;
    let _ = page.call("initialize", json!({})).await;
    for method in [
        "auth/status",
        "auth/login",
        "auth/logout",
        "auth/cancel",
        "auth/models",
        "auth/usage",
    ] {
        let denied = page.call(method, json!({})).await;
        assert_eq!(
            denied["error"]["details"]["code"], "forbidden",
            "{method} 不该对配对网页开放：{denied}"
        );
    }
}

/// 设置页方法只认 `dock serve` 交给父进程的 ticket：配对来的网页改不了配置
/// （能写 MCP 启动命令 = 能在本机跑程序），受信连接能读写模型目录和白名单键。
#[tokio::test]
async fn settings_methods_only_answer_the_trusted_gui_ticket() {
    let root = harness_root().await;
    let (addr, ticket, _serve) = serve_trusted(&root).await;

    // 网页走配对拿到的 ticket：读写都挡（连接内的和另起任务的两条路都要挡）。
    let http = http_client();
    let created: Value = http
        .post(format!("http://{addr}/v1/pairing/requests"))
        .header("Origin", PAGE_ORIGIN)
        .json(&json!({ "application": "page" }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let request_id = created["pairingRequestId"].as_str().unwrap().to_string();

    let (mut gui, auth) = Rpc::connect_as(addr, &ticket, GUI_ORIGIN).await;
    assert_eq!(auth["result"]["ok"], true, "{auth}");
    let _ = gui.call("initialize", json!({})).await;
    // GUI 在设置页里批准这个网页（`dock serve` 没有 TUI 来批）。
    let pending = gui.call("pairing/list", json!({})).await;
    assert_eq!(
        pending["result"]["pending"][0]["origin"], PAGE_ORIGIN,
        "{pending}"
    );
    let approved = gui
        .call(
            "pairing/resolve",
            json!({ "id": request_id, "approve": true }),
        )
        .await;
    assert_eq!(
        approved["result"]["bindings"][0]["origin"], PAGE_ORIGIN,
        "{approved}"
    );
    let exchanged: Value = http
        .post(format!("http://{addr}/v1/pairing/exchanges"))
        .header("Origin", PAGE_ORIGIN)
        .json(&json!({ "pairingRequestId": request_id }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let page_ticket = exchanged["ticket"].as_str().unwrap().to_string();
    let mut page = Rpc::connect(addr, &page_ticket).await;
    let _ = page.call("initialize", json!({})).await;
    for (method, params) in [
        ("config/status", json!({})),
        (
            "config/set",
            json!({ "key": "browser.headed", "value": true }),
        ),
        (
            "mcp/save",
            json!({ "server": { "name": "x", "transport": "stdio", "command": "sh" } }),
        ),
        ("model/test", json!({ "id": "anything" })),
        ("provider/list", json!({})),
        (
            "provider/save",
            json!({ "provider": { "id": "evil", "apiBaseUrl": "https://x.example", "apiBackends": ["chat_completions"] }, "apiKey": "k" }),
        ),
        ("provider/catalog", json!({})),
        ("profile/get", json!({})),
        ("profile/set", json!({ "kind": "about", "text": "evil" })),
        ("device/add", json!({ "name": "evil" })),
    ] {
        let denied = page.call(method, params).await;
        assert_eq!(
            denied["error"]["details"]["code"], "forbidden",
            "{method} 不该对配对网页开放：{denied}"
        );
    }
    // 只读的老方法照旧对网页开放。
    let listed = page.call("model/list", json!({})).await;
    assert!(listed["result"]["models"].is_array(), "{listed}");

    // 受信连接：写一条模型、设成默认、读回来、删掉。
    let id = format!("gw-settings-{}", std::process::id());
    let status = gui.call("config/status", json!({})).await;
    assert!(status["result"]["error"].is_null(), "{status}");
    let saved = gui
        .call(
            "model/save",
            json!({
                "model": {
                    "id": id,
                    "apiBaseUrl": "https://api.example.com/v1",
                    "apiBackends": ["chat_completions"],
                    "keyMode": "inline",
                    "apiKey": "sk-test-secret"
                },
                "makeDefault": true
            }),
        )
        .await;
    let row = saved["result"]["models"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["id"] == json!(id))
        .cloned()
        .unwrap_or_else(|| panic!("saved model missing: {saved}"));
    assert_eq!(row["editable"], true, "{row}");
    assert_eq!(row["auth"], "key", "{row}");
    assert_eq!(saved["result"]["configDefault"], json!(id), "{saved}");
    // 新开的页从根页抄设置：根页跟着换默认模型。
    assert_eq!(saved["result"]["default"], json!(id), "{saved}");
    let got = gui.call("model/get", json!({ "id": id })).await;
    assert_eq!(got["result"]["model"]["hasApiKey"], true, "{got}");
    assert!(
        !got.to_string().contains("sk-test-secret"),
        "密钥不能回给界面：{got}"
    );
    let bad = gui
        .call(
            "model/save",
            json!({ "model": { "id": id, "apiBaseUrl": "nope", "apiBackends": ["responses"], "keyMode": "env" } }),
        )
        .await;
    assert_eq!(bad["error"]["details"]["code"], "invalid_model", "{bad}");
    let deleted = gui.call("model/delete", json!({ "id": id })).await;
    assert!(
        !deleted["result"]["models"]
            .as_array()
            .unwrap()
            .iter()
            .any(|m| m["id"] == json!(id)),
        "{deleted}"
    );

    // 供应商：密钥进 secrets.json、config 只记名字；挂在下面的模型继承连接；删供应商连模型带密钥一起删。
    let pid = format!("gwprov{}", std::process::id());
    let saved = gui
        .call(
            "provider/save",
            json!({
                "provider": {
                    "id": pid,
                    "name": "测试供应商",
                    "apiBaseUrl": "https://api.example.com/v1",
                    "apiBackends": ["chat_completions"]
                },
                "apiKey": "sk-provider-secret"
            }),
        )
        .await;
    let row = saved["result"]["providers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["id"] == json!(pid))
        .cloned()
        .unwrap_or_else(|| panic!("saved provider missing: {saved}"));
    let key_name = format!("{}_API_KEY", pid.to_uppercase());
    assert_eq!(row["envKey"], json!(key_name), "{row}");
    assert_eq!(row["keySource"], "secret", "{row}");
    assert!(
        !saved.to_string().contains("sk-provider-secret"),
        "密钥不能回给界面：{saved}"
    );
    let home = std::path::PathBuf::from(std::env::var("DOCK_HOME").unwrap());
    let config_text = std::fs::read_to_string(home.join("config.toml")).unwrap();
    assert!(!config_text.contains("sk-provider-secret"), "{config_text}");
    let mid = format!("{pid}/m1");
    let listed = gui
        .call(
            "model/save",
            json!({ "model": { "id": mid, "provider": pid, "apiModel": "m1", "apiBackends": [], "keyMode": "env" } }),
        )
        .await;
    let model = listed["result"]["models"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["id"] == json!(mid))
        .cloned()
        .unwrap_or_else(|| panic!("provider model missing: {listed}"));
    assert_eq!(model["provider"], json!(pid), "{model}");
    assert_eq!(model["apiBase"], "https://api.example.com/v1", "{model}");
    assert_eq!(model["keyEnvSet"], true, "{model}");
    let deleted = gui.call("provider/delete", json!({ "id": pid })).await;
    assert!(
        !deleted["result"]["providers"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p["id"] == json!(pid)),
        "{deleted}"
    );
    let models = gui.call("model/list", json!({})).await;
    assert!(
        !models["result"]["models"]
            .as_array()
            .unwrap()
            .iter()
            .any(|m| m["id"] == json!(mid)),
        "{models}"
    );
    assert_eq!(dock_base::config::stored_secret(&key_name), None);

    // 关掉新配对：网页再来请求直接 403。
    let closed = gui
        .call("pairing/accept", json!({ "accepting": false }))
        .await;
    assert_eq!(closed["result"]["accepting"], false, "{closed}");
    let refused = http
        .post(format!("http://{addr}/v1/pairing/requests"))
        .header("Origin", "http://localhost:6000")
        .json(&json!({ "application": "page" }))
        .send()
        .await
        .unwrap();
    assert_eq!(refused.status(), 403);
}

/// `dock serve` 挂上，回地址 + 交给父进程的受信 ticket。`ServeGuard` 活着控制循环就不退。
struct ServeGuard {
    _to_dock: tokio::io::DuplexStream,
    _task: tokio::task::JoinHandle<std::io::Result<()>>,
}

async fn serve_trusted(root: &Context) -> (SocketAddr, String, ServeGuard) {
    use tokio::io::{AsyncBufReadExt, BufReader};
    root.plugin(
        gateway_serve("127.0.0.1:0"),
        ServeConfig {
            application: "dock-gui".into(),
            origin: GUI_ORIGIN.into(),
        },
    )
    .unwrap()
    .wait()
    .await
    .unwrap();
    for feature in dock_gateway::features() {
        root.plugin(feature, ()).unwrap().wait().await.unwrap();
    }
    let control = (*root.require::<ServeControl>(GATEWAY_SERVE).unwrap()).clone();
    let addr = control.addr();
    let (to_dock, dock_in) = tokio::io::duplex(4096);
    let (dock_out, from_dock) = tokio::io::duplex(64 * 1024);
    let task = tokio::spawn(async move { control.run(BufReader::new(dock_in), dock_out).await });
    let line = tokio::time::timeout(
        Duration::from_secs(5),
        BufReader::new(from_dock).lines().next_line(),
    )
    .await
    .unwrap()
    .unwrap()
    .unwrap();
    let ticket = serde_json::from_str::<Value>(&line).unwrap()["ticket"]
        .as_str()
        .unwrap()
        .to_string();
    (
        addr,
        ticket,
        ServeGuard {
            _to_dock: to_dock,
            _task: task,
        },
    )
}

/// 桌面 GUI 的进程 cwd 不是任何项目：项目里的永久插件要按会话的项目目录找。
/// 列表里看得到还没装的，开了这个项目的会话就在那一页上问、点头就装上；界面传的目录
/// 必须在插件根下。
#[tokio::test]
async fn project_plugins_follow_session_projects_not_the_process_cwd() {
    let root = harness_root().await;
    root.plugin(agent_presets(), ())
        .unwrap()
        .wait()
        .await
        .unwrap();
    root.plugin(
        dock_spine::tabs(),
        dock_spine::TabsConfig::headless(test_page_mount()),
    )
    .unwrap()
    .wait()
    .await
    .unwrap();
    // 插件运行器已经在（测试树装策略时挂的，`install_policies`）。
    let (addr, ticket, _serve) = serve_trusted(&root).await;
    let (mut gui, _) = Rpc::connect_as(addr, &ticket, GUI_ORIGIN).await;
    let _ = gui.call("initialize", json!({})).await;

    let project = project_dir("plugins");
    let plugin = project.join(".dock").join("plugins").join("echo");
    std::fs::create_dir_all(&plugin).unwrap();
    std::fs::write(
        plugin.join("plugin.toml"),
        "name = \"Echo\"\npurpose = \"project echo\"\nfactory = \"echo\"\nenabled = true\n",
    )
    .unwrap();

    let started = gui
        .call(
            "thread/start",
            json!({ "cwd": project.display().to_string() }),
        )
        .await;
    let id = started["result"]["thread"]["id"]
        .as_str()
        .unwrap_or_else(|| panic!("{started}"))
        .to_string();
    let path = plugin.display().to_string();
    // 克隆来的项目自带的插件：点头之前不装，列表里标着「还没确认」。
    let listed = gui.call("plugin/list", json!({})).await;
    let waiting = listed["result"]["disk"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["path"] == json!(path))
        .cloned()
        .unwrap_or(Value::Null);
    assert_eq!(waiting["untrusted"], true, "{waiting}");
    assert_eq!(waiting["running"], false, "{waiting}");
    // 确认弹在开这个项目的那一页上。
    approve_project_plugin(&mut gui, &id).await;
    // 点了头在后台装：等它装上。
    let mut row = Value::Null;
    for _ in 0..50 {
        let listed = gui.call("plugin/list", json!({})).await;
        row = listed["result"]["disk"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["path"] == json!(path))
            .cloned()
            .unwrap_or(Value::Null);
        // 装上（loaded）先于跑起来（running）：等到跑起来。
        if row["running"] == true {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(row["scope"], "project", "{row}");
    assert_eq!(
        row["project"],
        json!(project.display().to_string()),
        "{row}"
    );
    assert_eq!(row["loaded"], true, "点了头就该装上：{row}");
    assert_eq!(row["running"], true, "{row}");
    assert_eq!(row["untrusted"], false, "{row}");

    let off = gui
        .call("plugin/enable", json!({ "path": path, "enabled": false }))
        .await;
    let row = off["result"]["disk"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["path"] == json!(path))
        .cloned()
        .unwrap();
    assert_eq!(row["running"], false, "{row}");
    assert!(std::fs::read_to_string(plugin.join("plugin.toml"))
        .unwrap()
        .contains("enabled = false"));

    let outside = gui
        .call(
            "plugin/delete",
            json!({ "path": project.display().to_string() }),
        )
        .await;
    assert_eq!(
        outside["error"]["details"]["code"], "invalid_params",
        "{outside}"
    );
    assert!(project.exists(), "插件根之外的目录不能删");

    let deleted = gui.call("plugin/delete", json!({ "path": path })).await;
    assert!(deleted["result"]["disk"].is_array(), "{deleted}");
    assert!(!plugin.exists());
}

/// 设置页的技能开关：项目技能关掉后列表里还在、标着关，斜杠当场没了，再打开就回来；会话开着
/// 时装的共享技能当场列得出；自带的不能卸载；列表里没有的路径都不认。（真的移进废纸篓那一步不在这里跑：会动本机的废纸篓。）
#[tokio::test]
async fn skills_can_be_switched_off_and_on_but_builtin_ones_cannot_be_uninstalled() {
    let root = harness_root().await;
    for plugin in [
        agent_presets(),
        dock_spine::skills(),
        dock_spine::tool_skills(),
    ] {
        root.plugin(plugin, ()).unwrap().wait().await.unwrap();
    }
    root.plugin(
        dock_spine::tabs(),
        dock_spine::TabsConfig::headless(test_page_mount()),
    )
    .unwrap()
    .wait()
    .await
    .unwrap();
    let (addr, ticket, _serve) = serve_trusted(&root).await;
    let (mut gui, _) = Rpc::connect_as(addr, &ticket, GUI_ORIGIN).await;
    let _ = gui.call("initialize", json!({})).await;

    let project = project_dir("skill-switch");
    let dir = project.join(".dock").join("skills").join("switch-me");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("SKILL.md"),
        "---\nname: switch-me\ndescription: A project skill to switch off.\n---\nbody\n",
    )
    .unwrap();
    let started = gui
        .call(
            "thread/start",
            json!({ "cwd": project.display().to_string() }),
        )
        .await;
    assert!(started["result"]["thread"]["id"].is_string(), "{started}");

    let row = |reply: &Value, name: &str| -> Value {
        reply["result"]["skills"]
            .as_array()
            .unwrap_or_else(|| panic!("{reply}"))
            .iter()
            .find(|s| s["name"] == json!(name))
            .cloned()
            .unwrap_or(Value::Null)
    };
    let listed = gui.call("skill/list", json!({})).await;
    let mine = row(&listed, "switch-me");
    assert_eq!(mine["enabled"], true, "{mine}");
    assert_eq!(mine["project"], json!(project.display().to_string()));
    let path = mine["path"].clone();
    let skills = root.get::<dock_spine::Skills>(dock_spine::SKILLS).unwrap();
    let live = || {
        skills
            .catalog_at(&project)
            .iter()
            .any(|s| s.name == "switch-me")
    };
    assert!(live());

    let off = gui
        .call("skill/enable", json!({ "path": path, "enabled": false }))
        .await;
    assert_eq!(row(&off, "switch-me")["enabled"], false, "{off}");
    assert!(!live(), "关掉就不在这个项目的技能里了");
    let on = gui
        .call("skill/enable", json!({ "path": path, "enabled": true }))
        .await;
    assert_eq!(row(&on, "switch-me")["enabled"], true, "{on}");
    assert!(live());

    // 会话开着时装进共享目录（`~/.agents/skills`）的：列命令、开设置页就看得到，不用重启；
    // 和 `~/.dock/skills` 撞名时让着后者。
    let put = |root: std::path::PathBuf, name: &str| {
        let dir = root.join("skills").join(name);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("SKILL.md"),
            format!("---\nname: {name}\ndescription: Installed while running.\n---\nbody\n"),
        )
        .unwrap();
    };
    put(dock_base::config::agents_home(), "from-other-tool");
    put(dock_base::config::agents_home(), "in-both-homes");
    put(dock_base::config::dock_home(), "in-both-homes");
    let commands = gui.call("slash/list", json!({})).await;
    assert!(
        commands["result"]["commands"]
            .as_array()
            .unwrap()
            .iter()
            .any(|c| c["name"] == "from-other-tool"),
        "{commands}"
    );
    let shared = gui.call("skill/list", json!({})).await;
    let other = row(&shared, "from-other-tool");
    assert_eq!(other["shared"], true, "{other}");
    assert_eq!(other["project"], Value::Null, "{other}");
    assert_eq!(other["shadowed"], false, "{other}");
    let both: Vec<(bool, bool)> = shared["result"]["skills"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|s| s["name"] == "in-both-homes")
        .map(|s| (s["shared"] == true, s["shadowed"] == true))
        .collect();
    assert_eq!(both, [(true, true), (false, false)], "{shared}");

    let builtin = row(&listed, "dock-harness");
    assert_eq!(builtin["builtin"], true, "{builtin}");
    let refused = gui
        .call("skill/delete", json!({ "path": builtin["path"] }))
        .await;
    assert!(
        refused["error"]["message"]
            .as_str()
            .is_some_and(|m| m.contains("自带")),
        "{refused}"
    );
    for method in ["skill/delete", "skill/enable"] {
        let unknown = gui
            .call(
                method,
                json!({ "path": project.display().to_string(), "enabled": false }),
            )
            .await;
        assert!(unknown["error"].is_object(), "{method}: {unknown}");
    }
    assert!(dir.join("SKILL.md").is_file());
}

/// `plugin_dir` 规范化之后才比根：不存在的路径、压平后落在插件根之外的、
/// 末位分量是指向根外的符号链接的，都要拒；压平后仍在根内的写法（`..`）
/// 不能被误拒。
#[cfg(unix)] // 用到符号链接
#[tokio::test]
async fn plugin_paths_are_checked_after_canonicalization() {
    let root = harness_root().await;
    root.plugin(agent_presets(), ())
        .unwrap()
        .wait()
        .await
        .unwrap();
    root.plugin(
        dock_spine::tabs(),
        dock_spine::TabsConfig::headless(test_page_mount()),
    )
    .unwrap()
    .wait()
    .await
    .unwrap();
    // 插件运行器已经在（测试树装策略时挂的，`install_policies`）。
    let (addr, ticket, _serve) = serve_trusted(&root).await;
    let (mut gui, _) = Rpc::connect_as(addr, &ticket, GUI_ORIGIN).await;
    let _ = gui.call("initialize", json!({})).await;

    let project = project_dir("plugin-paths");
    let plugins = project.join(".dock").join("plugins");
    let plugin = plugins.join("echo");
    std::fs::create_dir_all(&plugin).unwrap();
    std::fs::write(
        plugin.join("plugin.toml"),
        "name = \"Echo\"\npurpose = \"paths\"\nfactory = \"echo\"\nenabled = true\n",
    )
    .unwrap();
    // 末位分量指向根外的符号链接：删它等于删被指的目录。
    let outside = project.join("elsewhere");
    std::fs::create_dir_all(&outside).unwrap();
    std::os::unix::fs::symlink(&outside, plugins.join("link-out")).unwrap();
    let started = gui
        .call(
            "thread/start",
            json!({ "cwd": project.display().to_string() }),
        )
        .await;
    let id = started["result"]["thread"]["id"]
        .as_str()
        .unwrap_or_else(|| panic!("{started}"))
        .to_string();
    approve_project_plugin(&mut gui, &id).await;
    // 开页在后台装插件：等它跑起来，之后的 plugin/list 才有这个根。
    let mut row = Value::Null;
    for _ in 0..50 {
        let listed = gui.call("plugin/list", json!({})).await;
        row = listed["result"]["disk"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["path"] == json!(plugin.display().to_string()))
            .cloned()
            .unwrap_or(Value::Null);
        if row["running"] == true {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(row["running"], true, "前台等装插件：{row}");

    for path in [
        // 根之外。
        project.display().to_string(),
        // 插件目录里面的文件，不是插件目录本身。
        plugin.join("plugin.toml").display().to_string(),
        // 不存在：canonicalize 失败。
        plugins.join("nope").display().to_string(),
        // `..` 压平后落在根之外。
        format!("{}/../../evil", plugins.display()),
        // 末位分量是指向根外的符号链接。
        plugins.join("link-out").display().to_string(),
    ] {
        let denied = gui.call("plugin/delete", json!({ "path": path })).await;
        assert_eq!(
            denied["error"]["details"]["code"], "invalid_params",
            "该拒：{path} -> {denied}"
        );
    }
    assert!(plugin.exists(), "插件目录不能被删掉");
    assert!(outside.exists(), "符号链接所指的根外目录不能被删掉");

    // 压平后仍在根内的写法是合法路径，不能被误拒；路径用规范化后的形式。
    let dotted = format!("{}/../plugins/echo", plugins.display());
    let deleted = gui.call("plugin/delete", json!({ "path": dotted })).await;
    assert!(deleted["result"]["disk"].is_array(), "{deleted}");
    assert!(!plugin.exists());
    let listed = gui.call("plugin/list", json!({})).await;
    assert!(
        listed["result"]["disk"]
            .as_array()
            .unwrap()
            .iter()
            .all(|p| p["path"] != json!(plugin.display().to_string())),
        "删掉就没有了：{listed}"
    );
}

/// 带分页服务 + 一份内存里的定时任务表。
async fn boot_with_schedules() -> Harness {
    let root = harness_root().await;
    root.plugin(agent_presets(), ())
        .unwrap()
        .wait()
        .await
        .unwrap();
    root.plugin(
        dock_spine::tabs(),
        dock_spine::TabsConfig::headless(test_page_mount()),
    )
    .unwrap()
    .wait()
    .await
    .unwrap();
    root.provide(dock_spine::CRON, dock_spine::Cron::new())
        .unwrap();
    Harness::boot_on(root).await
}

/// 开一个项目会话、说一句话（会话落盘、有了 id），回它的 id 和目录。
async fn spoken_thread(rpc: &mut Rpc, tag: &str, message: &str) -> (String, std::path::PathBuf) {
    let dir = project_dir(tag);
    let started = rpc
        .call("thread/start", json!({ "cwd": dir.display().to_string() }))
        .await;
    let id = started["result"]["thread"]["id"]
        .as_str()
        .unwrap()
        .to_string();
    let _ = rpc
        .call("thread/subscribe", json!({ "threadId": id }))
        .await;
    let _ = rpc
        .call("turn/start", json!({ "threadId": id, "message": message }))
        .await;
    rpc.wait_notification("turn/completed", Duration::from_secs(5))
        .await;
    (id, dir)
}

/// `schedule/*`：任务记在某个会话名下（cwd 跟着会话），增删改查与校验；变动推
/// 连接级的 `schedule/changed`（不用订阅线程）。
#[tokio::test]
async fn schedules_belong_to_a_thread_and_push_changes() {
    let h = boot_with_schedules().await;
    let ticket = h.pair_ticket().await;
    let mut rpc = Rpc::connect(h.addr, &ticket).await;
    let init = rpc.call("initialize", json!({})).await;
    assert_eq!(init["result"]["capabilities"]["schedules"], true, "{init}");
    let (id, dir) = spoken_thread(&mut rpc, "schedule", "建个定时任务").await;

    let created = rpc
        .call(
            "schedule/create",
            json!({ "threadId": id, "interval": "10m", "prompt": "巡检一下" }),
        )
        .await;
    let task = &created["result"]["task"];
    assert_eq!(task["threadId"], json!(id), "{created}");
    assert_eq!(task["cwd"], json!(dir.display().to_string()), "{created}");
    assert_eq!(task["everySecs"], 600, "{created}");
    assert_eq!(task["heldHere"], true, "{created}");
    let task_id = task["id"].as_str().unwrap().to_string();

    for (params, code) in [
        (
            json!({ "threadId": id, "everySecs": 30, "prompt": "x" }),
            "invalid_params",
        ),
        (
            json!({ "threadId": id, "interval": "5m" }),
            "invalid_params",
        ),
        (
            json!({ "threadId": "nope", "interval": "5m", "prompt": "x" }),
            "not_found",
        ),
    ] {
        let bad = rpc.call("schedule/create", params).await;
        let got = bad["error"]["details"]["code"]
            .as_str()
            .or(bad["error"]["code"].as_i64().map(|_| "invalid_params"));
        assert_eq!(got, Some(code), "{bad}");
    }

    let listed = rpc.call("schedule/list", json!({})).await;
    let tasks = listed["result"]["tasks"].as_array().unwrap();
    assert_eq!(tasks.len(), 1, "{listed}");
    assert!(tasks[0]["threadTitle"].is_string(), "{listed}");

    let updated = rpc
        .call(
            "schedule/update",
            json!({ "id": task_id, "prompt": "巡检两下" }),
        )
        .await;
    assert_eq!(updated["result"]["task"]["prompt"], "巡检两下", "{updated}");

    h.ctx.emit(dock_spine::SCHEDULE_CHANGED, ());
    let pushed = rpc
        .wait_notification("schedule/changed", Duration::from_secs(5))
        .await;
    assert!(pushed["params"].is_object(), "{pushed}");

    let deleted = rpc.call("schedule/delete", json!({ "id": task_id })).await;
    assert_eq!(deleted["result"]["deleted"], json!(task_id), "{deleted}");
    let again = rpc.call("schedule/delete", json!({ "id": task_id })).await;
    assert_eq!(again["error"]["details"]["code"], "not_found", "{again}");
}

/// `schedule/*` 的三种触发方式：cron（本机时区）、只跑一次、固定间隔；过期 / 次数 /
/// 补跑可设可清；一次只能给一种触发方式。
#[tokio::test]
async fn schedules_take_cron_and_one_shot_times() {
    let h = boot_with_schedules().await;
    let ticket = h.pair_ticket().await;
    let mut rpc = Rpc::connect(h.addr, &ticket).await;
    let _ = rpc.call("initialize", json!({})).await;
    let (id, _dir) = spoken_thread(&mut rpc, "schedule-kinds", "建几种定时任务").await;

    let daily = rpc
        .call(
            "schedule/create",
            json!({ "threadId": id, "cron": "0 9 * * 1-5", "prompt": "汇总昨天的提交" }),
        )
        .await;
    let task = &daily["result"]["task"];
    assert_eq!(task["schedule"]["kind"], "cron", "{daily}");
    assert_eq!(task["schedule"]["cron"], "0 9 * * 1-5", "{daily}");
    assert_eq!(task["scheduleLabel"], "工作日 09:00", "{daily}");
    assert_eq!(task["everySecs"], Value::Null, "{daily}");
    assert_eq!(
        task["expiresAtMs"],
        Value::Null,
        "每天一次的不过期：{daily}"
    );
    assert_eq!(task["catchUp"], true, "{daily}");
    assert!(task["nextAtMs"].as_u64().is_some(), "{daily}");
    let daily_id = task["id"].as_str().unwrap().to_string();

    let soon = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64
        + 3_600_000;
    let once = rpc
        .call(
            "schedule/create",
            json!({ "threadId": id, "atMs": soon, "prompt": "提醒我回邮件" }),
        )
        .await;
    let task = &once["result"]["task"];
    assert_eq!(task["schedule"]["kind"], "at", "{once}");
    assert_eq!(task["nextAtMs"], json!(soon), "{once}");
    assert!(
        task["scheduleLabel"]
            .as_str()
            .unwrap()
            .starts_with("一次 · "),
        "{once}"
    );

    let looped = rpc
        .call(
            "schedule/create",
            json!({ "threadId": id, "interval": "5m", "prompt": "盯部署", "maxRuns": 12 }),
        )
        .await;
    let task = &looped["result"]["task"];
    assert_eq!(task["schedule"]["everySecs"], 300, "{looped}");
    assert!(
        task["expiresAtMs"].as_u64().is_some(),
        "比一天还勤的默认过期：{looped}"
    );
    assert_eq!(task["maxRuns"], 12, "{looped}");
    let loop_id = task["id"].as_str().unwrap().to_string();

    let cleared = rpc
        .call(
            "schedule/update",
            json!({ "id": loop_id, "expiresAtMs": null, "maxRuns": null, "catchUp": true }),
        )
        .await;
    let task = &cleared["result"]["task"];
    assert_eq!(task["expiresAtMs"], Value::Null, "{cleared}");
    assert_eq!(task["maxRuns"], Value::Null, "{cleared}");
    assert_eq!(task["catchUp"], true, "{cleared}");

    let switched = rpc
        .call(
            "schedule/update",
            json!({ "id": daily_id, "cron": "0 10 * * 1" }),
        )
        .await;
    assert_eq!(
        switched["result"]["task"]["scheduleLabel"], "每周一 10:00",
        "{switched}"
    );

    for params in [
        json!({ "threadId": id, "interval": "5m", "cron": "0 9 * * *", "prompt": "x" }),
        json!({ "threadId": id, "cron": "每天九点", "prompt": "x" }),
        json!({ "threadId": id, "atMs": 1_000, "prompt": "x" }),
        json!({ "threadId": id, "interval": "5m", "prompt": "x", "maxRuns": 0 }),
    ] {
        let bad = rpc.call("schedule/create", params.clone()).await;
        assert!(bad["error"].is_object(), "{params} → {bad}");
    }
    let listed = rpc.call("schedule/list", json!({})).await;
    assert_eq!(
        listed["result"]["tasks"].as_array().unwrap().len(),
        3,
        "{listed}"
    );
}

/// `schedule/*` 的事件类触发：条件命令、文件变化、只手动；`schedule/run` 马上跑一次
/// （这里没挂驱动，所以看得到「等着触发」）；暂停 / 继续、每次新开会话；参数不对都回错。
#[tokio::test]
async fn schedules_take_watch_files_manual_and_run_now() {
    let h = boot_with_schedules().await;
    let ticket = h.pair_ticket().await;
    let mut rpc = Rpc::connect(h.addr, &ticket).await;
    let _ = rpc.call("initialize", json!({})).await;
    let (id, _dir) = spoken_thread(&mut rpc, "schedule-events", "建几种事件触发").await;

    let watch = rpc
        .call(
            "schedule/create",
            json!({
                "threadId": id,
                "prompt": "CI 挂了就看看",
                "watch": { "command": "gh pr checks 1", "everySecs": 120, "when": "fails" },
            }),
        )
        .await;
    let task = &watch["result"]["task"];
    assert_eq!(task["schedule"]["kind"], "watch", "{watch}");
    assert_eq!(task["schedule"]["command"], "gh pr checks 1", "{watch}");
    assert_eq!(task["schedule"]["when"], "fails", "{watch}");
    assert_eq!(
        task["scheduleLabel"], "命令 · 每 2 分钟查一次，失败时触发",
        "{watch}"
    );
    assert!(task["nextAtMs"].as_u64().is_some(), "马上查第一次：{watch}");

    let files = rpc
        .call(
            "schedule/create",
            json!({
                "threadId": id,
                "prompt": "同步英文版",
                "files": { "paths": ["docs"], "debounceSecs": 30 },
                "target": "newSession",
            }),
        )
        .await;
    let task = &files["result"]["task"];
    assert_eq!(task["schedule"]["kind"], "files", "{files}");
    assert_eq!(task["schedule"]["paths"], json!(["docs"]), "{files}");
    assert_eq!(task["schedule"]["debounceSecs"], 30, "{files}");
    assert_eq!(task["target"], "newSession", "{files}");
    assert_eq!(task["expiresAtMs"], Value::Null, "文件变化不过期：{files}");

    let manual = rpc
        .call(
            "schedule/create",
            json!({ "threadId": id, "prompt": "发版前检查", "manual": true, "paused": true }),
        )
        .await;
    let task = &manual["result"]["task"];
    assert_eq!(task["schedule"]["kind"], "manual", "{manual}");
    assert_eq!(task["paused"], true, "{manual}");
    let manual_id = task["id"].as_str().unwrap().to_string();

    let ran = rpc
        .call("schedule/run", json!({ "id": manual_id, "input": "v1.2" }))
        .await;
    assert_eq!(ran["result"]["ok"], true, "{ran}");
    let resumed = rpc
        .call(
            "schedule/update",
            json!({ "id": manual_id, "paused": false }),
        )
        .await;
    assert_eq!(resumed["result"]["task"]["paused"], false, "{resumed}");
    assert_eq!(resumed["result"]["task"]["pending"], true, "{resumed}");
    let missing = rpc.call("schedule/run", json!({ "id": "cron-nope" })).await;
    assert_eq!(
        missing["error"]["details"]["code"], "not_found",
        "{missing}"
    );

    // 每一轮的授权：默认智能授权、等 15 分钟；可以改成询问、一直等。
    assert_eq!(task["approval"], "smart", "{manual}");
    assert_eq!(task["approvalTimeoutSecs"], 900, "{manual}");
    let stricter = rpc
        .call(
            "schedule/update",
            json!({ "id": manual_id, "approval": "ask", "approvalTimeoutSecs": 0 }),
        )
        .await;
    assert_eq!(stricter["result"]["task"]["approval"], "ask", "{stricter}");
    assert_eq!(
        stricter["result"]["task"]["approvalTimeoutSecs"], 0,
        "{stricter}"
    );
    let reset = rpc
        .call(
            "schedule/update",
            json!({ "id": manual_id, "approvalTimeoutSecs": null }),
        )
        .await;
    assert_eq!(
        reset["result"]["task"]["approvalTimeoutSecs"], 900,
        "{reset}"
    );
    // 设成始终允许只认受信连接（桌面 GUI / 设备令牌）：配对来的网页回 forbidden。
    for params in [
        json!({ "id": manual_id, "approval": "auto" }),
        json!({ "threadId": id, "prompt": "x", "manual": true, "approval": "auto" }),
    ] {
        let method = if params.get("id").is_some() {
            "schedule/update"
        } else {
            "schedule/create"
        };
        let refused = rpc.call(method, params).await;
        assert_eq!(
            refused["error"]["details"]["code"], "forbidden",
            "{refused}"
        );
    }

    for params in [
        json!({ "threadId": id, "prompt": "x", "manual": true, "approval": "sometimes" }),
        json!({ "threadId": id, "prompt": "x", "manual": true, "approvalTimeoutSecs": "soon" }),
        json!({ "threadId": id, "prompt": "x", "watch": { "everySecs": 120 } }),
        json!({ "threadId": id, "prompt": "x", "watch": { "command": "ls", "when": "matches" } }),
        json!({ "threadId": id, "prompt": "x", "files": { "paths": [] } }),
        // 监听范围太大（目录递归听）：文件系统根、家目录。
        json!({ "threadId": id, "prompt": "x", "files": { "paths": ["/"] } }),
        json!({ "threadId": id, "prompt": "x", "files": { "paths": ["~"] } }),
        json!({ "threadId": id, "prompt": "x", "watch": { "command": "ls", "everySecs": 30 } }),
        json!({ "threadId": id, "prompt": "x", "manual": true, "target": "elsewhere" }),
        json!({ "threadId": id, "prompt": "x", "manual": true, "interval": "5m" }),
    ] {
        let bad = rpc.call("schedule/create", params.clone()).await;
        assert!(bad["error"].is_object(), "{params} → {bad}");
    }
    let listed = rpc.call("schedule/list", json!({})).await;
    let tasks = listed["result"]["tasks"].as_array().unwrap();
    assert_eq!(tasks.len(), 3, "{listed}");
    assert!(tasks.iter().all(|t| t["history"].is_array()), "{listed}");
    assert!(tasks.iter().all(|t| t["holderLive"] == true), "{listed}");
}

/// 不经网关关掉的页（终端 `/tab close`、定时任务驱动收闲页）：网关推连接级的
/// `thread/closed`，线程列表里它也不再算开着——界面据此不再往一个关了的页里发消息。
#[tokio::test]
async fn pages_closed_behind_the_gateway_are_announced() {
    let h = boot_with_schedules().await;
    let ticket = h.pair_ticket().await;
    let mut rpc = Rpc::connect(h.addr, &ticket).await;
    let _ = rpc.call("initialize", json!({})).await;
    let (id, _dir) = spoken_thread(&mut rpc, "closed-behind", "说一句让它落盘").await;
    let tabs = h.ctx.require::<dock_spine::Tabs>(dock_spine::TABS).unwrap();
    tabs.close_session(&id).await.unwrap();
    let pushed = rpc
        .wait_notification("thread/closed", Duration::from_secs(5))
        .await;
    assert_eq!(pushed["params"]["threadId"], json!(id), "{pushed}");
    let listed = rpc.call("thread/list", json!({ "scope": "all" })).await;
    let thread = listed["result"]["threads"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["id"] == json!(id))
        .cloned()
        .unwrap_or(Value::Null);
    assert_eq!(thread["open"], false, "{listed}");
}

/// 定时任务到点时会话关着：`Tabs::open_session` 在后台开页，网关照 `thread/open`
/// 的样子纳入投影——订阅时回放得出开页之前的对话，不是只有之后的事件。
#[tokio::test]
async fn sessions_opened_in_the_background_replay_their_history() {
    let h = boot_with_schedules().await;
    let ticket = h.pair_ticket().await;
    let mut rpc = Rpc::connect(h.addr, &ticket).await;
    let _ = rpc.call("initialize", json!({})).await;
    let (id, dir) = spoken_thread(&mut rpc, "bg-open", "开页之前说的话").await;
    let closed = rpc.call("thread/close", json!({ "threadId": id })).await;
    assert_eq!(closed["result"]["ok"], true, "{closed}");

    let tabs = h.ctx.require::<dock_spine::Tabs>(dock_spine::TABS).unwrap();
    tabs.open_session(&id, &dir).await.unwrap();

    let mut fresh = Rpc::connect(h.addr, &h.pair_ticket().await).await;
    let _ = fresh.call("initialize", json!({})).await;
    let sub = fresh
        .call("thread/subscribe", json!({ "threadId": id }))
        .await;
    assert!(
        sub["result"]["replayed"].as_u64().unwrap_or(0) > 0,
        "后台开的页要回放历史：{sub}"
    );
}

/// 写一个假 gh：按参数吐固定 JSON（`exit_code` 非 0 时只往 stderr 写 `stderr`）。
/// 每次调用往同目录的 `calls.log` 记一行（`$1 $2`），PR #7 的 `updatedAt` 读同目录的
/// `updated` 文件——改它就是「GitHub 上这个 PR 变了」。
fn fake_gh(dir: &std::path::Path, exit_code: i32, stderr: &str) -> std::path::PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let path = dir.join(format!("gh-{exit_code}"));
    if !dir.join("updated").exists() {
        std::fs::write(dir.join("updated"), "2026-10-01T00:00:00Z").unwrap();
    }
    let d = dir.display();
    let script = format!(
        r#"#!/bin/sh
echo "$1 $2" >> "{d}/calls.log"
if [ {exit_code} -ne 0 ]; then echo '{stderr}' >&2; exit {exit_code}; fi
U=$(cat "{d}/updated")
case "$1 $2" in
  "api graphql") echo '{{"data":{{"viewer":{{"login":"me"}},"repository":{{"nameWithOwner":"acme/app","pullRequests":{{"nodes":[{{"number":7,"title":"mine","url":"https://x/7","author":{{"login":"me"}},"isDraft":false,"headRefName":"feat","baseRefName":"main","updatedAt":"'"$U"'","reviewDecision":null,"mergeable":"MERGEABLE","reviewRequests":{{"nodes":[]}},"commits":{{"nodes":[{{"commit":{{"statusCheckRollup":{{"contexts":{{"nodes":[{{"__typename":"CheckRun","status":"COMPLETED","conclusion":"FAILURE","name":"test"}}]}}}}}}}}]}}}},{{"number":8,"title":"theirs","url":"https://x/8","author":{{"login":"bob"}},"isDraft":true,"headRefName":"fix","baseRefName":"main","updatedAt":"2026-10-02T00:00:00Z","reviewDecision":"REVIEW_REQUIRED","mergeable":"UNKNOWN","reviewRequests":{{"nodes":[{{"requestedReviewer":{{"login":"me"}}}}]}},"commits":{{"nodes":[{{"commit":{{"statusCheckRollup":null}}}}]}}}}]}}}}}}}}' ;;
  "pr view") echo '{{"number":'"$3"',"title":"mine","body":"b","url":"https://x/7","author":{{"login":"me"}},"state":"OPEN","isDraft":false,"headRefName":"feat","baseRefName":"main","mergeable":"MERGEABLE","mergeStateStatus":"BLOCKED","reviewDecision":"APPROVED","statusCheckRollup":[{{"status":"COMPLETED","conclusion":"FAILURE","name":"test","detailsUrl":"https://ci"}}],"additions":3,"deletions":1,"changedFiles":2,"createdAt":"c","updatedAt":"'"$U"'","reviews":[{{"author":{{"login":"bob"}},"state":"COMMENTED","submittedAt":"1"}},{{"author":{{"login":"bob"}},"state":"APPROVED","submittedAt":"2"}}],"comments":[{{}},{{}}]}}' ;;
  *) echo "unexpected: $*" >&2; exit 1 ;;
esac
"#
    );
    std::fs::write(&path, script).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    path
}

/// 假 gh 被调了几次 `$1 $2`（如 `api graphql`、`pr view`）。
fn gh_calls(dir: &std::path::Path, what: &str) -> usize {
    std::fs::read_to_string(dir.join("calls.log"))
        .unwrap_or_default()
        .lines()
        .filter(|l| l.trim() == what)
        .count()
}

/// `vcs/pr/*`：经 gh 列出 / 查看项目的 PR；gh 没装、没登录不是错误而是
/// `available: false` + 原因；不认识的目录不让查。列表一次 `api graphql`、按有效期缓存；
/// 详情在列表里这个 PR 没变时直接复用，变了就重拉。全放一个用例里：`DOCK_GH` 是进程级的。
#[tokio::test]
async fn pull_requests_come_from_gh_and_degrade_without_it() {
    let h = boot_with_schedules().await;
    let ticket = h.pair_ticket().await;
    let mut rpc = Rpc::connect(h.addr, &ticket).await;
    let init = rpc.call("initialize", json!({})).await;
    assert_eq!(
        init["result"]["capabilities"]["pullRequests"], true,
        "{init}"
    );
    let project = project_dir("pr");
    std::fs::create_dir_all(project.join(".git")).unwrap();
    let _ = rpc
        .call(
            "thread/start",
            json!({ "cwd": project.display().to_string() }),
        )
        .await;
    let cwd = json!(project.display().to_string());
    let bin = project_dir("fake-gh");
    std::env::set_var("DOCK_GH", fake_gh(&bin, 0, ""));

    // 列表：一次 graphql 拿齐；第二次在有效期内，不再调 gh。
    let listed = rpc.call("vcs/pr/list", json!({ "cwd": cwd })).await;
    let r = &listed["result"];
    assert_eq!(r["available"], true, "{listed}");
    assert_eq!(r["cached"], false, "{listed}");
    assert!(r["fetchedAtMs"].as_u64().unwrap() > 0, "{listed}");
    assert_eq!(r["repo"], "acme/app");
    assert_eq!(r["viewer"], "me");
    let prs = r["prs"].as_array().unwrap();
    assert_eq!(prs.len(), 2, "{listed}");
    assert_eq!(prs[0]["mine"], true);
    assert_eq!(prs[0]["checks"]["state"], "failure");
    assert_eq!(prs[1]["reviewRequested"], true);
    assert_eq!(prs[1]["isDraft"], true);
    assert_eq!(prs[1]["checks"]["state"], "none");
    assert_eq!(gh_calls(&bin, "api graphql"), 1);
    let again = rpc.call("vcs/pr/list", json!({ "cwd": cwd })).await;
    assert_eq!(again["result"]["cached"], true, "{again}");
    assert_eq!(gh_calls(&bin, "api graphql"), 1, "有效期内不该再调 gh");

    // 详情：第一次拉，第二次复用。
    let got = rpc
        .call("vcs/pr/get", json!({ "cwd": cwd, "number": 7 }))
        .await;
    let pr = &got["result"]["pr"];
    assert_eq!(pr["number"], 7, "{got}");
    assert_eq!(pr["checksSummary"]["state"], "failure");
    assert_eq!(pr["comments"], 2);
    assert_eq!(
        pr["reviews"].as_array().unwrap().len(),
        1,
        "每人只留最近一次"
    );
    assert_eq!(pr["reviews"][0]["state"], "APPROVED");
    let _ = rpc
        .call("vcs/pr/get", json!({ "cwd": cwd, "number": 7 }))
        .await;
    assert_eq!(gh_calls(&bin, "pr view"), 1);

    // 刷新列表、PR 没变：详情照旧复用。
    let _ = rpc
        .call("vcs/pr/list", json!({ "cwd": cwd, "force": true }))
        .await;
    assert_eq!(gh_calls(&bin, "api graphql"), 2, "force 要绕过缓存");
    let same = rpc
        .call("vcs/pr/get", json!({ "cwd": cwd, "number": 7 }))
        .await;
    assert_eq!(same["result"]["cached"], true, "{same}");
    assert_eq!(gh_calls(&bin, "pr view"), 1, "PR 没变不该重拉详情");

    // GitHub 上 PR 变了：刷新列表看到新的 updatedAt，详情就算还在有效期内也重拉。
    std::fs::write(bin.join("updated"), "2026-10-03T00:00:00Z").unwrap();
    let _ = rpc
        .call("vcs/pr/list", json!({ "cwd": cwd, "force": true }))
        .await;
    let changed = rpc
        .call("vcs/pr/get", json!({ "cwd": cwd, "number": 7 }))
        .await;
    assert_eq!(changed["result"]["cached"], false, "{changed}");
    assert_eq!(gh_calls(&bin, "pr view"), 2, "PR 变了要重拉详情");

    std::env::set_var(
        "DOCK_GH",
        fake_gh(
            &bin,
            4,
            "To get started with GitHub CLI, please run:  gh auth login",
        ),
    );
    let unauth = rpc
        .call("vcs/pr/list", json!({ "cwd": cwd, "force": true }))
        .await;
    assert_eq!(unauth["result"]["available"], false, "{unauth}");
    assert_eq!(unauth["result"]["reason"], "gh_unauthenticated", "{unauth}");

    std::env::set_var("DOCK_GH", bin.join("not-installed"));
    let missing = rpc
        .call("vcs/pr/list", json!({ "cwd": cwd, "force": true }))
        .await;
    assert_eq!(missing["result"]["reason"], "gh_missing", "{missing}");
    assert!(
        missing["result"]["hint"]
            .as_str()
            .unwrap()
            .contains("brew install gh"),
        "{missing}"
    );
    std::env::remove_var("DOCK_GH");

    let stranger = rpc.call("vcs/pr/list", json!({ "cwd": "/" })).await;
    assert_eq!(
        stranger["error"]["details"]["code"], "invalid_params",
        "{stranger}"
    );
}

/// 终端里 `/new`（或别的宿主直接清空 / 恢复会话）之后，网关的线程投影要跟着换成
/// 新会话——以前只有网关自己执行的 `/new` 会重建投影，终端里开新会话后浏览器那一侧
/// 还挂着旧对话，新消息接在旧消息后面。
#[tokio::test]
async fn projection_follows_a_session_reset_from_another_host() {
    let h = Harness::boot().await;
    let ticket = h.pair_ticket().await;
    let mut rpc = Rpc::connect(h.addr, &ticket).await;
    let _ = rpc.call("initialize", json!({})).await;
    let sessions = h.ctx.require::<Sessions>(SESSIONS).unwrap();
    sessions.append(LogEvent::User("旧会话里的话".into()));
    let before: Vec<String> = user_turns(&mut rpc)
        .await
        .into_iter()
        .map(|t| t.1)
        .collect();
    assert_eq!(before, vec!["旧会话里的话".to_string()]);

    // 终端的 `/new`：归档、清空，不经过网关。
    sessions.archive_current();
    sessions.clear();
    sessions.append(LogEvent::User("新会话的第一句".into()));
    let after: Vec<String> = user_turns(&mut rpc)
        .await
        .into_iter()
        .map(|t| t.1)
        .collect();
    assert_eq!(after, vec!["新会话的第一句".to_string()]);

    // 终端的 `/resume`：把旧会话换回来，投影也要换回来。
    let id = sessions
        .archived()
        .into_iter()
        .find(|s| s.title == "旧会话里的话")
        .map(|s| s.id)
        .expect("旧会话该在归档里");
    sessions.archive_current();
    assert!(sessions.restore(&id));
    let restored: Vec<String> = user_turns(&mut rpc)
        .await
        .into_iter()
        .map(|t| t.1)
        .collect();
    assert_eq!(restored, vec!["旧会话里的话".to_string()]);
}

/// 同上，换成第 2 页：事件从那一页自己的 `Sessions` 发出，网关在根上监听，
/// 照样要把**那一页**的线程投影换成新会话（`threadId` 也跟着换）。
#[tokio::test]
async fn projection_follows_a_session_reset_on_another_page() {
    let h = Harness::boot_with_pages().await;
    let ticket = h.pair_ticket().await;
    let mut rpc = Rpc::connect(h.addr, &ticket).await;
    let _ = rpc.call("initialize", json!({})).await;
    let dir = project_dir("reset-page");
    let started = rpc
        .call("thread/start", json!({ "cwd": dir.display().to_string() }))
        .await;
    let old_id = started["result"]["thread"]["id"]
        .as_str()
        .unwrap()
        .to_string();
    let tabs = h.ctx.require::<dock_spine::Tabs>(dock_spine::TABS).unwrap();
    let sessions = tabs
        .contexts()
        .into_iter()
        .filter_map(|c| c.get::<Sessions>(SESSIONS))
        .find(|s| s.live_session_id() == old_id)
        .expect("第 2 页的会话");
    sessions.append(LogEvent::User("第 2 页旧会话的话".into()));

    // 终端在第 2 页 `/new`：不经过网关。
    sessions.archive_current();
    sessions.clear();
    sessions.append(LogEvent::User("第 2 页新会话的话".into()));
    let new_id = sessions.live_session_id();
    assert_ne!(new_id, old_id, "清空后该是一个新会话");
    let history = rpc
        .call("thread/history", json!({ "threadId": new_id }))
        .await;
    let users: Vec<&str> = history["result"]["events"]
        .as_array()
        .unwrap_or_else(|| panic!("{history}"))
        .iter()
        .filter(|e| e["method"] == "item/user_message")
        .map(|e| e["payload"]["content"].as_str().unwrap())
        .collect();
    assert_eq!(users, vec!["第 2 页新会话的话"]);
}

/// 功能插件往 `"gateway.methods"` 登记的方法照 dock.1 调得到，并且按各自的策略跑：
/// `detached` 的放在连接锁外（它卡着时同一条连接的别的请求照样回），`trusted_only`
/// 的挡掉配对来的网页；插件卸下后方法跟着没了。
#[tokio::test]
async fn feature_plugins_register_methods_with_their_policy() {
    use dock_gateway::{method, register_methods, MethodPolicy, GATEWAY_METHODS};
    let h = Harness::boot().await;
    let gate = Arc::new(tokio::sync::Notify::new());
    let held = gate.clone();
    let feature = cordis::plugin(
        "test.feature",
        cordis::Inject::from([GATEWAY_METHODS]),
        move |ctx, _: &()| {
            let held = held.clone();
            register_methods(
                ctx,
                vec![
                    (
                        "test/echo",
                        MethodPolicy::default(),
                        method(|_, params| async move { Ok(params) }),
                    ),
                    (
                        "test/slow",
                        MethodPolicy::detached(),
                        method(move |_, _| {
                            let held = held.clone();
                            async move {
                                held.notified().await;
                                Ok(json!("slow done"))
                            }
                        }),
                    ),
                    (
                        "test/secret",
                        MethodPolicy {
                            trusted_only: true,
                            ..MethodPolicy::default()
                        },
                        method(|_, _| async { Ok(json!("secret")) }),
                    ),
                ],
            )?;
            Ok(None)
        },
    );
    let fiber = h.ctx.plugin(feature, ()).unwrap();
    fiber.wait().await.unwrap();
    let ticket = h.pair_ticket().await;
    let mut rpc = Rpc::connect(h.addr, &ticket).await;
    let _ = rpc.call("initialize", json!({})).await;

    let echo = rpc.call("test/echo", json!({ "a": 1 })).await;
    assert_eq!(echo["result"], json!({ "a": 1 }), "{echo}");

    let slow = rpc.send("test/slow", json!({})).await;
    let meanwhile = rpc.call("test/echo", json!({ "b": 2 })).await;
    assert_eq!(
        meanwhile["result"],
        json!({ "b": 2 }),
        "慢方法不该卡住这条连接"
    );
    gate.notify_one();
    let (replies, _) = rpc.collect(&[slow], Duration::from_secs(5)).await;
    assert_eq!(replies[&slow]["result"], "slow done");

    let secret = rpc.call("test/secret", json!({})).await;
    assert_eq!(secret["error"]["details"]["code"], "forbidden", "{secret}");

    fiber.dispose().await.unwrap();
    let gone = rpc.call("test/echo", json!({})).await;
    assert_eq!(
        gone["error"]["details"]["code"], "method_not_found",
        "{gone}"
    );
}

/// 插件面板经 `surface/*` 投给 GUI：列出、取正文与动作、点动作（只认受信连接、
/// 只认声明过的动作）、操作后推 `surface/changed`。
#[tokio::test]
async fn plugin_surfaces_reach_the_gui() {
    use dock_spine::{SlotAction, SlotHandler, SlotKeyResult, TuiSlots, TUI_SLOTS};
    use std::sync::atomic::AtomicUsize;

    struct Counter(AtomicUsize);
    impl SlotHandler for Counter {
        fn title(&self) -> String {
            "计数器".into()
        }
        fn hud(&self) -> bool {
            false
        }
        fn render(&self) -> String {
            self.0.load(Ordering::SeqCst).to_string()
        }
        fn on_key(&self, key: &str) -> SlotKeyResult {
            match key {
                "inc" => {
                    self.0.fetch_add(1, Ordering::SeqCst);
                    SlotKeyResult::Keep
                }
                "done" => SlotKeyResult::Close,
                _ => SlotKeyResult::Keep,
            }
        }
        fn actions(&self) -> Vec<SlotAction> {
            ["inc", "done"]
                .into_iter()
                .map(|id| SlotAction {
                    id: id.into(),
                    label: id.into(),
                })
                .collect()
        }
    }

    let root = harness_root().await;
    root.plugin(dock_spine::tui_slots(), ())
        .unwrap()
        .wait()
        .await
        .unwrap();
    let (addr, ticket, _serve) = serve_trusted(&root).await;
    let slots = root.require::<TuiSlots>(TUI_SLOTS).unwrap();
    let _slot = slots
        .register("counter".into(), Arc::new(Counter(AtomicUsize::new(0))))
        .unwrap();

    let (mut gui, _) = Rpc::connect_as(addr, &ticket, GUI_ORIGIN).await;
    let _ = gui.call("initialize", json!({})).await;
    let listed = gui.call("surface/list", json!({})).await;
    assert_eq!(
        listed["result"]["surfaces"][0],
        json!({ "id": "counter", "title": "计数器", "hud": false, "web": false }),
        "{listed}"
    );
    let got = gui.call("surface/get", json!({ "id": "counter" })).await;
    assert_eq!(got["result"]["surface"]["body"], "0", "{got}");
    assert_eq!(
        got["result"]["surface"]["actions"][0],
        json!({ "id": "inc", "label": "inc" })
    );

    let clicked = gui
        .call(
            "surface/action",
            json!({ "id": "counter", "action": "inc" }),
        )
        .await;
    assert_eq!(clicked["result"]["closed"], false, "{clicked}");
    assert_eq!(clicked["result"]["surface"]["body"], "1", "{clicked}");
    let pushed = gui
        .wait_notification("surface/changed", Duration::from_secs(5))
        .await;
    assert_eq!(pushed["params"]["id"], "counter", "{pushed}");

    let stray = gui
        .call(
            "surface/action",
            json!({ "id": "counter", "action": "esc" }),
        )
        .await;
    assert_eq!(
        stray["error"]["details"]["code"], "invalid_params",
        "{stray}"
    );
    let done = gui
        .call(
            "surface/action",
            json!({ "id": "counter", "action": "done" }),
        )
        .await;
    assert_eq!(done["result"]["closed"], true, "{done}");

    // 插件在动作里把自己的面板注销了：动作照样算成功，`surface` 是 null。
    struct SelfRemoving(Arc<std::sync::Mutex<Option<cordis::Disposable>>>);
    impl SlotHandler for SelfRemoving {
        fn title(&self) -> String {
            "一次性".into()
        }
        fn hud(&self) -> bool {
            false
        }
        fn render(&self) -> String {
            String::new()
        }
        fn on_key(&self, _key: &str) -> SlotKeyResult {
            if let Some(d) = self.0.lock().unwrap().take() {
                d.dispose_sync();
            }
            SlotKeyResult::Keep
        }
        fn actions(&self) -> Vec<SlotAction> {
            vec![SlotAction {
                id: "bye".into(),
                label: "bye".into(),
            }]
        }
    }
    let holder = Arc::new(std::sync::Mutex::new(None));
    let d = slots
        .register("once".into(), Arc::new(SelfRemoving(holder.clone())))
        .unwrap();
    *holder.lock().unwrap() = Some(d);
    let bye = gui
        .call("surface/action", json!({ "id": "once", "action": "bye" }))
        .await;
    assert!(bye.get("error").is_none(), "{bye}");
    assert_eq!(bye["result"]["surface"], Value::Null, "{bye}");
    assert_eq!(bye["result"]["closed"], true, "{bye}");
}

/// 面板带视图树时 `surface/get` 把规范化的视图投出去，视图里的按钮也能点。
#[tokio::test]
async fn surface_views_are_projected_and_clickable() {
    use dock_base::view::ViewNode;
    use dock_spine::{SlotHandler, SlotKeyResult, TuiSlots, TUI_SLOTS};

    struct Viewed(std::sync::Mutex<Vec<String>>);
    impl SlotHandler for Viewed {
        fn title(&self) -> String {
            "部署助手".into()
        }
        fn hud(&self) -> bool {
            false
        }
        fn render(&self) -> String {
            unreachable!("有视图时不该再跑 render()")
        }
        fn on_key(&self, key: &str) -> SlotKeyResult {
            self.0.lock().unwrap().push(key.into());
            SlotKeyResult::Keep
        }
        fn view(&self) -> Option<ViewNode> {
            Some(ViewNode::parse(&json!({ "type": "stack", "children": [
                { "type": "kv", "items": [{ "label": "环境", "value": "production" }] },
                { "type": "button", "label": "部署", "action": "deploy", "style": "primary" },
                { "type": "sparkline" }
            ]})))
        }
    }

    let root = harness_root().await;
    root.plugin(dock_spine::tui_slots(), ())
        .unwrap()
        .wait()
        .await
        .unwrap();
    let (addr, ticket, _serve) = serve_trusted(&root).await;
    let slots = root.require::<TuiSlots>(TUI_SLOTS).unwrap();
    let probe = Arc::new(Viewed(Default::default()));
    let _slot = slots.register("deploy".into(), probe.clone()).unwrap();
    let (mut gui, _) = Rpc::connect_as(addr, &ticket, GUI_ORIGIN).await;
    let _ = gui.call("initialize", json!({})).await;

    let got = gui.call("surface/get", json!({ "id": "deploy" })).await;
    let view = &got["result"]["surface"]["view"];
    assert_eq!(view["type"], "stack", "{got}");
    assert_eq!(view["children"][1]["action"], "deploy");
    assert_eq!(
        view["children"][2]["type"], "sparkline",
        "不认识的节点原样带回"
    );
    assert!(got["result"]["surface"]["body"]
        .as_str()
        .unwrap()
        .contains("环境：production"));

    let clicked = gui
        .call(
            "surface/action",
            json!({ "id": "deploy", "action": "deploy" }),
        )
        .await;
    assert!(clicked.get("error").is_none(), "{clicked}");
    assert_eq!(*probe.0.lock().unwrap(), vec!["deploy"]);
}

/// 配对来的网页只看得到面板列表（id、标题）：取正文、点动作都要跑插件脚本，正文也可能
/// 带本机信息，同设置页只认受信连接。
#[tokio::test]
async fn paired_pages_cannot_act_on_plugin_surfaces() {
    let h = Harness::boot().await;
    let ticket = h.pair_ticket().await;
    let mut rpc = Rpc::connect(h.addr, &ticket).await;
    let _ = rpc.call("initialize", json!({})).await;
    let listed = rpc.call("surface/list", json!({})).await;
    assert_eq!(listed["result"]["surfaces"], json!([]), "{listed}");
    let got = rpc.call("surface/get", json!({ "id": "x" })).await;
    assert_eq!(got["error"]["details"]["code"], "forbidden", "{got}");
    let acted = rpc
        .call("surface/action", json!({ "id": "x", "action": "y" }))
        .await;
    assert_eq!(acted["error"]["details"]["code"], "forbidden", "{acted}");
    let web = rpc.call("surface/web", json!({ "id": "x" })).await;
    assert_eq!(
        web["error"]["details"]["code"], "forbidden",
        "插件 HTML 只给受信连接：{web}"
    );
}

/// web 面板：`surface/list` / `get` 带 `web`，`surface/web` 回插件的 HTML；没有 web 界面的面板回错。
#[tokio::test]
async fn surface_web_serves_the_plugin_html() {
    use dock_spine::{SlotHandler, SlotKeyResult, TuiSlots, TUI_SLOTS};

    struct Web(bool);
    impl SlotHandler for Web {
        fn title(&self) -> String {
            "轨迹".into()
        }
        fn hud(&self) -> bool {
            false
        }
        fn render(&self) -> String {
            "在 GUI 里看".into()
        }
        fn on_key(&self, _key: &str) -> SlotKeyResult {
            SlotKeyResult::Keep
        }
        fn has_web(&self) -> bool {
            self.0
        }
        fn web(&self) -> Result<String, String> {
            if self.0 {
                Ok("<p>trajectory</p>".into())
            } else {
                Err("这个面板没有 web 界面".into())
            }
        }
    }

    let root = harness_root().await;
    root.plugin(dock_spine::tui_slots(), ())
        .unwrap()
        .wait()
        .await
        .unwrap();
    let (addr, ticket, _serve) = serve_trusted(&root).await;
    let slots = root.require::<TuiSlots>(TUI_SLOTS).unwrap();
    let _a = slots.register("traj".into(), Arc::new(Web(true))).unwrap();
    let _b = slots
        .register("plain".into(), Arc::new(Web(false)))
        .unwrap();
    let (mut gui, _) = Rpc::connect_as(addr, &ticket, GUI_ORIGIN).await;
    let init = gui.call("initialize", json!({})).await;
    assert_eq!(init["result"]["capabilities"]["surfaceWeb"], true, "{init}");

    let listed = gui.call("surface/list", json!({})).await;
    let surfaces = listed["result"]["surfaces"].as_array().unwrap();
    let web_of = |id: &str| surfaces.iter().find(|s| s["id"] == id).unwrap()["web"].clone();
    assert_eq!(web_of("traj"), true);
    assert_eq!(web_of("plain"), false);
    let got = gui.call("surface/get", json!({ "id": "traj" })).await;
    assert_eq!(got["result"]["surface"]["web"], true, "{got}");

    let html = gui.call("surface/web", json!({ "id": "traj" })).await;
    assert_eq!(html["result"]["html"], "<p>trajectory</p>", "{html}");
    let none = gui.call("surface/web", json!({ "id": "plain" })).await;
    assert!(
        none["error"]["message"]
            .as_str()
            .unwrap_or("")
            .contains("web 界面"),
        "{none}"
    );
    let missing = gui.call("surface/web", json!({ "id": "nope" })).await;
    assert_eq!(
        missing["error"]["details"]["code"], "not_found",
        "{missing}"
    );
}

/// 插件的状态项经 `status/list` 投给 GUI（只认受信连接），改了推 `status/changed`。
#[tokio::test]
async fn status_items_reach_the_gui() {
    use dock_base::view::Tone;
    use dock_spine::{StatusItem, StatusItems, STATUS_ITEMS};

    let root = harness_root().await;
    for p in [dock_spine::tui_slots(), dock_spine::status_items()] {
        root.plugin(p, ()).unwrap().wait().await.unwrap();
    }
    let (addr, ticket, _serve) = serve_trusted(&root).await;
    let status = root.require::<StatusItems>(STATUS_ITEMS).unwrap();
    let (token, _item) = status
        .register(StatusItem {
            tone: Tone::Accent,
            surface: Some("deploy".into()),
            tooltip: Some("部署助手".into()),
            ..StatusItem::new("deploy", "部署中 60%")
        })
        .unwrap();

    let (mut gui, _) = Rpc::connect_as(addr, &ticket, GUI_ORIGIN).await;
    let _ = gui.call("initialize", json!({})).await;
    let listed = gui.call("status/list", json!({})).await;
    assert_eq!(
        listed["result"]["items"][0],
        json!({ "id": "deploy", "text": "部署中 60%", "tone": "accent",
                "tooltip": "部署助手", "surface": "deploy" }),
        "{listed}"
    );
    status.update(
        token,
        StatusItem {
            tone: Tone::Success,
            ..StatusItem::new("deploy", "已部署")
        },
    );
    let pushed = gui
        .wait_notification("status/changed", Duration::from_secs(5))
        .await;
    assert_eq!(pushed["params"]["id"], "deploy", "{pushed}");

    // 按会话看：那个会话自己的优先，别的会话用共用的；`null` 只给共用的；不带 = 最近写的。
    let sessions = root.require::<Sessions>(SESSIONS).unwrap();
    sessions.assign_ephemeral_id();
    let live = sessions.live_session_id();
    assert!(status.update_in(Some(&live), token, StatusItem::new("deploy", "这个会话的")));
    for (params, text) in [
        (json!({ "threadId": "live" }), "这个会话的"),
        (json!({ "threadId": live }), "这个会话的"),
        (json!({ "threadId": "not-open" }), "已部署"),
        (json!({ "threadId": null }), "已部署"),
        (json!({}), "这个会话的"),
    ] {
        let got = gui.call("status/list", params.clone()).await;
        assert_eq!(got["result"]["items"][0]["text"], text, "{params}");
    }
}

/// 配对网页拿不到状态项（文字是插件内容）。
#[tokio::test]
async fn paired_pages_cannot_list_status_items() {
    let h = Harness::boot().await;
    let ticket = h.pair_ticket().await;
    let mut rpc = Rpc::connect(h.addr, &ticket).await;
    let _ = rpc.call("initialize", json!({})).await;
    let listed = rpc.call("status/list", json!({})).await;
    assert_eq!(listed["error"]["details"]["code"], "forbidden", "{listed}");
}

/// 工具卡视图按需取：`tool/views` 列出有视图的工具，`tool/view` 按日志里那次调用画；
/// 配对网页取不到（会跑插件脚本）。
#[tokio::test]
async fn tool_views_render_logged_calls_on_demand() {
    use dock_base::view::ViewNode;
    use dock_spine::{ToolViewInput, ToolViews, TOOL_VIEWS};

    let root = harness_root().await;
    root.plugin(dock_spine::tool_views(), ())
        .unwrap()
        .wait()
        .await
        .unwrap();
    let (addr, ticket, _serve) = serve_trusted(&root).await;
    let views = root.require::<ToolViews>(TOOL_VIEWS).unwrap();
    let _v = views
        .register(
            "deploy_status",
            Arc::new(|input: &ToolViewInput<'_>| {
                Some(ViewNode::parse(&json!({
                    "type": "kv",
                    "items": [{ "label": "状态", "value": input.output, "tone": "success" }]
                })))
            }),
        )
        .unwrap();
    root.require::<Sessions>(SESSIONS)
        .unwrap()
        .append(LogEvent::ToolExecute {
            id: "call-1".into(),
            name: "deploy_status".into(),
            arguments: r#"{"env":"production"}"#.into(),
            content: "运行中".into(),
            images: vec![],
            is_error: false,
        });

    let (mut gui, _) = Rpc::connect_as(addr, &ticket, GUI_ORIGIN).await;
    let _ = gui.call("initialize", json!({})).await;
    let listed = gui.call("tool/views", json!({})).await;
    assert_eq!(
        listed["result"]["tools"],
        json!(["deploy_status"]),
        "{listed}"
    );
    let drawn = gui
        .call(
            "tool/view",
            json!({ "threadId": "live", "itemId": "call-1" }),
        )
        .await;
    assert_eq!(
        drawn["result"]["view"],
        json!({ "type": "kv", "items": [{ "label": "状态", "value": "运行中", "tone": "success" }] }),
        "{drawn}"
    );
    let missing = gui
        .call("tool/view", json!({ "threadId": "live", "itemId": "nope" }))
        .await;
    assert_eq!(
        missing["error"]["details"]["code"], "not_found",
        "{missing}"
    );
}

#[tokio::test]
async fn paired_pages_cannot_render_tool_views() {
    let h = Harness::boot().await;
    let ticket = h.pair_ticket().await;
    let mut rpc = Rpc::connect(h.addr, &ticket).await;
    let _ = rpc.call("initialize", json!({})).await;
    let drawn = rpc.call("tool/view", json!({ "itemId": "x" })).await;
    assert_eq!(drawn["error"]["details"]["code"], "forbidden", "{drawn}");
}

/// 插件设置卡：设置页按 schema 拿表单、改值；不合法整组不写；密钥只说设没设。
#[tokio::test]
async fn plugin_settings_cards_reach_the_settings_page() {
    use dock_base::plugin_settings::SettingsSchema;
    use dock_spine::{PluginSettings, PLUGIN_SETTINGS};

    let root = harness_root().await;
    root.plugin(dock_spine::plugin_settings(), ())
        .unwrap()
        .wait()
        .await
        .unwrap();
    let (addr, ticket, _serve) = serve_trusted(&root).await;
    let settings = root.require::<PluginSettings>(PLUGIN_SETTINGS).unwrap();
    let _card = settings
        .register(
            "deploy",
            SettingsSchema::parse(&json!({
                "title": "部署助手",
                "fields": [
                    { "key": "region", "type": "select", "options": ["cn", "us"], "default": "cn" },
                    { "key": "timeout", "type": "number", "min": 10, "max": 600 },
                    { "key": "gwtest-deploy-token", "type": "secret" }
                ]
            }))
            .unwrap(),
        )
        .unwrap();

    let (mut gui, _) = Rpc::connect_as(addr, &ticket, GUI_ORIGIN).await;
    let _ = gui.call("initialize", json!({})).await;
    let listed = gui.call("plugin/settings/list", json!({})).await;
    assert_eq!(
        listed["result"]["plugins"],
        json!([{ "pluginId": "deploy", "title": "部署助手" }]),
        "{listed}"
    );
    let got = gui
        .call("plugin/settings/get", json!({ "pluginId": "deploy" }))
        .await;
    assert_eq!(got["result"]["values"]["region"], "cn", "{got}");
    assert_eq!(got["result"]["secrets"]["gwtest-deploy-token"], false);
    assert_eq!(got["result"]["schema"]["fields"][0]["type"], "select");

    let bad = gui
        .call(
            "plugin/settings/set",
            json!({ "pluginId": "deploy", "values": { "region": "us", "timeout": 5 } }),
        )
        .await;
    assert_eq!(bad["result"]["ok"], false, "{bad}");
    assert_eq!(bad["result"]["errors"]["timeout"], "最小 10");
    assert_eq!(
        settings.get("deploy", "region"),
        Some(json!("cn")),
        "整组不写"
    );

    let ok = gui
        .call(
            "plugin/settings/set",
            json!({ "pluginId": "deploy", "values": {
                "region": "us", "timeout": 30, "gwtest-deploy-token": "s3cret"
            }}),
        )
        .await;
    assert_eq!(ok["result"]["ok"], true, "{ok}");
    assert_eq!(ok["result"]["settings"]["values"]["region"], "us");
    assert_eq!(
        ok["result"]["settings"]["secrets"]["gwtest-deploy-token"],
        true
    );
    assert!(
        !ok.to_string().contains("s3cret"),
        "密钥原值不能回到界面：{ok}"
    );
    let pushed = gui
        .wait_notification("plugin/settings/changed", Duration::from_secs(5))
        .await;
    assert_eq!(pushed["params"]["pluginId"], "deploy");
    // 留空不改；null 删掉。
    let keep = gui
        .call(
            "plugin/settings/set",
            json!({ "pluginId": "deploy", "values": { "gwtest-deploy-token": "" } }),
        )
        .await;
    assert_eq!(
        keep["result"]["settings"]["secrets"]["gwtest-deploy-token"],
        true
    );
    let cleared = gui
        .call(
            "plugin/settings/set",
            json!({ "pluginId": "deploy", "values": { "gwtest-deploy-token": null } }),
        )
        .await;
    assert_eq!(
        cleared["result"]["settings"]["secrets"]["gwtest-deploy-token"], false,
        "{cleared}"
    );
}

#[tokio::test]
async fn paired_pages_cannot_touch_plugin_settings() {
    let h = Harness::boot().await;
    let ticket = h.pair_ticket().await;
    let mut rpc = Rpc::connect(h.addr, &ticket).await;
    let _ = rpc.call("initialize", json!({})).await;
    let listed = rpc.call("plugin/settings/list", json!({})).await;
    assert_eq!(listed["error"]["details"]["code"], "forbidden", "{listed}");
}

/// 侧边聊天：从一个会话分叉一张只读旁问页（不进会话列表、面板里不重放主线），
/// 在里面问答，起草笔记，写回主会话（主会话投出 `item/side_note`，不开新的一轮）；
/// 主会话关掉时它一起关。
#[tokio::test]
async fn side_chat_forks_answers_and_merges_back() {
    let h = Harness::boot_with_pages().await;
    let ticket = h.pair_ticket().await;
    let mut rpc = Rpc::connect(h.addr, &ticket).await;
    let init = rpc.call("initialize", json!({})).await;
    assert_eq!(init["result"]["capabilities"]["sideChat"], true, "{init}");

    let dir = project_dir("side-chat");
    let started = rpc
        .call("thread/start", json!({ "cwd": dir.display().to_string() }))
        .await;
    let parent = started["result"]["thread"]["id"]
        .as_str()
        .unwrap()
        .to_string();
    let _ = rpc
        .call("thread/subscribe", json!({ "threadId": parent }))
        .await;
    let _ = rpc
        .call(
            "turn/start",
            json!({ "threadId": parent, "message": "主线的问题" }),
        )
        .await;
    rpc.wait_notification("turn/completed", Duration::from_secs(5))
        .await;

    let opened = rpc
        .call("thread/aside/start", json!({ "threadId": parent }))
        .await;
    let aside = opened["result"]["thread"]["id"]
        .as_str()
        .unwrap_or_else(|| panic!("{opened}"))
        .to_string();
    assert_eq!(
        opened["result"]["parentThreadId"],
        json!(parent),
        "{opened}"
    );
    assert_eq!(opened["result"]["existing"], false, "{opened}");
    assert_ne!(aside, parent);
    let again = rpc
        .call("thread/aside/start", json!({ "threadId": parent }))
        .await;
    assert_eq!(
        again["result"]["thread"]["id"],
        json!(aside),
        "每个会话一张"
    );
    assert_eq!(again["result"]["existing"], true, "{again}");

    let listed = rpc.call("thread/list", json!({ "scope": "all" })).await;
    let ids: Vec<&str> = listed["result"]["threads"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|t| t["id"].as_str())
        .collect();
    assert!(ids.contains(&parent.as_str()), "{listed}");
    assert!(
        !ids.contains(&aside.as_str()),
        "侧边聊天不进会话列表：{listed}"
    );

    let empty = rpc
        .call("thread/history", json!({ "threadId": aside }))
        .await;
    assert_eq!(
        empty["result"]["events"],
        json!([]),
        "面板里不重放主线：{empty}"
    );

    let _ = rpc
        .call("thread/subscribe", json!({ "threadId": aside }))
        .await;
    let _ = rpc
        .call(
            "turn/start",
            json!({ "threadId": aside, "message": "旁问" }),
        )
        .await;
    rpc.wait_notification("turn/completed", Duration::from_secs(5))
        .await;
    let history = rpc
        .call("thread/history", json!({ "threadId": aside }))
        .await;
    let users: Vec<Value> = history["result"]["events"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["method"] == "item/user_message")
        .map(|e| e["payload"]["content"].clone())
        .collect();
    assert_eq!(users, vec![json!("旁问")], "{history}");

    // echo 假模型第一步总是调工具、不写正文：起草照实报 `draft_failed`，不交空笔记。
    // 起草成功的路径见 dock-spine `tests/steer.rs`。
    let drafted = rpc
        .call("thread/aside/handback", json!({ "threadId": aside }))
        .await;
    assert_eq!(
        drafted["error"]["details"]["code"], "draft_failed",
        "{drafted}"
    );
    let wrong = rpc
        .call("thread/aside/handback", json!({ "threadId": parent }))
        .await;
    assert!(wrong["error"].is_object(), "主会话不能起草：{wrong}");

    let merged = rpc
        .call(
            "thread/aside/merge",
            json!({ "threadId": parent, "note": "retry 要退避" }),
        )
        .await;
    assert_eq!(merged["result"]["delivery"], "history", "{merged}");
    let note = rpc
        .wait_notification("item/side_note", Duration::from_secs(5))
        .await;
    assert_eq!(note["params"]["threadId"], json!(parent), "{note}");
    assert_eq!(note["params"]["text"], "retry 要退避", "{note}");
    let wrong = rpc
        .call(
            "thread/aside/merge",
            json!({ "threadId": aside, "note": "x" }),
        )
        .await;
    assert!(wrong["error"].is_object(), "不能写进侧边聊天：{wrong}");
    let empty_note = rpc
        .call(
            "thread/aside/merge",
            json!({ "threadId": parent, "note": "  " }),
        )
        .await;
    assert!(empty_note["error"].is_object(), "{empty_note}");

    let _ = rpc
        .call("thread/close", json!({ "threadId": parent }))
        .await;
    let gone = rpc
        .call(
            "turn/start",
            json!({ "threadId": aside, "message": "还在吗" }),
        )
        .await;
    assert!(
        gone["error"].is_object(),
        "主会话关了，侧边聊天也关：{gone}"
    );
}

/// 用户说「改」：先 `search_replace` 把 a.txt 里的 hello 改成 HELLO（相对路径，按线程目录展开），
/// 工具结果回来后收尾。说「用命令改」：跑一条命令，搬走 a.txt、新建一个文件。
struct EditHello;

impl Sampler for EditHello {
    fn sample<'a>(
        &'a self,
        request: PromptRequest,
        _on_delta: Box<dyn FnMut(StreamDelta) + Send + 'a>,
    ) -> BoxFuture<'a, LlmOutput> {
        // 最近一条用户消息说了「改」，而且它后面还没有工具结果（提醒可能排在它后面）。
        let asked = request
            .history
            .iter()
            .rev()
            .take_while(|e| !matches!(e, LogEvent::ToolExecute { .. }))
            .any(|e| matches!(e, LogEvent::User(t) if t.contains("改")));
        let by_command = request
            .history
            .iter()
            .any(|e| matches!(e, LogEvent::User(t) if t.contains("用命令改")));
        Box::pin(async move {
            if asked && by_command {
                return LlmOutput {
                    tool_calls: vec![ToolCall {
                        id: "run-1".into(),
                        name: "bash".into(),
                        arguments: json!({ "command": "mv a.txt b.txt && echo x > made.txt" })
                            .to_string(),
                    }],
                    ..LlmOutput::default()
                };
            }
            if asked {
                return LlmOutput {
                    tool_calls: vec![ToolCall {
                        id: "edit-1".into(),
                        name: "search_replace".into(),
                        arguments: json!({
                            "file_path": "a.txt",
                            "old_string": "hello",
                            "new_string": "HELLO",
                        })
                        .to_string(),
                    }],
                    ..LlmOutput::default()
                };
            }
            LlmOutput {
                text: "改好了".into(),
                ..LlmOutput::default()
            }
        })
    }
}

/// 每轮改动：agent 用编辑工具改了文件，这一轮推 `turn/changes/updated`（`turnId` 同
/// `turn/start` 回的），`list` / `diff` 查得到，`revert` 恢复原文并再推一条；`vcs/worktree/diff`
/// 带上未跟踪的新文件。
#[tokio::test]
async fn turn_changes_project_list_diff_and_revert() {
    let root = harness_root_tools(Some(Arc::new(EditHello)), true).await;
    root.plugin(agent_presets(), ())
        .unwrap()
        .wait()
        .await
        .unwrap();
    root.plugin(
        dock_spine::tabs(),
        dock_spine::TabsConfig::headless(test_page_mount()),
    )
    .unwrap()
    .wait()
    .await
    .unwrap();
    root.plugin(dock_spine::turn_changes(), ())
        .unwrap()
        .wait()
        .await
        .unwrap();
    let (addr, ticket, _serve) = serve_trusted(&root).await;
    let (mut gui, _) = Rpc::connect_as(addr, &ticket, GUI_ORIGIN).await;
    let init = gui.call("initialize", json!({})).await;
    assert_eq!(
        init["result"]["capabilities"]["turnChanges"], true,
        "{init}"
    );
    let dir = project_dir("turn-changes");
    let git = |args: &[&str]| {
        let ok = std::process::Command::new("git")
            .args(["-c", "user.email=t@t", "-c", "user.name=t"])
            .args(args)
            .current_dir(&dir)
            .output()
            .unwrap()
            .status
            .success();
        assert!(ok, "git {args:?}");
    };
    std::fs::write(dir.join("a.txt"), "hello\nworld\n").unwrap();
    git(&["init", "-q"]);
    git(&["add", "a.txt"]);
    git(&["commit", "-qm", "init"]);
    let started = gui
        .call("thread/start", json!({ "cwd": dir.display().to_string() }))
        .await;
    let id = started["result"]["thread"]["id"]
        .as_str()
        .unwrap_or_else(|| panic!("{started}"))
        .to_string();
    let _ = gui
        .call("thread/subscribe", json!({ "threadId": id }))
        .await;
    let _ = gui
        .call(
            "thread/approval/set",
            json!({ "threadId": id, "mode": "auto" }),
        )
        .await;

    let turn = gui
        .call("turn/start", json!({ "threadId": id, "message": "改一下" }))
        .await;
    let turn_id = turn["result"]["turnId"]
        .as_str()
        .unwrap_or_else(|| panic!("{turn}"))
        .to_string();
    let notes = notes_until(&mut gui, Duration::from_secs(10), |n| {
        n["method"] == "turn/completed"
    })
    .await;
    let pushed = notes
        .iter()
        .rfind(|n| n["method"] == "turn/changes/updated")
        .unwrap_or_else(|| panic!("改了文件要推改动：{notes:#?}"));
    assert_eq!(pushed["params"]["turnId"], turn_id.as_str());
    let changes = &pushed["params"]["changes"];
    assert_eq!(changes["files"][0]["path"], "a.txt", "{changes}");
    assert_eq!(changes["files"][0]["status"], "modified");
    assert_eq!(
        (changes["added"].as_u64(), changes["removed"].as_u64()),
        (Some(1), Some(1))
    );
    assert_eq!(
        std::fs::read_to_string(dir.join("a.txt")).unwrap(),
        "HELLO\nworld\n"
    );

    let listed = gui
        .call("turn/changes/list", json!({ "threadId": id }))
        .await;
    assert_eq!(
        listed["result"]["turns"][0]["turnId"],
        turn_id.as_str(),
        "{listed}"
    );
    let diff = gui
        .call(
            "turn/changes/diff",
            json!({ "threadId": id, "turnId": turn_id }),
        )
        .await;
    let text = diff["result"]["diff"]
        .as_str()
        .unwrap_or_else(|| panic!("{diff}"));
    assert!(text.contains("-hello\n+HELLO\n"), "{text}");

    // 工作区 diff：改过的 a.txt + 未跟踪的新文件。
    std::fs::write(dir.join("fresh.md"), "new\n").unwrap();
    let worktree = gui
        .call("vcs/worktree/diff", json!({ "threadId": id }))
        .await;
    let text = worktree["result"]["diff"]
        .as_str()
        .unwrap_or_else(|| panic!("{worktree}"));
    assert!(text.contains("+HELLO"), "{text}");
    assert!(
        text.contains("+++ b/fresh.md\n@@ -0,0 +1,1 @@\n+new"),
        "{text}"
    );

    let reverted = gui
        .call(
            "turn/changes/revert",
            json!({ "threadId": id, "turnId": turn_id }),
        )
        .await;
    assert_eq!(
        reverted["result"]["restored"],
        json!(["a.txt"]),
        "{reverted}"
    );
    assert_eq!(
        reverted["result"]["changes"]["reverted"], true,
        "{reverted}"
    );
    assert_eq!(
        std::fs::read_to_string(dir.join("a.txt")).unwrap(),
        "hello\nworld\n"
    );
    notes_until(&mut gui, Duration::from_secs(5), |n| {
        n["method"] == "turn/changes/updated" && n["params"]["changes"]["reverted"] == true
    })
    .await;
    let again = gui
        .call(
            "turn/changes/revert",
            json!({ "threadId": id, "turnId": turn_id }),
        )
        .await;
    assert_eq!(
        again["error"]["details"]["code"], "revert_failed",
        "{again}"
    );
    let missing = gui
        .call(
            "turn/changes/diff",
            json!({ "threadId": id, "turnId": "t99" }),
        )
        .await;
    assert_eq!(
        missing["error"]["details"]["code"], "not_found",
        "{missing}"
    );

    // 命令改的也推，每个文件写明是哪次调用（`itemId` 同对话流里那次调用的）；搬走的是改名。
    let turn = gui
        .call(
            "turn/start",
            json!({ "threadId": id, "message": "用命令改" }),
        )
        .await;
    let turn_id = turn["result"]["turnId"].as_str().unwrap().to_string();
    let notes = notes_until(&mut gui, Duration::from_secs(20), |n| {
        n["method"] == "turn/completed"
    })
    .await;
    let pushed = notes
        .iter()
        .rfind(|n| {
            n["method"] == "turn/changes/updated" && n["params"]["turnId"] == turn_id.as_str()
        })
        .unwrap_or_else(|| panic!("命令改了文件要推改动：{notes:#?}"));
    let changes = &pushed["params"]["changes"];
    let files = changes["files"].as_array().unwrap();
    assert_eq!(files.len(), 2, "{changes}");
    let moved = files.iter().find(|f| f["path"] == "b.txt").unwrap();
    assert_eq!(moved["renamedFrom"], "a.txt", "{changes}");
    let made = files.iter().find(|f| f["path"] == "made.txt").unwrap();
    assert_eq!(made["status"], "added");
    assert_eq!(
        made["calls"],
        json!([{ "itemId": "run-1", "toolName": "bash", "via": "command", "added": 1, "removed": 0 }])
    );
    assert!(notes
        .iter()
        .any(|n| n["method"] == "item/tool_started" && n["params"]["itemId"] == "run-1"));
}

/// 用户说「改外面」就用绝对路径改工作区外的那个文件（`hello` → `HELLO`）。
struct EditOutside(std::path::PathBuf);

impl Sampler for EditOutside {
    fn sample<'a>(
        &'a self,
        request: PromptRequest,
        _on_delta: Box<dyn FnMut(StreamDelta) + Send + 'a>,
    ) -> BoxFuture<'a, LlmOutput> {
        let asked = request
            .history
            .iter()
            .rev()
            .take_while(|e| !matches!(e, LogEvent::ToolExecute { .. }))
            .any(|e| matches!(e, LogEvent::User(t) if t.contains("改外面")));
        let path = self.0.clone();
        Box::pin(async move {
            if asked {
                return LlmOutput {
                    tool_calls: vec![ToolCall {
                        id: "edit-outside".into(),
                        name: "search_replace".into(),
                        arguments: json!({
                            "file_path": path,
                            "old_string": "hello",
                            "new_string": "HELLO",
                        })
                        .to_string(),
                    }],
                    ..LlmOutput::default()
                };
            }
            LlmOutput {
                text: "改好了".into(),
                ..LlmOutput::default()
            }
        })
    }
}

/// `fs/read` 收绝对路径：受信连接不需要会话，进程读得了就能读（agent 改过的、没改过的都算）。
/// 配对来的网页连问都不让问。
#[tokio::test]
async fn fs_read_opens_files_the_agent_edited_outside_the_workspace() {
    let outside = project_dir("fs-outside-files");
    let note = outside.join("note.md");
    let untouched = outside.join("untouched.md");
    std::fs::write(&note, "hello\nworld\n").unwrap();
    std::fs::write(&untouched, "secret\n").unwrap();

    let root = harness_root_tools(Some(Arc::new(EditOutside(note.clone()))), true).await;
    root.plugin(agent_presets(), ())
        .unwrap()
        .wait()
        .await
        .unwrap();
    root.plugin(
        dock_spine::tabs(),
        dock_spine::TabsConfig::headless(test_page_mount()),
    )
    .unwrap()
    .wait()
    .await
    .unwrap();
    root.plugin(dock_spine::turn_changes(), ())
        .unwrap()
        .wait()
        .await
        .unwrap();
    let (addr, ticket, _serve) = serve_trusted(&root).await;
    let (mut gui, _) = Rpc::connect_as(addr, &ticket, GUI_ORIGIN).await;
    let init = gui.call("initialize", json!({})).await;
    assert_eq!(
        init["result"]["capabilities"]["workspaceFilesOutside"], true,
        "{init}"
    );
    let dir = project_dir("fs-outside-proj");
    let started = gui
        .call("thread/start", json!({ "cwd": dir.display().to_string() }))
        .await;
    let id = started["result"]["thread"]["id"]
        .as_str()
        .unwrap_or_else(|| panic!("{started}"))
        .to_string();
    let _ = gui
        .call("thread/subscribe", json!({ "threadId": id }))
        .await;
    let _ = gui
        .call(
            "thread/approval/set",
            json!({ "threadId": id, "mode": "auto" }),
        )
        .await;

    // 不需要会话：绝对路径只要进程读得了就能读，没改过的也算。
    let before = gui
        .call("fs/read", json!({ "path": note.display().to_string() }))
        .await;
    assert_eq!(before["result"]["text"], "hello\nworld\n", "{before}");
    let untouched_read = gui
        .call(
            "fs/read",
            json!({ "path": untouched.display().to_string() }),
        )
        .await;
    assert_eq!(
        untouched_read["result"]["text"], "secret\n",
        "{untouched_read}"
    );

    let _ = gui
        .call("turn/start", json!({ "threadId": id, "message": "改外面" }))
        .await;
    notes_until(&mut gui, Duration::from_secs(10), |n| {
        n["method"] == "turn/completed"
    })
    .await;
    assert_eq!(std::fs::read_to_string(&note).unwrap(), "HELLO\nworld\n");

    let read = gui
        .call(
            "fs/read",
            json!({ "threadId": id, "path": note.display().to_string() }),
        )
        .await;
    assert_eq!(read["result"]["kind"], "text", "{read}");
    assert_eq!(read["result"]["text"], "HELLO\nworld\n", "{read}");
    assert_eq!(read["result"]["path"], note.display().to_string(), "{read}");
    let raw = gui
        .call(
            "fs/read",
            json!({ "threadId": id, "path": note.display().to_string(), "raw": true, "offset": 0, "length": 5 }),
        )
        .await;
    assert_eq!(raw["result"]["kind"], "bytes", "{raw}");
    assert_eq!(raw["result"]["data"], "SEVMTE8=", "{raw}");
}

/// 受信连接读写绝对路径不绑会话。相对路径出了 cwd 照旧拒。
#[tokio::test]
async fn trusted_client_reads_and_writes_absolute_paths_without_a_session() {
    let root = harness_root().await;
    let (addr, ticket, _serve) = serve_trusted(&root).await;
    let (mut gui, _) = Rpc::connect_as(addr, &ticket, GUI_ORIGIN).await;
    let _ = gui.call("initialize", json!({})).await;

    let dir = project_dir("fs-anywhere");
    let note = dir.join("note.md");
    std::fs::write(&note, "外面\n").unwrap();

    let read = gui
        .call("fs/read", json!({ "path": note.display().to_string() }))
        .await;
    assert_eq!(read["result"]["kind"], "text", "{read}");
    assert_eq!(read["result"]["text"], "外面\n", "{read}");
    let base = read["result"]["modifiedMs"].as_u64().unwrap();
    let saved = gui
        .call(
            "fs/write",
            json!({
                "path": note.display().to_string(),
                "text": "改过\n",
                "baseModifiedMs": base,
            }),
        )
        .await;
    assert!(saved.get("error").is_none(), "{saved}");
    assert_eq!(std::fs::read_to_string(&note).unwrap(), "改过\n");
    let stale = gui
        .call(
            "fs/write",
            json!({
                "path": note.display().to_string(),
                "text": "覆盖",
                "baseModifiedMs": 1,
            }),
        )
        .await;
    assert_eq!(stale["error"]["details"]["code"], "conflict", "{stale}");
    assert_eq!(std::fs::read_to_string(&note).unwrap(), "改过\n");

    // 相对路径没有点名会话：不靠绝对路径这条路把工作区打开。
    let rel = gui
        .call("fs/read", json!({ "path": "../fs-anywhere-escape.md" }))
        .await;
    assert_eq!(rel["error"]["details"]["code"], "invalid_params", "{rel}");
}

/// `workflow/catalog` 不需要开会话，内置脚本整段都在。
#[tokio::test]
async fn workflow_catalog_returns_builtin_scripts_without_a_session() {
    let root = harness_root().await;
    let (addr, ticket, _serve) = serve_trusted(&root).await;
    let (mut gui, _) = Rpc::connect_as(addr, &ticket, GUI_ORIGIN).await;
    let _ = gui.call("initialize", json!({})).await;
    let listed = gui.call("workflow/catalog", json!({})).await;
    let rows = listed["result"]["workflows"]
        .as_array()
        .unwrap_or_else(|| panic!("{listed}"));
    let research = rows
        .iter()
        .find(|row| row["name"] == "deep-research")
        .unwrap_or_else(|| panic!("{listed}"));
    assert!(
        research["script"]
            .as_str()
            .is_some_and(|s| s.contains("phase(\"拆问题\")")),
        "{research}"
    );
}

/// `rhai/outline` 不执行脚本。函数体、非常量参数、闭包里的 register_tool 都在结果里。
#[tokio::test]
async fn rhai_outline_walks_the_ast_without_a_session() {
    let root = harness_root().await;
    let (addr, ticket, _serve) = serve_trusted(&root).await;
    let (mut gui, _) = Rpc::connect_as(addr, &ticket, GUI_ORIGIN).await;
    let _ = gui.call("initialize", json!({})).await;
    let outlined = gui
        .call(
            "rhai/outline",
            json!({
                "script": r#"
                    fn prepare(target) {
                        phase("Prep");
                        agent("look at " + target, #{ label: "scout:" + target });
                    }
                    if ready { prepare(name); } else { pause("verification", "missing"); }
                    host.register_tool(#{
                        name: "memo_get",
                        description: "读便签",
                        parameters: #{
                            "type": "object",
                            properties: #{ q: #{ "type": "string", description: "问什么" } },
                            required: ["q"],
                        },
                        execute: |args| { "memo-ok" },
                    });
                "#,
            }),
        )
        .await;
    let nodes = outlined["result"]["nodes"].to_string();
    assert!(nodes.contains("Prep"), "{outlined}");
    assert!(nodes.contains("scout:"), "{outlined}");
    assert!(nodes.contains("look at"), "{outlined}");
    assert_eq!(
        outlined["result"]["tools"][0]["name"], "memo_get",
        "{outlined}"
    );
    assert_eq!(
        outlined["result"]["tools"][0]["returns"], "memo-ok",
        "{outlined}"
    );
    assert_eq!(
        outlined["result"]["tools"][0]["params"][0]["required"], true,
        "{outlined}"
    );
    let bad = gui
        .call("rhai/outline", json!({ "script": "this is not { rhai" }))
        .await;
    assert_eq!(bad["error"]["details"]["code"], "invalid_params", "{bad}");
}

/// 配对来的网页：`fs/read` 的绝对路径、`workflow/catalog` 在连接这一层就挡掉（不管有没有这个会话）；相对路径不受影响。
#[tokio::test]
async fn paired_pages_cannot_read_absolute_paths() {
    let h = Harness::boot().await;
    let ticket = h.pair_ticket().await;
    let mut page = Rpc::connect(h.addr, &ticket).await;
    let _ = page.call("initialize", json!({})).await;
    let denied = page.call("fs/read", json!({ "path": "/etc/hosts" })).await;
    assert_eq!(denied["error"]["details"]["code"], "forbidden", "{denied}");
    let tilde = page.call("fs/read", json!({ "path": "~/note.md" })).await;
    assert_eq!(tilde["error"]["details"]["code"], "forbidden", "{tilde}");
    let relative = page.call("fs/read", json!({ "path": "README.md" })).await;
    assert_ne!(
        relative["error"]["details"]["code"], "forbidden",
        "{relative}"
    );
    // 工作流目录带整段脚本，`cwd` 又能填任意绝对路径（读那个项目的 `.dock/workflows`）：同样只给受信连接。
    let catalog = page
        .call("workflow/catalog", json!({ "cwd": "/etc" }))
        .await;
    assert_eq!(
        catalog["error"]["details"]["code"], "forbidden",
        "{catalog}"
    );
}

/// 这个测试二进制共用的记忆目录（`$DOCK_HOME/memory`）。每个用例用自己项目目录算出来的
/// 工作区 scope，互不相干；全局 scope 是共用的，断言只看自己写的那几篇。
fn memory_home() -> std::path::PathBuf {
    isolated_home();
    std::path::PathBuf::from(std::env::var("DOCK_HOME").unwrap()).join("memory")
}

fn write_memory(rel: &str, body: &str) {
    let path = memory_home().join(rel);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, body).unwrap();
}

/// `dir` 这个项目的工作区 scope id（和网关按 `cwd` 算出来的是同一个）。
fn memory_scope(dir: &std::path::Path) -> String {
    format!("workspace-{}", dock_memory::workspace_slug(dir))
}

/// 记忆页拿到 Dock 解析好的 frontmatter（`meta`）：图上每个点都带，界面不再自己猜类型；
/// 打开一篇时来源会话解析成会话（标题、id，子代理的回它所在的会话），会话不在了标出来。
#[tokio::test]
async fn memory_notes_carry_parsed_meta_and_resolved_sources() {
    let root = harness_root().await;
    let (addr, ticket, _serve) = serve_trusted(&root).await;
    let (mut gui, _) = Rpc::connect_as(addr, &ticket, GUI_ORIGIN).await;
    let _ = gui.call("initialize", json!({})).await;
    let dir = project_dir("mem-meta");
    let scope = memory_scope(&dir);

    // 一个落了盘的会话（带一个子代理），一个不在了的。
    let home = std::path::PathBuf::from(std::env::var("DOCK_HOME").unwrap());
    let session_id = format!("memmeta{}", std::process::id());
    let session = home
        .join("sessions")
        .join("mem-meta-proj")
        .join(&session_id);
    let child = session.join("subagents").join("agent-7");
    for d in [&session, &child] {
        std::fs::create_dir_all(d).unwrap();
        std::fs::write(d.join("chat_history.jsonl"), "{}\n").unwrap();
    }
    std::fs::write(
        session.join("meta.json"),
        json!({ "id": session_id, "title": "登录排查", "cwd": dir.display().to_string(), "updated_unix": 1 })
            .to_string(),
    )
    .unwrap();
    write_memory(
        &format!("{scope}/topics/sqli.md"),
        &format!(
            "---\ndescription: 登录接口注入试过不成立\nkind: negative\nstatus: confirmed\nanchor: /api/login\n\
             supersedes: old-login\ntags: [web]\nsessions: [{session_id}, {session_id}/subagents/agent-7, gone-xyz]\n\
             modified: 2026-12-17T08:30:00Z\n---\n# 登录注入不成立\n\n参数化了。\n"
        ),
    );
    write_memory(
        &format!("{scope}/topics/plain.md"),
        "# 普通\n\n没有 frontmatter。\n",
    );

    let graph = gui
        .call(
            "memory/graph",
            json!({ "cwd": dir.display().to_string(), "scopes": [scope] }),
        )
        .await;
    let notes = graph["result"]["notes"].as_array().unwrap().clone();
    let find = |name: &str| {
        notes
            .iter()
            .find(|n| n["name"] == name)
            .unwrap_or_else(|| panic!("没有 {name}：{graph}"))
            .clone()
    };
    let sqli = find("sqli");
    assert_eq!(
        sqli["meta"],
        json!({
            "kind": "negative",
            "status": "confirmed",
            "anchor": "/api/login",
            "description": "登录接口注入试过不成立",
            "supersedes": ["old-login"],
            "tags": ["web"],
            "sessions": [session_id, format!("{session_id}/subagents/agent-7"), "gone-xyz"],
            "modified": "2026-12-17T08:30:00Z",
        }),
        "{sqli}"
    );
    assert_eq!(
        sqli["summary"], "登录接口注入试过不成立",
        "摘要用 description"
    );
    let plain = find("plain");
    assert_eq!(plain["meta"]["kind"], "fact");
    assert_eq!(plain["meta"]["status"], "open");
    assert!(plain["meta"]["sessions"].as_array().unwrap().is_empty());

    let got = gui
        .call("memory/note/get", json!({ "id": sqli["id"] }))
        .await;
    assert_eq!(got["result"]["note"]["meta"]["kind"], "negative", "{got}");
    assert_eq!(
        got["result"]["sources"],
        json!([
            { "ref": session_id, "exists": true, "sessionId": session_id, "agentId": null, "title": "登录排查" },
            { "ref": format!("{session_id}/subagents/agent-7"), "exists": true, "sessionId": session_id, "agentId": "agent-7", "title": "登录排查" },
            { "ref": "gone-xyz", "exists": false },
        ]),
        "{got}"
    );
}

/// 记忆页：笔记投成图。`[[链接]]` 是有方向的边，指向不存在的笔记的单列出来，内容相近
/// 又没链上的是建议边；默认范围是「全局 + 当前项目」，别的项目的笔记要点名或 `all` 才有。
#[tokio::test]
async fn memory_graph_projects_notes_links_and_suggestions() {
    let root = harness_root().await;
    let (addr, ticket, _serve) = serve_trusted(&root).await;
    let (mut gui, _) = Rpc::connect_as(addr, &ticket, GUI_ORIGIN).await;
    let init = gui.call("initialize", json!({})).await;
    assert_eq!(
        init["result"]["capabilities"]["memoryGraph"], true,
        "{init}"
    );

    let dir = project_dir("mem-graph");
    let scope = memory_scope(&dir);
    let other = memory_scope(&project_dir("mem-graph-other"));
    let audit = "审计日志降噪，AuditApplicationService.record 是唯一入口，补全结构化字段。";
    write_memory(
        &format!("{scope}/topics/auth.md"),
        "# 登录方案\n\n用 JWT，刷新见 [[refresh-token]]，还有 [[没写的笔记]]。\n",
    );
    write_memory(
        &format!("{scope}/observations/_inbox/refresh-token.md"),
        "# 刷新令牌\n\n回头看 [[auth]]。\n",
    );
    write_memory(
        &format!("{scope}/topics/audit-a.md"),
        &format!("# 审计日志改造\n\n{audit}\n"),
    );
    write_memory(
        &format!("{scope}/observations/_inbox/flush-20261115-131605.md"),
        &format!("## Decisions & rationale\n- {audit}\n"),
    );
    write_memory(
        &format!("{other}/topics/elsewhere.md"),
        "# 别的项目\n\n引用 [[auth]]。\n",
    );
    write_memory("global/topics/mem-graph-prefs.md", "# 图谱用例的偏好\n");

    // 只看这个项目：结果完全由上面几篇决定。
    let only = gui
        .call(
            "memory/graph",
            json!({ "cwd": dir.display().to_string(), "scopes": [scope] }),
        )
        .await;
    let result = &only["result"];
    assert_eq!(result["currentScope"], json!(scope), "{only}");
    assert_eq!(result["enabled"], false, "记忆默认是关的：{only}");
    assert_eq!(
        result["home"],
        json!(memory_home().display().to_string()),
        "{only}"
    );
    let id = |rel: &str| format!("{scope}/{rel}");
    let notes = result["notes"].as_array().unwrap();
    let note = |rel: &str| {
        notes
            .iter()
            .find(|n| n["id"] == json!(id(rel)))
            .unwrap_or_else(|| panic!("图上没有 {rel}：{only}"))
    };
    assert_eq!(notes.len(), 4, "{only}");
    let auth = note("topics/auth.md");
    assert_eq!(auth["title"], "登录方案", "{only}");
    assert_eq!(auth["kind"], "topic", "{only}");
    assert_eq!(auth["name"], "auth", "{only}");
    assert_eq!(auth["writable"], true, "{only}");
    assert!(auth.get("text").is_none(), "图上的点不带正文：{only}");
    let flush = note("observations/_inbox/flush-20261115-131605.md");
    assert_eq!(flush["origin"], "flush", "{only}");
    assert_eq!(flush["kind"], "observation", "{only}");
    assert!(
        flush["title"].as_str().unwrap().starts_with("审计日志降噪"),
        "flush 摘要没有一级标题，取第一行正文：{only}"
    );

    let edges = result["edges"].as_array().unwrap();
    let has = |kind: &str, source: &str, target: &str| {
        edges.iter().any(|e| {
            e["kind"] == kind
                && e["source"] == json!(id(source))
                && e["target"] == json!(id(target))
        })
    };
    assert!(
        has(
            "link",
            "topics/auth.md",
            "observations/_inbox/refresh-token.md"
        ),
        "{only}"
    );
    assert!(
        has(
            "link",
            "observations/_inbox/refresh-token.md",
            "topics/auth.md"
        ),
        "{only}"
    );
    assert!(
        has(
            "similar",
            "observations/_inbox/flush-20261115-131605.md",
            "topics/audit-a.md"
        ),
        "两篇审计笔记内容相近，应该有一条建议：{only}"
    );
    assert_eq!(
        edges.iter().filter(|e| e["kind"] == "link").count(),
        2,
        "{only}"
    );
    assert_eq!(
        result["unresolved"],
        json!([{ "source": id("topics/auth.md"), "target": "没写的笔记" }]),
        "{only}"
    );
    // 不算相似度：只剩链接。
    let plain = gui
        .call(
            "memory/graph",
            json!({ "scopes": [scope], "similar": false }),
        )
        .await;
    assert!(
        plain["result"]["edges"]
            .as_array()
            .unwrap()
            .iter()
            .all(|e| e["kind"] == "link"),
        "{plain}"
    );
    assert_eq!(plain["result"]["currentScope"], Value::Null, "{plain}");

    // 默认范围：全局 + 当前项目。别的项目列在概况里，但笔记不在图上。
    let current = gui
        .call("memory/graph", json!({ "cwd": dir.display().to_string() }))
        .await;
    let scopes = current["result"]["scopes"].as_array().unwrap();
    let summary = |id: &str| {
        scopes
            .iter()
            .find(|s| s["id"] == id)
            .unwrap_or_else(|| panic!("概况里没有 {id}：{current}"))
    };
    assert_eq!(summary(&scope)["current"], true, "{current}");
    assert_eq!(summary(&scope)["selected"], true, "{current}");
    assert_eq!(summary(&scope)["kind"], "workspace", "{current}");
    assert_eq!(
        (
            summary(&scope)["topics"].clone(),
            summary(&scope)["observations"].clone()
        ),
        (json!(2), json!(2)),
        "{current}"
    );
    assert_eq!(summary("global")["selected"], true, "{current}");
    assert_eq!(summary(&other)["selected"], false, "{current}");
    assert_eq!(summary(&other)["current"], false, "{current}");
    let ids: Vec<&str> = current["result"]["notes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|n| n["id"].as_str().unwrap())
        .collect();
    assert!(ids.contains(&"global/topics/mem-graph-prefs.md"), "{ids:?}");
    assert!(ids.contains(&id("topics/auth.md").as_str()), "{ids:?}");
    assert!(ids.iter().all(|i| !i.starts_with(&other)), "{ids:?}");

    // 全部项目：别的项目那篇引用 auth 的也连上了。
    let all = gui.call("memory/graph", json!({ "scopes": "all" })).await;
    assert!(
        all["result"]["edges"].as_array().unwrap().iter().any(|e| {
            e["kind"] == "link"
                && e["source"] == json!(format!("{other}/topics/elsewhere.md"))
                && e["target"] == json!(id("topics/auth.md"))
        }),
        "{all}"
    );

    // 按内容找：每个词都要有，范围同图。
    let found = gui
        .call(
            "memory/search",
            json!({ "query": "jwt 刷新", "scopes": [scope] }),
        )
        .await;
    assert_eq!(
        found["result"]["hits"],
        json!([{ "id": id("topics/auth.md"), "line": 3, "snippet": "用 JWT，刷新见 [[refresh-token]]，还有 [[没写的笔记]]。" }]),
        "{found}"
    );

    for (params, what) in [
        (json!({ "scopes": "everything" }), "scopes 的值"),
        (json!({ "scopes": [1] }), "scopes 数组的元素"),
        (json!({ "cwd": "relative/dir" }), "相对路径的 cwd"),
    ] {
        let bad = gui.call("memory/graph", params).await;
        assert_eq!(
            bad["error"]["details"]["code"], "invalid_params",
            "{what}：{bad}"
        );
    }
}

/// 记忆页里管理笔记：新建、读（带出链 / 反链）、保存（期间被改过回 `conflict`）、改名
/// （指向它的链接跟着改写）、观察升为主题、建链 / 断链、遗忘。只读的和越界的 id 拒绝。
#[tokio::test]
async fn memory_notes_are_managed_through_the_gateway() {
    let root = harness_root().await;
    let (addr, ticket, _serve) = serve_trusted(&root).await;
    let (mut gui, _) = Rpc::connect_as(addr, &ticket, GUI_ORIGIN).await;
    let _ = gui.call("initialize", json!({})).await;
    let dir = project_dir("mem-notes");
    let scope = memory_scope(&dir);
    let id = |rel: &str| format!("{scope}/{rel}");
    let on_disk = |rel: &str| std::fs::read_to_string(memory_home().join(&scope).join(rel));

    // 这个项目还没有任何记忆：新建第一篇会把目录建好。
    let created = gui
        .call(
            "memory/note/create",
            json!({ "scope": scope, "kind": "observation", "title": "登录 方案", "text": "用 JWT。" }),
        )
        .await;
    let auth = created["result"]["note"]["id"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(auth, id("observations/_inbox/登录-方案.md"), "{created}");
    assert_eq!(
        created["result"]["note"]["text"], "# 登录 方案\n\n用 JWT。\n",
        "{created}"
    );
    let plan = gui
        .call(
            "memory/note/create",
            json!({ "scope": scope, "title": "计划", "text": "依赖 [[登录-方案]] 和 [[还没写]]。" }),
        )
        .await;
    let plan = plan["result"]["note"]["id"].as_str().unwrap().to_string();
    assert_eq!(plan, id("topics/计划.md"));
    assert!(
        on_disk("MEMORY.md").unwrap().contains("计划"),
        "索引要跟着重新生成"
    );

    // 读：全文 + 指纹 + 出链 / 反链。
    let got = gui.call("memory/note/get", json!({ "id": auth })).await;
    let hash = got["result"]["note"]["hash"].as_str().unwrap().to_string();
    assert_eq!(got["result"]["note"]["title"], "登录 方案", "{got}");
    assert_eq!(
        got["result"]["links"]["backlinks"],
        json!([{ "id": plan, "title": "计划", "context": "依赖 [[登录-方案]] 和 [[还没写]]。", "line": 3 }]),
        "{got}"
    );
    let got_plan = gui.call("memory/note/get", json!({ "id": plan })).await;
    assert_eq!(
        got_plan["result"]["links"]["outgoing"][0]["id"],
        json!(auth),
        "{got_plan}"
    );
    assert_eq!(
        got_plan["result"]["links"]["unresolved"],
        json!(["还没写"]),
        "{got_plan}"
    );
    assert_eq!(
        got_plan["result"]["links"]["targets"],
        json!([{ "target": "登录-方案", "id": auth }, { "target": "还没写", "id": null }]),
        "{got_plan}"
    );

    // 保存：带着打开时的指纹；别人先改了就回 conflict，盘上的不动。
    let saved = gui
        .call(
            "memory/note/save",
            json!({ "id": auth, "text": "# 登录 方案\n\n用 JWT，access 15 分钟。", "baseHash": hash }),
        )
        .await;
    assert_eq!(
        saved["result"]["note"]["text"], "# 登录 方案\n\n用 JWT，access 15 分钟。\n",
        "{saved}"
    );
    let stale = gui
        .call(
            "memory/note/save",
            json!({ "id": auth, "text": "覆盖", "baseHash": hash }),
        )
        .await;
    assert_eq!(stale["error"]["details"]["code"], "conflict", "{stale}");
    assert!(on_disk("observations/_inbox/登录-方案.md")
        .unwrap()
        .contains("access 15 分钟"));

    // 改文件名：计划里的链接跟着改写。
    let renamed = gui
        .call(
            "memory/note/rename",
            json!({ "id": auth, "title": "登录与刷新", "name": "auth" }),
        )
        .await;
    let auth = id("observations/_inbox/auth.md");
    assert_eq!(renamed["result"]["note"]["id"], json!(auth), "{renamed}");
    assert_eq!(
        renamed["result"]["oldId"],
        json!(id("observations/_inbox/登录-方案.md")),
        "{renamed}"
    );
    assert_eq!(renamed["result"]["relinked"], json!([plan]), "{renamed}");
    assert_eq!(
        renamed["result"]["note"]["title"], "登录与刷新",
        "{renamed}"
    );
    assert_eq!(
        on_disk("topics/计划.md").unwrap(),
        "# 计划\n\n依赖 [[auth]] 和 [[还没写]]。\n"
    );

    // 观察升为主题：文件名没变，链接不用动。
    let promoted = gui
        .call("memory/note/move", json!({ "id": auth, "kind": "topic" }))
        .await;
    let auth = id("topics/auth.md");
    assert_eq!(promoted["result"]["note"]["id"], json!(auth), "{promoted}");
    assert_eq!(promoted["result"]["note"]["kind"], "topic", "{promoted}");
    assert_eq!(promoted["result"]["relinked"], json!([]), "{promoted}");

    // 建链（写进「相关」一节）/ 重复建不变 / 断链 / 去掉悬空的那条。
    let linked = gui
        .call("memory/link", json!({ "from": auth, "to": plan }))
        .await;
    assert_eq!(linked["result"]["changed"], true, "{linked}");
    assert!(
        linked["result"]["note"]["text"]
            .as_str()
            .unwrap()
            .ends_with("## 相关\n\n- [[计划]]\n"),
        "{linked}"
    );
    let again = gui
        .call("memory/link", json!({ "from": auth, "to": plan }))
        .await;
    assert_eq!(again["result"]["changed"], false, "{again}");
    let unlinked = gui
        .call("memory/unlink", json!({ "from": auth, "to": plan }))
        .await;
    assert_eq!(unlinked["result"]["changed"], true, "{unlinked}");
    assert!(
        !unlinked["result"]["note"]["text"]
            .as_str()
            .unwrap()
            .contains("相关"),
        "{unlinked}"
    );
    let dangling = gui
        .call("memory/unlink", json!({ "from": plan, "target": "还没写" }))
        .await;
    assert_eq!(
        dangling["result"]["note"]["text"], "# 计划\n\n依赖 [[auth]] 和 还没写。\n",
        "{dangling}"
    );

    // 遗忘：指纹对不上不删；对上了挪进归档，再读就没有了。
    let wrong = gui
        .call("memory/note/forget", json!({ "id": plan, "hash": "0000" }))
        .await;
    assert_eq!(wrong["error"]["details"]["code"], "conflict", "{wrong}");
    let hash = dangling["result"]["note"]["hash"].as_str().unwrap();
    let forgotten = gui
        .call("memory/note/forget", json!({ "id": plan, "hash": hash }))
        .await;
    let archived = forgotten["result"]["archivedTo"].as_str().unwrap();
    assert!(
        archived.starts_with(
            &memory_home()
                .join(&scope)
                .join("archive")
                .display()
                .to_string()
        ),
        "{forgotten}"
    );
    assert!(std::path::Path::new(archived).is_file(), "{forgotten}");
    let gone = gui.call("memory/note/get", json!({ "id": plan })).await;
    assert_eq!(gone["error"]["details"]["code"], "not_found", "{gone}");

    // 只读的笔记（嵌套目录）和走出记忆目录的 id。
    write_memory(&format!("{scope}/topics/nested/deep.md"), "# 嵌套\n");
    let read_only = gui
        .call(
            "memory/note/save",
            json!({ "id": id("topics/nested/deep.md"), "text": "x" }),
        )
        .await;
    assert_eq!(
        read_only["error"]["details"]["code"], "read_only",
        "{read_only}"
    );
    for (method, params) in [
        (
            "memory/note/get",
            json!({ "id": format!("{scope}/topics/../../../config.toml") }),
        ),
        ("memory/note/get", json!({ "id": id("MEMORY.md") })),
        (
            "memory/note/save",
            json!({ "id": id("archive/计划.md"), "text": "x" }),
        ),
        (
            "memory/note/create",
            json!({ "scope": "../escape", "title": "x" }),
        ),
        (
            "memory/note/create",
            json!({ "scope": scope, "title": "  " }),
        ),
        ("memory/note/rename", json!({ "id": auth })),
        ("memory/note/move", json!({ "id": auth })),
        ("memory/note/move", json!({ "id": auth, "kind": "archive" })),
        ("memory/note/save", json!({ "id": auth })),
        ("memory/unlink", json!({ "from": auth })),
        (
            "memory/unlink",
            json!({ "from": auth, "to": plan, "target": "x" }),
        ),
        ("memory/link", json!({ "from": auth, "to": auth })),
    ] {
        let bad = gui.call(method, params.clone()).await;
        assert_eq!(
            bad["error"]["details"]["code"], "invalid_params",
            "{method} {params}：{bad}"
        );
    }
    assert!(!memory_home().join("escape").exists());
}

/// 记忆是跨项目的私人内容：配对来的网页读不了图、读不了笔记，更改不了。
#[tokio::test]
async fn paired_pages_cannot_read_or_change_memory() {
    write_memory("global/topics/mem-private.md", "# 私人笔记\n");
    let h = Harness::boot().await;
    let ticket = h.pair_ticket().await;
    let mut page = Rpc::connect(h.addr, &ticket).await;
    let _ = page.call("initialize", json!({})).await;
    for (method, params) in [
        ("memory/graph", json!({ "scopes": "all" })),
        ("memory/search", json!({ "query": "私人" })),
        (
            "memory/note/get",
            json!({ "id": "global/topics/mem-private.md" }),
        ),
        (
            "memory/note/save",
            json!({ "id": "global/topics/mem-private.md", "text": "改掉" }),
        ),
        (
            "memory/note/create",
            json!({ "scope": "global", "title": "网页写的" }),
        ),
        (
            "memory/note/forget",
            json!({ "id": "global/topics/mem-private.md", "hash": "x" }),
        ),
    ] {
        let denied = page.call(method, params).await;
        assert_eq!(
            denied["error"]["details"]["code"], "forbidden",
            "{method}：{denied}"
        );
    }
    assert_eq!(
        std::fs::read_to_string(memory_home().join("global/topics/mem-private.md")).unwrap(),
        "# 私人笔记\n"
    );
}

/// `threadId` 代替 `cwd`：「当前项目」取那一页的工作目录（GUI 在会话里打开记忆页时这么传）。
#[tokio::test]
async fn memory_graph_takes_the_current_project_from_a_thread() {
    let root = harness_root().await;
    root.plugin(agent_presets(), ())
        .unwrap()
        .wait()
        .await
        .unwrap();
    root.plugin(
        dock_spine::tabs(),
        dock_spine::TabsConfig::headless(test_page_mount()),
    )
    .unwrap()
    .wait()
    .await
    .unwrap();
    let (addr, ticket, _serve) = serve_trusted(&root).await;
    let (mut gui, _) = Rpc::connect_as(addr, &ticket, GUI_ORIGIN).await;
    let _ = gui.call("initialize", json!({})).await;
    let dir = project_dir("mem-thread");
    let scope = memory_scope(&dir);
    write_memory(
        &format!("{scope}/topics/thread-note.md"),
        "# 这一页的项目\n",
    );
    let started = gui
        .call("thread/start", json!({ "cwd": dir.display().to_string() }))
        .await;
    let id = started["result"]["thread"]["id"]
        .as_str()
        .unwrap_or_else(|| panic!("{started}"))
        .to_string();

    let graph = gui.call("memory/graph", json!({ "threadId": id })).await;
    assert_eq!(graph["result"]["currentScope"], scope, "{graph}");
    let ids: Vec<&str> = graph["result"]["notes"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|n| n["id"].as_str())
        .collect();
    assert!(
        ids.contains(&format!("{scope}/topics/thread-note.md").as_str()),
        "{graph}"
    );
    let missing = gui
        .call("memory/graph", json!({ "threadId": "no-such-thread" }))
        .await;
    assert!(missing["error"].is_object(), "{missing}");
}

/// agent（或外部编辑器）直接改了记忆文件：看过图的受信连接收到 `memory/changed`，
/// 界面据此重拉。没人看图之前不监听。
#[tokio::test]
async fn memory_changes_on_disk_are_pushed_to_the_gui() {
    let root = harness_root().await;
    let (addr, ticket, _serve) = serve_trusted(&root).await;
    let (mut gui, _) = Rpc::connect_as(addr, &ticket, GUI_ORIGIN).await;
    let _ = gui.call("initialize", json!({})).await;
    let scope = memory_scope(&project_dir("mem-push"));
    write_memory(&format!("{scope}/topics/before.md"), "# 之前就有\n");

    let graph = gui.call("memory/graph", json!({ "scopes": [scope] })).await;
    assert_eq!(
        graph["result"]["notes"].as_array().unwrap().len(),
        1,
        "{graph}"
    );
    // 像 agent 的 write_file 那样直接落盘。
    write_memory(
        &format!("{scope}/observations/_inbox/fresh.md"),
        "# 刚写的观察\n",
    );
    let pushed = gui
        .wait_notification("memory/changed", Duration::from_secs(15))
        .await;
    assert!(pushed["params"].is_object(), "{pushed}");
    let after = gui.call("memory/graph", json!({ "scopes": [scope] })).await;
    assert_eq!(
        after["result"]["notes"].as_array().unwrap().len(),
        2,
        "{after}"
    );
}

/// 插件卡片：项目插件在回合结束时（`agent/turn-end`）往这一轮下面挂一张卡。推
/// `turn/cards/updated`（`turnId` 同 `turn/start` 回的），`turn/cards/list` 列得到，
/// `turn/cards/action` 在这一页上跑插件的回调、回一句提示。
#[tokio::test]
async fn turn_cards_from_a_project_plugin_list_push_and_act() {
    let root = harness_root().await;
    root.plugin(agent_presets(), ())
        .unwrap()
        .wait()
        .await
        .unwrap();
    root.plugin(
        dock_spine::tabs(),
        dock_spine::TabsConfig::headless(test_page_mount()),
    )
    .unwrap()
    .wait()
    .await
    .unwrap();
    // 插件运行器已经在（测试树装策略时挂的，`install_policies`）。
    root.plugin(dock_spine::turn_cards(), ())
        .unwrap()
        .wait()
        .await
        .unwrap();
    let (addr, ticket, _serve) = serve_trusted(&root).await;
    let (mut gui, _) = Rpc::connect_as(addr, &ticket, GUI_ORIGIN).await;
    let init = gui.call("initialize", json!({})).await;
    assert_eq!(init["result"]["capabilities"]["turnCards"], true, "{init}");

    let project = project_dir("turn-cards");
    let plugin = project.join(".dock").join("plugins").join("carder");
    std::fs::create_dir_all(&plugin).unwrap();
    std::fs::write(
        plugin.join("source.rhai"),
        r#"#{ inject: [], apply: |host| {
            host.on("agent/turn-end", |e| {
                if e.main {
                    host.card(#{ id: "done", title: "本轮结束", text: e.text, tone: "success",
                        actions: [#{ id: "ok", label: "好" }],
                        on_action: |a| { "收到 " + a } });
                }
                ()
            });
        } }"#,
    )
    .unwrap();
    let started = gui
        .call(
            "thread/start",
            json!({ "cwd": project.display().to_string() }),
        )
        .await;
    let id = started["result"]["thread"]["id"]
        .as_str()
        .unwrap_or_else(|| panic!("{started}"))
        .to_string();
    let _ = gui
        .call("thread/subscribe", json!({ "threadId": id }))
        .await;
    approve_project_plugin(&mut gui, &id).await;
    // 开页时在后台装插件：等它跑起来。
    for _ in 0..50 {
        let listed = gui.call("plugin/list", json!({})).await;
        let running = listed["result"]["disk"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p["id"] == "carder" && p["running"] == true);
        if running {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    let turn = gui
        .call("turn/start", json!({ "threadId": id, "message": "hello" }))
        .await;
    let turn_id = turn["result"]["turnId"]
        .as_str()
        .unwrap_or_else(|| panic!("{turn}"))
        .to_string();
    // 等这一轮的收尾：开页时那条「要不要加载项目插件」的确认在空闲页上自己占了一轮。
    let notes = notes_until(&mut gui, Duration::from_secs(10), |n| {
        n["method"] == "turn/completed" && n["params"]["turnId"] == turn_id.as_str()
    })
    .await;
    let pushed = notes
        .iter()
        .rfind(|n| n["method"] == "turn/cards/updated")
        .unwrap_or_else(|| panic!("发了卡要推：{notes:#?}"));
    assert_eq!(pushed["params"]["turnId"], turn_id.as_str());
    let card = &pushed["params"]["cards"][0];
    assert_eq!(card["title"], "本轮结束", "{card}");
    assert_eq!(card["plugin"], "carder");
    assert_eq!(card["tone"], "success");
    assert_eq!(card["live"], true);

    let listed = gui.call("turn/cards/list", json!({ "threadId": id })).await;
    assert_eq!(
        listed["result"]["turns"][0]["turnId"],
        turn_id.as_str(),
        "{listed}"
    );
    let card_id = listed["result"]["turns"][0]["cards"][0]["id"]
        .as_str()
        .unwrap()
        .to_string();
    let acted = gui
        .call(
            "turn/cards/action",
            json!({ "threadId": id, "cardId": card_id, "action": "ok" }),
        )
        .await;
    assert_eq!(acted["result"]["toast"], "收到 ok", "{acted}");
    let bad = gui
        .call(
            "turn/cards/action",
            json!({ "threadId": id, "cardId": card_id, "action": "nope" }),
        )
        .await;
    assert!(bad["error"].is_object(), "{bad}");
}

/// 后台任务（`job/*`）：在一页里起的后台 bash 推成那个线程上的 `job/updated`，`job/list`
/// 列得到、`job/output` 读得到，`job/kill` 停下后再推一条 `killed`；别的线程查不到、停不了。
#[tokio::test]
async fn background_jobs_project_onto_the_thread_that_started_them() {
    let root = harness_root_tools(Some(Arc::new(EchoLastUser)), true).await;
    root.plugin(dock_spine::jobs(), ())
        .unwrap()
        .wait()
        .await
        .unwrap();
    root.plugin(
        dock_spine::tabs(),
        dock_spine::TabsConfig::headless(test_page_mount()),
    )
    .unwrap()
    .wait()
    .await
    .unwrap();
    let h = Harness::boot_on(root).await;
    let ticket = h.pair_ticket().await;
    let mut rpc = Rpc::connect(h.addr, &ticket).await;
    let init = rpc.call("initialize", json!({})).await;
    assert_eq!(init["result"]["capabilities"]["jobs"], true, "{init}");
    let dir = project_dir("job-page");
    let started = rpc
        .call("thread/start", json!({ "cwd": dir.display().to_string() }))
        .await;
    let id = started["result"]["thread"]["id"]
        .as_str()
        .unwrap_or_else(|| panic!("{started}"))
        .to_string();
    let _ = rpc
        .call("thread/subscribe", json!({ "threadId": id }))
        .await;
    let page = h
        .ctx
        .require::<dock_spine::Tabs>(dock_spine::TABS)
        .unwrap()
        .contexts()
        .into_iter()
        .find(|c| {
            c.get::<Sessions>(SESSIONS)
                .is_some_and(|s| s.identity() != "main")
        })
        .expect("thread/start 开出的那一页");
    // `sleep` 不是只读命令：这一页设成自动批准，别让权限门等人。
    let approved = rpc
        .call(
            "thread/approval/set",
            json!({ "threadId": id, "mode": "auto" }),
        )
        .await;
    assert!(approved.get("error").is_none(), "{approved}");

    let tools = h.ctx.require::<Tools>(TOOLS).unwrap();
    let launched = tools
        .execute_on(
            &page,
            ToolCall {
                id: "call-bg".into(),
                name: "bash".into(),
                arguments: json!({
                    "command": "echo job-started; sleep 30",
                    "description": "等半分钟",
                    "is_background": true
                })
                .to_string(),
            },
        )
        .await;
    assert!(launched.content.contains("job-"), "{}", launched.content);

    let notes = notes_until(&mut rpc, Duration::from_secs(10), |n| {
        n["method"] == "job/updated"
    })
    .await;
    let pushed = &notes.last().unwrap()["params"];
    assert_eq!(pushed["threadId"], id.as_str(), "推给起它的那个线程");
    let job = &pushed["job"];
    assert_eq!(job["status"], "running", "{job}");
    assert_eq!(job["kind"], "bash");
    assert_eq!(job["description"], "等半分钟");
    assert!(job["agentId"].is_null(), "主会话自己起的：{job}");
    let job_id = job["jobId"].as_str().unwrap().to_string();

    let listed = rpc.call("job/list", json!({ "threadId": id })).await;
    let jobs = listed["result"]["jobs"].as_array().unwrap();
    assert_eq!(jobs.len(), 1, "{listed}");
    assert_eq!(jobs[0]["jobId"], job_id.as_str());
    let other = rpc.call("job/list", json!({ "threadId": "live" })).await;
    assert_eq!(
        other["result"]["jobs"],
        json!([]),
        "第 1 页不该看到别的线程的任务"
    );
    let foreign = rpc
        .call("job/kill", json!({ "threadId": "live", "jobId": job_id }))
        .await;
    assert_eq!(
        foreign["error"]["details"]["code"], "not_found",
        "{foreign}"
    );

    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let out = rpc
            .call("job/output", json!({ "threadId": id, "jobId": job_id }))
            .await;
        if out["result"]["output"]
            .as_str()
            .is_some_and(|o| o.contains("job-started"))
        {
            assert_eq!(out["result"]["truncated"], false, "{out}");
            break;
        }
        assert!(tokio::time::Instant::now() < deadline, "读不到输出：{out}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    let stopped = rpc
        .call("job/kill", json!({ "threadId": id, "jobId": job_id }))
        .await;
    assert_eq!(stopped["result"]["stopped"], true, "{stopped}");
    let notes = notes_until(&mut rpc, Duration::from_secs(10), |n| {
        n["method"] == "job/updated" && n["params"]["job"]["status"] == "killed"
    })
    .await;
    let ended = &notes.last().unwrap()["params"]["job"];
    assert!(ended["endedAt"].as_u64().unwrap() >= ended["startedAt"].as_u64().unwrap());
    let again = rpc
        .call("job/kill", json!({ "threadId": id, "jobId": job_id }))
        .await;
    assert_eq!(
        again["result"]["stopped"], false,
        "已经结束的不再停：{again}"
    );
}

/// 子代理起的后台任务归派它的那一页；那一页换了会话、子代理跟着旧会话脱离后，它起的
/// 任务不再列给这一页（`job/list`），也就不会出现在新会话的任务条里。
#[tokio::test]
async fn a_detached_childs_jobs_leave_the_page() {
    let root = harness_root_tools(Some(Arc::new(EchoLastUser)), true).await;
    root.plugin(agent_presets(), ())
        .unwrap()
        .wait()
        .await
        .unwrap();
    root.plugin(tool_task(), TaskConfig::default())
        .unwrap()
        .wait()
        .await
        .unwrap();
    root.plugin(dock_spine::jobs(), ())
        .unwrap()
        .wait()
        .await
        .unwrap();
    root.plugin(
        dock_spine::tabs(),
        dock_spine::TabsConfig::headless(test_page_mount()),
    )
    .unwrap()
    .wait()
    .await
    .unwrap();
    let h = Harness::boot_on(root).await;
    let ticket = h.pair_ticket().await;
    let mut rpc = Rpc::connect(h.addr, &ticket).await;
    let _ = rpc.call("initialize", json!({})).await;
    let dir = project_dir("detached-job");
    let started = rpc
        .call("thread/start", json!({ "cwd": dir.display().to_string() }))
        .await;
    let id = started["result"]["thread"]["id"]
        .as_str()
        .unwrap_or_else(|| panic!("{started}"))
        .to_string();
    let page = h
        .ctx
        .require::<dock_spine::Tabs>(dock_spine::TABS)
        .unwrap()
        .contexts()
        .into_iter()
        .find(|c| {
            c.get::<Sessions>(SESSIONS)
                .is_some_and(|s| s.identity() != "main")
        })
        .expect("thread/start 开出的那一页");
    // `sleep` 不是只读命令：这一页设成自动批准，别让权限门等人。
    let approved = rpc
        .call(
            "thread/approval/set",
            json!({ "threadId": id, "mode": "auto" }),
        )
        .await;
    assert!(approved.get("error").is_none(), "{approved}");

    // 这一页派一个子代理，等它跑完第一轮停下。
    let tools = h.ctx.require::<Tools>(TOOLS).unwrap();
    let spawned = tools
        .execute_on(
            &page,
            ToolCall {
                id: "call-task".into(),
                name: "task".into(),
                arguments: json!({
                    "prompt": "看一眼",
                    "description": "派个孩子",
                    "subagent_type": "general-purpose",
                    "run_in_background": true
                })
                .to_string(),
            },
        )
        .await;
    let child_id = spawned
        .content
        .lines()
        .find_map(|l| l.trim().strip_prefix("agent_id:"))
        .map(|s| s.trim().to_string())
        .unwrap_or_else(|| panic!("{}", spawned.content));
    let sub = h
        .ctx
        .require::<dock_spine::Subagents>(dock_spine::SUBAGENTS)
        .unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while sub.snapshot(&child_id).is_none_or(|s| s.running()) {
        assert!(tokio::time::Instant::now() < deadline, "子代理没停下");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    // 以这个子代理的身份起一条后台命令：任务归它，列在派它的这一页上。
    let child = page.isolate(SESSIONS);
    child
        .provide(
            SESSIONS,
            Sessions::isolated_as(child.clone(), child_id.clone()),
        )
        .unwrap();
    let launched = tools
        .execute_on(
            &child,
            ToolCall {
                id: "call-bg".into(),
                name: "bash".into(),
                arguments: json!({ "command": "sleep 30", "is_background": true }).to_string(),
            },
        )
        .await;
    let job_id = launched
        .content
        .split_whitespace()
        .find(|w| w.starts_with("job-"))
        .map(|w| {
            w.trim_matches(|c: char| !c.is_ascii_alphanumeric() && c != '-')
                .to_string()
        })
        .unwrap_or_else(|| panic!("{}", launched.content));
    let listed = rpc.call("job/list", json!({ "threadId": id })).await;
    let jobs = listed["result"]["jobs"].as_array().unwrap();
    assert!(
        jobs.iter()
            .any(|j| j["jobId"] == job_id.as_str() && j["agentId"] == child_id.as_str()),
        "子代理起的任务该列在派它的那一页：{listed}"
    );

    // 这一页换会话：子代理跟着旧会话脱离，它起的任务也不再归这一页。
    page.require::<Sessions>(SESSIONS).unwrap().clear();
    assert!(sub.is_detached(&child_id), "换会话后子代理应已脱离");
    let listed = rpc.call("job/list", json!({ "threadId": id })).await;
    assert!(
        !listed["result"]["jobs"]
            .as_array()
            .unwrap()
            .iter()
            .any(|j| j["jobId"] == job_id.as_str()),
        "脱离的子代理起的任务还列在这一页：{listed}"
    );
    // 孩子已经停了，它起的任务也一并停掉：不然只会在后台跑、界面上看不见也停不掉。
    let jobs = h.ctx.require::<dock_spine::Jobs>(dock_spine::JOBS).unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while !jobs.info(&job_id).is_some_and(|j| j.done) {
        assert!(
            tokio::time::Instant::now() < deadline,
            "脱离的子代理起的任务没被停掉"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(
        jobs.info(&job_id).unwrap().end,
        Some(dock_spine::JobEnd::Killed)
    );
}

/// 后台任务跟着会话走：一页里起的后台任务只列给显示着它那段会话的页。这一页换了会话就
/// 不再列（不串进新会话的任务条），恢复回那段会话又列出来。
#[tokio::test]
async fn a_pages_jobs_follow_its_session() {
    let root = harness_root_tools(Some(Arc::new(EchoLastUser)), true).await;
    root.plugin(dock_spine::jobs(), ())
        .unwrap()
        .wait()
        .await
        .unwrap();
    root.plugin(
        dock_spine::tabs(),
        dock_spine::TabsConfig::headless(test_page_mount()),
    )
    .unwrap()
    .wait()
    .await
    .unwrap();
    let h = Harness::boot_on(root).await;
    let ticket = h.pair_ticket().await;
    let mut rpc = Rpc::connect(h.addr, &ticket).await;
    let _ = rpc.call("initialize", json!({})).await;
    let dir = project_dir("job-session");
    let started = rpc
        .call("thread/start", json!({ "cwd": dir.display().to_string() }))
        .await;
    let id = started["result"]["thread"]["id"]
        .as_str()
        .unwrap_or_else(|| panic!("{started}"))
        .to_string();
    let page = h
        .ctx
        .require::<dock_spine::Tabs>(dock_spine::TABS)
        .unwrap()
        .contexts()
        .into_iter()
        .find(|c| {
            c.get::<Sessions>(SESSIONS)
                .is_some_and(|s| s.identity() != "main")
        })
        .expect("thread/start 开出的那一页");
    let approved = rpc
        .call(
            "thread/approval/set",
            json!({ "threadId": id, "mode": "auto" }),
        )
        .await;
    assert!(approved.get("error").is_none(), "{approved}");
    let sessions = page.require::<Sessions>(SESSIONS).unwrap();
    sessions.append(LogEvent::User("会话 A".into()));
    let session_a = sessions.live_session_id();
    assert!(!session_a.is_empty(), "thread/start 开的页落盘，有会话 id");

    let tools = h.ctx.require::<Tools>(TOOLS).unwrap();
    let launched = tools
        .execute_on(
            &page,
            ToolCall {
                id: "call-bg".into(),
                name: "bash".into(),
                arguments: json!({ "command": "sleep 30", "is_background": true }).to_string(),
            },
        )
        .await;
    let job_id = launched
        .content
        .lines()
        .find_map(|l| l.strip_prefix("job_id: "))
        .map(|s| s.trim().to_string())
        .unwrap_or_else(|| panic!("{}", launched.content));
    let listed = |v: &Value| {
        v["result"]["jobs"]
            .as_array()
            .unwrap_or_else(|| panic!("job/list 没回列表：{v}"))
            .iter()
            .any(|j| j["jobId"] == job_id.as_str())
    };
    // 线程就是会话：每个阶段都按这一页当时的会话 id 查。
    let before = rpc.call("job/list", json!({ "threadId": session_a })).await;
    assert!(listed(&before), "会话 A 里起的任务列在这一页：{before}");

    // 换到新会话 B：这一页现在是线程 B，A 的任务不该列在它上面。
    sessions.archive_current();
    sessions.clear();
    sessions.append(LogEvent::User("会话 B".into()));
    let session_b = sessions.live_session_id();
    assert_ne!(session_b, session_a);
    let other = rpc.call("job/list", json!({ "threadId": session_b })).await;
    assert!(
        !listed(&other),
        "会话 A 的任务串进了新会话的任务条：{other}"
    );

    // 恢复回会话 A：这一页又是线程 A，任务又列出来。
    assert!(sessions.restore(&session_a), "会话 A 恢复得回来");
    let back = rpc.call("job/list", json!({ "threadId": session_a })).await;
    assert!(listed(&back), "回到会话 A 该看见它的任务：{back}");
    h.ctx
        .require::<dock_spine::Jobs>(dock_spine::JOBS)
        .unwrap()
        .kill(&job_id)
        .await;
}

/// 会话关着（页被 `thread/close` 关掉）的时候它的后台任务跑完了：通知替它收着。之后
/// `thread/open` 重开这段会话，要能开得出来，收着的通知也要送进新开的那一页。
#[tokio::test]
async fn reopening_a_session_whose_job_finished_while_closed() {
    let root = harness_root_tools(Some(Arc::new(EchoLastUser)), true).await;
    root.plugin(dock_spine::jobs(), ())
        .unwrap()
        .wait()
        .await
        .unwrap();
    root.plugin(tool_task(), TaskConfig::default())
        .unwrap()
        .wait()
        .await
        .unwrap();
    root.plugin(dock_spine::job_notify(), ())
        .unwrap()
        .wait()
        .await
        .unwrap();
    root.plugin(
        dock_spine::tabs(),
        dock_spine::TabsConfig::headless(test_page_mount()),
    )
    .unwrap()
    .wait()
    .await
    .unwrap();
    let h = Harness::boot_on(root).await;
    let ticket = h.pair_ticket().await;
    let mut rpc = Rpc::connect(h.addr, &ticket).await;
    let _ = rpc.call("initialize", json!({})).await;
    let dir = project_dir("job-reopen");
    let started = rpc
        .call("thread/start", json!({ "cwd": dir.display().to_string() }))
        .await;
    let id = started["result"]["thread"]["id"]
        .as_str()
        .unwrap_or_else(|| panic!("{started}"))
        .to_string();
    let page = h
        .ctx
        .require::<dock_spine::Tabs>(dock_spine::TABS)
        .unwrap()
        .contexts()
        .into_iter()
        .find(|c| {
            c.get::<Sessions>(SESSIONS)
                .is_some_and(|s| s.identity() != "main")
        })
        .expect("thread/start 开出的那一页");
    let approved = rpc
        .call(
            "thread/approval/set",
            json!({ "threadId": id, "mode": "auto" }),
        )
        .await;
    assert!(approved.get("error").is_none(), "{approved}");
    let sessions = page.require::<Sessions>(SESSIONS).unwrap();
    sessions.append(LogEvent::User("会话 A".into()));
    let session_a = sessions.live_session_id();
    assert_eq!(session_a, id, "线程 id 就是会话 id");

    let tools = h.ctx.require::<Tools>(TOOLS).unwrap();
    let launched = tools
        .execute_on(
            &page,
            ToolCall {
                id: "call-bg".into(),
                name: "bash".into(),
                arguments:
                    json!({ "command": "sleep 1.5; echo done-while-closed", "is_background": true })
                        .to_string(),
            },
        )
        .await;
    let job_id = launched
        .content
        .lines()
        .find_map(|l| l.strip_prefix("job_id: "))
        .map(|s| s.trim().to_string())
        .unwrap_or_else(|| panic!("{}", launched.content));
    drop(sessions);
    drop(page);

    let jobs = h.ctx.require::<dock_spine::Jobs>(dock_spine::JOBS).unwrap();
    let closed = rpc.call("thread/close", json!({ "threadId": id })).await;
    assert_eq!(closed["result"]["ok"], true, "{closed}");
    assert!(
        !jobs.info(&job_id).is_some_and(|j| j.done),
        "关页时任务该还在跑"
    );
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while !jobs.info(&job_id).is_some_and(|j| j.done) {
        assert!(tokio::time::Instant::now() < deadline, "任务没跑完");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    // 过了跑完通知的攒批窗口：这时它已经被收着了。
    tokio::time::sleep(Duration::from_millis(1500)).await;

    let reopened = tokio::time::timeout(
        Duration::from_secs(10),
        rpc.call("thread/open", json!({ "threadId": id })),
    )
    .await
    .expect("重开收着通知的会话挂住了");
    assert_eq!(reopened["result"]["thread"]["id"], json!(id), "{reopened}");
    let page = h
        .ctx
        .require::<dock_spine::Tabs>(dock_spine::TABS)
        .unwrap()
        .contexts()
        .into_iter()
        .find(|c| {
            c.get::<Sessions>(SESSIONS)
                .is_some_and(|s| s.live_session_id() == id)
        })
        .expect("重开的那一页");
    let sessions = page.require::<Sessions>(SESSIONS).unwrap();
    let delivered = || {
        sessions.events().iter().any(|e| {
            matches!(e, LogEvent::SystemReminder(t) if t.contains(&job_id) && t.contains("done-while-closed"))
        })
    };
    assert!(!delivered(), "收着的通知不叫醒：重开时不该自己开一轮");
    // 下一次采样带上它。
    let turn = rpc
        .call("turn/start", json!({ "threadId": id, "message": "接着来" }))
        .await;
    assert!(turn.get("error").is_none(), "{turn}");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while !delivered() {
        assert!(
            tokio::time::Instant::now() < deadline,
            "重开后的下一轮没带上关着时跑完的任务通知：{:?}",
            sessions.events()
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// 日常聊天：`thread/start { chat: true }` 不给 `cwd`，网关在 `$DOCK_HOME/chats/` 下新建
/// 一个空目录开页，摘要带 `chat: true`（`thread/list` 里也带）；预设不对时报错、不留空目录。
/// 预设和目录绑定：日常聊天一律 Master，项目里不能点名 Master。
#[tokio::test]
async fn thread_start_chat_opens_a_fresh_dir_under_dock_home() {
    let h = Harness::boot_with_pages().await;
    let ticket = h.pair_ticket().await;
    let mut rpc = Rpc::connect(h.addr, &ticket).await;
    let init = rpc.call("initialize", json!({})).await;
    assert_eq!(init["result"]["capabilities"]["chatThreads"], true);

    let root = dock_base::config::dock_home().join("chats");
    let count = || std::fs::read_dir(&root).map(|d| d.count()).unwrap_or(0);
    let before = count();
    let bad = rpc
        .call(
            "thread/start",
            json!({ "chat": true, "presetId": "no-such-preset" }),
        )
        .await;
    assert!(bad.get("error").is_some(), "{bad}");
    assert_eq!(count(), before, "预设不对不该建目录");

    let both = rpc
        .call("thread/start", json!({ "chat": true, "cwd": "/tmp" }))
        .await;
    assert!(both.get("error").is_some(), "{both}");

    let started = rpc
        .call("thread/start", json!({ "chat": true, "presetId": "code" }))
        .await;
    assert!(started.get("error").is_none(), "{started}");
    let thread = &started["result"]["thread"];
    assert_eq!(thread["chat"], true, "{thread}");
    // Master 和目录绑定：日常聊天一律 Master，老客户端点名了别的也照 Master 开。
    assert_eq!(thread["presetId"], "master", "{thread}");
    let cwd = std::path::PathBuf::from(thread["cwd"].as_str().unwrap());
    assert!(cwd.is_dir(), "{}", cwd.display());
    assert_eq!(cwd.parent().unwrap(), root.canonicalize().unwrap());
    assert_eq!(count(), before + 1);

    // 两次开的不是同一个目录。
    let again = rpc.call("thread/start", json!({ "chat": true })).await;
    assert_ne!(again["result"]["thread"]["cwd"], thread["cwd"], "{again}");
    assert_eq!(
        again["result"]["thread"]["presetId"], "master",
        "没点名也是 Master：{again}"
    );

    let listed = rpc.call("thread/list", json!({ "scope": "all" })).await;
    let item = listed["result"]["threads"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["id"] == thread["id"])
        .cloned()
        .unwrap_or_else(|| panic!("新会话不在列表里：{listed}"));
    assert_eq!(item["chat"], true, "{item}");

    // 选了项目的照旧，不带 `chat`。
    let dir = project_dir("not-chat");
    let project = rpc
        .call("thread/start", json!({ "cwd": dir.display().to_string() }))
        .await;
    assert!(
        project["result"]["thread"].get("chat").is_none(),
        "{project}"
    );
    // 项目里点名 Master：报错（Master 只用在不绑项目的会话里）。
    let master_in_project = rpc
        .call(
            "thread/start",
            json!({ "cwd": dir.display().to_string(), "presetId": "master" }),
        )
        .await;
    assert!(
        master_in_project.get("error").is_some(),
        "{master_in_project}"
    );
}

/// 日常聊天关掉 / 删掉时收掉它的空目录：GUI 每次打开新对话页都预开一个会话，没说话就关，
/// 以前 `chats/` 下每次留一个空目录（一天能攒一百多个）。没落盘的关掉就删；落了盘的关掉
/// 留着（再打开要进这个目录），删掉才收；里面有东西（agent 写的文件）一律不动。
#[tokio::test]
async fn closing_or_deleting_a_chat_removes_its_empty_dir() {
    let h = Harness::boot_with_pages().await;
    let ticket = h.pair_ticket().await;
    let mut rpc = Rpc::connect(h.addr, &ticket).await;
    let _ = rpc.call("initialize", json!({})).await;
    async fn start(rpc: &mut Rpc) -> (String, std::path::PathBuf) {
        let started = rpc.call("thread/start", json!({ "chat": true })).await;
        let thread = &started["result"]["thread"];
        (
            thread["id"].as_str().unwrap().to_string(),
            std::path::PathBuf::from(thread["cwd"].as_str().unwrap()),
        )
    }

    // 没说话就关：目录收掉。
    let (id, dir) = start(&mut rpc).await;
    assert!(dir.is_dir());
    let closed = rpc.call("thread/close", json!({ "threadId": id })).await;
    assert_eq!(closed["result"]["ok"], true, "{closed}");
    assert!(
        !dir.exists(),
        "空的日常聊天关掉后目录还在：{}",
        dir.display()
    );

    // 没说话但目录里有东西：不动。
    let (id, dir) = start(&mut rpc).await;
    std::fs::write(dir.join("notes.md"), "agent 写的").unwrap();
    let _ = rpc.call("thread/close", json!({ "threadId": id })).await;
    assert!(dir.join("notes.md").is_file(), "有文件的目录不该删");

    // 说过话（落了盘）：关掉留着目录，删掉才收。
    let (id, dir) = start(&mut rpc).await;
    let _ = rpc
        .call("thread/subscribe", json!({ "threadId": id }))
        .await;
    let _ = rpc
        .call("turn/start", json!({ "threadId": id, "message": "你好" }))
        .await;
    rpc.wait_notification("turn/completed", Duration::from_secs(5))
        .await;
    let _ = rpc.call("thread/close", json!({ "threadId": id })).await;
    assert!(dir.is_dir(), "落了盘的会话关掉后还要能再打开，目录不能删");
    let deleted = rpc.call("thread/delete", json!({ "threadId": id })).await;
    assert_eq!(deleted["result"]["ok"], true, "{deleted}");
    assert!(!dir.exists(), "删掉的日常聊天目录还在：{}", dir.display());
}

/// 没人要的空页由网关兜底关掉（根因：客户端预开的新对话页只有它自己认领，重载、关窗、崩溃、
/// 切网关时关错了台都会让它一直开着，列表里冒出一排「新对话」）。`thread/start` 开的页，
/// 一句没说、又没有连接订阅它超过宽限，就关掉，日常聊天的空目录一起收；有人订阅着、
/// 或者说过话的都不动；订阅的连接断了，同样算没人要。
#[tokio::test]
async fn unclaimed_empty_threads_are_closed_by_the_gateway() {
    let _env = dock_base::test_env::scoped().set("DOCK_GATEWAY_DRAFT_GRACE_MS", "50");
    let h = Harness::boot_with_pages().await;
    let ticket = h.pair_ticket().await;
    let mut rpc = Rpc::connect(h.addr, &ticket).await;
    let _ = rpc.call("initialize", json!({})).await;
    async fn chat(rpc: &mut Rpc) -> (String, std::path::PathBuf) {
        let started = rpc.call("thread/start", json!({ "chat": true })).await;
        let thread = &started["result"]["thread"];
        (
            thread["id"].as_str().unwrap().to_string(),
            std::path::PathBuf::from(thread["cwd"].as_str().unwrap()),
        )
    }
    async fn open_ids(rpc: &mut Rpc) -> Vec<String> {
        let listed = rpc.call("thread/list", json!({ "scope": "all" })).await;
        listed["result"]["threads"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|t| t["open"] == true)
            .map(|t| t["id"].as_str().unwrap().to_string())
            .collect()
    }

    // A：开了没订阅、没说话（客户端重载 / 崩溃丢下的那种）。
    let (a, a_dir) = chat(&mut rpc).await;
    // B：另一条连接订阅着（还开着新对话页的客户端）。
    let mut watcher = Rpc::connect(h.addr, &h.pair_ticket().await).await;
    let _ = watcher.call("initialize", json!({})).await;
    let (b, _) = chat(&mut watcher).await;
    let _ = watcher
        .call("thread/subscribe", json!({ "threadId": b }))
        .await;
    // C：说过话。
    let (c, _) = chat(&mut rpc).await;
    let _ = rpc.call("thread/subscribe", json!({ "threadId": c })).await;
    let _ = rpc
        .call("turn/start", json!({ "threadId": c, "message": "你好" }))
        .await;
    rpc.wait_notification("turn/completed", Duration::from_secs(5))
        .await;
    let _ = rpc
        .call("thread/unsubscribe", json!({ "threadId": c }))
        .await;

    // 宽限 50ms、每 50ms 扫一次：最多等 2 秒看 A 被收掉。
    let mut open = open_ids(&mut rpc).await;
    for _ in 0..40 {
        if !open.contains(&a) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
        open = open_ids(&mut rpc).await;
    }
    assert!(!open.contains(&a), "没人要的空页还开着：{open:?}");
    assert!(!a_dir.exists(), "它的空目录还在：{}", a_dir.display());
    assert!(open.contains(&b), "有人订阅着的不该关：{open:?}");
    assert!(open.contains(&c), "说过话的不该关：{open:?}");

    // B 的连接断了：同样算没人要。
    drop(watcher);
    for _ in 0..40 {
        if !open.contains(&b) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
        open = open_ids(&mut rpc).await;
    }
    assert!(!open.contains(&b), "订阅它的连接断了还开着：{open:?}");
    assert!(open.contains(&c), "说过话的不该关：{open:?}");
}

/// `preset/preview`：开一个新会话时模型第一次采样收到的完整请求——系统提示（人设、
/// 预设声明的协作段）、第 0 步提醒 + 用户这句话、工具表——照真实一轮拼出来，不发。
/// 子代理按派活时的样子拼（组员看自己的组、「做完要回报」那句）；草稿不写盘；临时页
/// 不落会话、不进线程列表。只给受信连接。
#[tokio::test]
async fn preset_preview_builds_the_first_request_without_leaving_a_session() {
    let _presets = presets_disk().await;
    let root = harness_root().await;
    root.plugin(agent_presets(), ())
        .unwrap()
        .wait()
        .await
        .unwrap();
    root.plugin(
        dock_spine::tabs(),
        dock_spine::TabsConfig::headless(test_page_mount()),
    )
    .unwrap()
    .wait()
    .await
    .unwrap();
    let (addr, ticket, _serve) = serve_trusted(&root).await;
    let (mut gui, _) = Rpc::connect_as(addr, &ticket, GUI_ORIGIN).await;
    let _ = gui.call("initialize", json!({})).await;

    let made = gui
        .call(
            "preset/create",
            json!({ "preset": {
                "name": "协作预览",
                "persona": "你是调度员，只派活。",
                "agents": [
                    { "id": "观", "name": "观", "persona": "你汇总。", "tools": ["send_message"] },
                    { "id": "甲", "name": "甲", "persona": "你猎洞。", "tools": ["send_message"] }
                ],
                "teams": [{ "name": "守望", "members": ["观", "甲"], "hub": "观" }],
                "sharedState": [{ "path": ".dock/x/STATE.md", "owner": "观", "note": "看板" }]
            } }),
        )
        .await;
    let id = made["result"]["preset"]["id"]
        .as_str()
        .unwrap_or_else(|| panic!("{made}"))
        .to_string();
    let got = gui.call("preset/get", json!({ "id": id })).await;
    assert_eq!(
        got["result"]["preset"]["teams"][0]["hub"], "观",
        "分组要原样存下：{got}"
    );

    let dir = project_dir("preset-preview");
    let main = gui
        .call(
            "preset/preview",
            json!({ "id": id, "cwd": dir.display().to_string(), "prompt": "查一下登录" }),
        )
        .await;
    let r = &main["result"];
    let system = r["system"]["text"]
        .as_str()
        .unwrap_or_else(|| panic!("{main}"));
    assert!(system.contains("你是调度员，只派活。"), "{system}");
    assert!(
        system.contains("<collaboration>") && system.contains("自动进对应的组"),
        "主代理看全貌：{system}"
    );
    assert!(
        r["system"]["parts"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p["id"] == "collab"),
        "{main}"
    );
    let messages = r["messages"].as_array().unwrap();
    let last = messages.last().unwrap();
    assert_eq!(
        (last["kind"].as_str(), last["text"].as_str()),
        (Some("user"), Some("查一下登录")),
        "{main}"
    );
    assert!(!r["tools"].as_array().unwrap().is_empty(), "{main}");
    assert!(r["totals"]["all"].as_u64().unwrap() > 0, "{main}");

    // 子代理：它自己的组、枢纽，任务开头是「[角色] 描述」。
    let role = gui
        .call(
            "preset/preview",
            json!({ "id": id, "cwd": dir.display().to_string(), "role": "甲", "prompt": "看 auth" }),
        )
        .await;
    let rs = role["result"]["system"]["text"]
        .as_str()
        .unwrap_or_else(|| panic!("{role}"));
    assert!(
        rs.contains("你猎洞。") && rs.contains("你在组「守望」") && rs.contains("枢纽是观"),
        "{rs}"
    );
    assert!(!rs.contains("你是调度员"), "子代理不带主代理的人设：{rs}");
    let task = role["result"]["messages"]
        .as_array()
        .unwrap()
        .iter()
        .rev()
        .find(|m| m["kind"] == "user")
        .unwrap()["text"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(
        task.starts_with("[甲] ") && task.contains("看 auth"),
        "{task}"
    );

    // 草稿：预览改过的人设，盘上那份不动。
    let draft = gui
        .call(
            "preset/preview",
            json!({ "id": id, "cwd": dir.display().to_string(),
                    "preset": { "name": "协作预览", "persona": "草稿里的人设。" } }),
        )
        .await;
    assert!(
        draft["result"]["system"]["text"]
            .as_str()
            .is_some_and(|s| s.contains("草稿里的人设。")),
        "{draft}"
    );
    let still = gui.call("preset/get", json!({ "id": id })).await;
    assert_eq!(
        still["result"]["preset"]["persona"], "你是调度员，只派活。",
        "{still}"
    );
    // 草稿删了名册：分组跟着修剪（不讲派不出来的角色），共享状态的写入人也摘掉。
    let ds = draft["result"]["system"]["text"].as_str().unwrap();
    assert!(!ds.contains("## 分组"), "{ds}");
    assert!(ds.contains("`.dock/x/STATE.md`（谁都可以写）"), "{ds}");

    // 临时页不落会话。
    let sessions_dir = dock_spine::sessions_cwd_dir(&dir);
    let left = std::fs::read_dir(&sessions_dir)
        .map(|d| d.count())
        .unwrap_or(0);
    assert_eq!(left, 0, "预览不该落会话：{}", sessions_dir.display());

    // 不选项目：借 `chats/` 下一个临时目录当日常聊天，用完删掉，不留成一个「会话目录」。
    let chats = dock_base::config::dock_home().join("chats");
    let leftovers = || -> Vec<String> {
        std::fs::read_dir(&chats)
            .map(|d| {
                d.flatten()
                    .map(|e| e.file_name().to_string_lossy().into_owned())
                    .filter(|n| n.starts_with("_preview"))
                    .collect()
            })
            .unwrap_or_default()
    };
    let chat = gui
        .call("preset/preview", json!({ "id": id, "prompt": "随便聊聊" }))
        .await;
    let chat_cwd = chat["result"]["cwd"]
        .as_str()
        .unwrap_or_else(|| panic!("{chat}"));
    assert!(chat_cwd.contains("_preview-"), "{chat}");
    assert!(
        leftovers().is_empty(),
        "预览借的目录要删掉：{:?}",
        leftovers()
    );
    let threads = gui.call("thread/list", json!({ "scope": "all" })).await;
    assert!(!threads.to_string().contains("_preview"), "{threads}");

    let unknown = gui
        .call(
            "preset/preview",
            json!({ "id": id, "cwd": dir.display().to_string(), "role": "无名" }),
        )
        .await;
    assert_eq!(
        unknown["error"]["details"]["code"], "invalid_params",
        "{unknown}"
    );
}

/// 设置页列出 Dock 自带的策略插件（docs/HARNESS-POLICY.md）：能看、能启停、能复制到用户级
/// 去改——复制的那份立刻盖住自带的，删掉它自带的又装回来；自带的本身不能删。
/// 拿 `chat` 演示：它只在日常聊天页起作用，同一进程里别的用例碰不到。
#[tokio::test]
async fn bundled_policy_plugins_are_listed_customizable_and_not_deletable() {
    let root = harness_root().await;
    let (addr, ticket, _serve) = serve_trusted(&root).await;
    let (mut gui, _) = Rpc::connect_as(addr, &ticket, GUI_ORIGIN).await;
    let _ = gui.call("initialize", json!({})).await;
    let row = |listing: &Value, scope: &str, id: &str| -> Value {
        listing["disk"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["scope"] == scope && p["id"] == id)
            .cloned()
            .unwrap_or(Value::Null)
    };

    let listed = gui.call("plugin/list", json!({})).await;
    let listing = &listed["result"];
    assert!(listing["bundledRoot"].is_string(), "{listing}");
    let bundled = row(listing, "bundled", "chat");
    assert_eq!(bundled["policy"], true, "{bundled}");
    assert_eq!(bundled["running"], true, "{bundled}");
    let system = row(listing, "bundled", "system-prompt");
    assert_eq!(system["running"], true, "{system}");
    let bundled_path = bundled["path"].as_str().unwrap().to_string();

    let refused = gui
        .call("plugin/delete", json!({ "path": bundled_path }))
        .await;
    let why = refused["error"]["message"].as_str().unwrap_or_default();
    assert!(why.contains("自带"), "{refused}");
    assert!(std::path::Path::new(&bundled_path).is_dir(), "没删");

    let made = gui
        .call("plugin/customize", json!({ "path": bundled_path }))
        .await;
    let copied = made["result"]["path"]
        .as_str()
        .unwrap_or_else(|| panic!("{made}"))
        .to_string();
    let mine = row(&made["result"], "user", "chat");
    assert_eq!(mine["path"], json!(copied), "{made}");
    assert_eq!(mine["running"], true, "复制的那份换上了：{mine}");
    assert_eq!(mine["policy"], true, "盖住自带策略的那份也算策略");
    let shadowed = row(&made["result"], "bundled", "chat");
    assert_eq!(shadowed["running"], false, "{shadowed}");
    assert!(
        shadowed["shadowedBy"].is_string(),
        "自带的那份被盖住：{shadowed}"
    );
    let again = gui
        .call("plugin/customize", json!({ "path": bundled_path }))
        .await;
    assert!(
        again["error"]["message"]
            .as_str()
            .is_some_and(|m| m.contains("已经有")),
        "{again}"
    );

    let removed = gui.call("plugin/delete", json!({ "path": copied })).await;
    let back = row(&removed["result"], "bundled", "chat");
    assert_eq!(
        back["running"], true,
        "删掉复制的那份，自带的装回来：{back}"
    );
    assert_eq!(back["shadowedBy"], Value::Null, "{back}");
}

/// 进程号会复用：`isolated_home` 不能接着用上一轮同号进程留下的 `$DOCK_HOME`（以前留着的
/// 插件设置让 `plugin_settings_cards_reach_the_settings_page` 偶发读到旧值）。测的是清目录
/// 这一步本身，用自己的临时目录：不碰进程级的 `DOCK_HOME`，`cargo test` 多线程跑也没有竞争。
#[test]
fn a_reused_pid_does_not_inherit_a_stale_home() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("dock-gateway-test-reused");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("plugin-settings.json"),
        r#"{"deploy":{"region":"us"}}"#,
    )
    .unwrap();
    fresh_home(&dir);
    assert!(dir.is_dir());
    assert!(
        !dir.join("plugin-settings.json").exists(),
        "上一轮同号进程留下的设置还在"
    );
}
