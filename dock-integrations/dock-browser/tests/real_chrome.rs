//! 真 Chrome 冒烟（`#[ignore]`）：`cargo test -p dock-browser -- --ignored`。
//! 从 spine 的 `tool-browser` 测试搬来，改走 [`BrowserHub`]，并补上按会话分标签页。

use dock_browser::{session::discover_chrome, BrowserHub, CallOutput};
use serde_json::{json, Value};

fn chrome_or_skip(what: &str) -> bool {
    if discover_chrome().is_err() {
        eprintln!("skip {what}: chrome not installed");
        return false;
    }
    true
}

async fn ok(hub: &BrowserHub, session: &str, name: &str, args: Value) -> CallOutput {
    let out = hub.call(session, name, &args).await;
    assert!(!out.is_error, "{name}: {}", out.text);
    out
}

#[tokio::test]
#[ignore = "needs a real Chrome; page text and snapshots differ by Chrome version/locale"]
async fn sessions_get_their_own_tabs() {
    let dock_home = tempfile::tempdir().unwrap();
    let _env = dock_base::test_env::scoped().set("DOCK_HOME", dock_home.path());
    if !chrome_or_skip("sessions") {
        return;
    }
    let hub = BrowserHub::new();
    ok(
        &hub,
        "a",
        "browser_open",
        json!({"url": "data:text/html,<p>PageA</p>"}),
    )
    .await;
    ok(
        &hub,
        "b",
        "browser_open",
        json!({"url": "data:text/html,<p>PageB</p>"}),
    )
    .await;
    assert_eq!(hub.sessions().await, vec!["a", "b"]);

    let a = ok(&hub, "a", "browser_tabs", json!({})).await;
    assert!(a.text.contains("PageA"), "{}", a.text);
    assert!(
        !a.text.contains("PageB"),
        "a must not see b's tab: {}",
        a.text
    );

    // a 关掉自己的，不影响 b。
    ok(&hub, "a", "browser_close", json!({})).await;
    let gone = hub.call("a", "browser_snapshot", &json!({})).await;
    assert!(gone.is_error, "{}", gone.text);
    let b_snap = ok(&hub, "b", "browser_snapshot", json!({"interactive": false})).await;
    assert!(b_snap.text.contains("PageB"), "{}", b_snap.text);

    ok(&hub, "b", "browser_close", json!({})).await;
    assert!(hub.sessions().await.is_empty());
    hub.shutdown().await;
}

#[tokio::test]
#[ignore = "needs a real Chrome; page text and snapshots differ by Chrome version/locale"]
async fn second_hub_attaches_to_running_chromium() {
    let dock_home = tempfile::tempdir().unwrap();
    let _env = dock_base::test_env::scoped().set("DOCK_HOME", dock_home.path());
    if !chrome_or_skip("attach") {
        return;
    }
    let first = BrowserHub::new();
    ok(&first, "a", "browser_open", json!({"url": "about:blank"})).await;
    let user_data = dock_browser::browser_user_data_dir();
    assert!(
        dock_browser::devtools_ws_url(&user_data).is_some(),
        "Chromium should write DevToolsActivePort under {}",
        user_data.display()
    );

    // 同一 profile 的第二个进程（比如 TUI 与 GUI 各一个 Dock）连上同一个 Chromium。
    let second = BrowserHub::new();
    ok(
        &second,
        "b",
        "browser_open",
        json!({"url": "data:text/html,<p>Second</p>"}),
    )
    .await;
    // 连上的那边关自己的组，不能把别人的 Chromium 关掉。
    second.shutdown().await;
    ok(&first, "a", "browser_snapshot", json!({})).await;
    first.shutdown().await;
}

/// 反过来：拉起 Chromium 的那个先走（比如先开的 TUI 关了，GUI 还在用浏览器）。
/// 别人还开着标签页，Chromium 不能跟着关；最后一个用的走了才关，不留孤儿进程。
#[tokio::test]
#[ignore = "needs a real Chrome; page text and snapshots differ by Chrome version/locale"]
async fn launcher_leaving_keeps_chromium_for_other_processes() {
    let dock_home = tempfile::tempdir().unwrap();
    let _env = dock_base::test_env::scoped().set("DOCK_HOME", dock_home.path());
    if !chrome_or_skip("launcher leaves") {
        return;
    }
    let first = BrowserHub::new();
    ok(&first, "a", "browser_open", json!({"url": "about:blank"})).await;
    let ws = dock_browser::devtools_ws_url(&dock_browser::browser_user_data_dir())
        .expect("first hub launched Chromium");
    let second = BrowserHub::new();
    ok(
        &second,
        "b",
        "browser_open",
        json!({"url": "data:text/html,<p>Second</p>"}),
    )
    .await;

    // 拉起方关掉自己最后一组（那边的 agent 调了 browser_close）。
    ok(&first, "a", "browser_close", json!({})).await;
    let b1 = ok(
        &second,
        "b",
        "browser_snapshot",
        json!({"interactive": false}),
    )
    .await;
    assert!(b1.text.contains("Second"), "{}", b1.text);

    // 拉起方又开一页再整个退出（Dock 退出、stdin 关了）：同样不能带走别人的页。
    ok(&first, "a", "browser_open", json!({"url": "about:blank"})).await;
    first.shutdown().await;
    let b2 = ok(
        &second,
        "b",
        "browser_snapshot",
        json!({"interactive": false}),
    )
    .await;
    assert!(b2.text.contains("Second"), "{}", b2.text);

    // 最后一个用的走了：Chromium 关掉，CDP 端口连不上。
    second.shutdown().await;
    let mut gone = false;
    for _ in 0..50 {
        let probe = tokio::time::timeout(
            std::time::Duration::from_secs(1),
            chromiumoxide::Browser::connect(ws.clone()),
        )
        .await;
        if !matches!(probe, Ok(Ok(_))) {
            gone = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    assert!(gone, "Chromium should exit once its last user leaves");
}

/// CDP 端口还连不连得上：最多看 5 秒，等它关掉。
async fn chromium_gone(ws: &str) -> bool {
    for _ in 0..50 {
        let probe = tokio::time::timeout(
            std::time::Duration::from_secs(1),
            chromiumoxide::Browser::connect(ws.to_string()),
        )
        .await;
        if !matches!(probe, Ok(Ok(_))) {
            return true;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    false
}

/// hub 没走 `shutdown` 就被丢掉（测试中途 panic、服务读 stdin 出错提前返回）：自己拉起的
/// Chromium 没人在用就跟着关，不留一个谁也不认的后台进程。
#[tokio::test]
#[ignore = "needs a real Chrome; page text and snapshots differ by Chrome version/locale"]
async fn dropped_hub_does_not_leave_its_chromium_behind() {
    let dock_home = tempfile::tempdir().unwrap();
    let _env = dock_base::test_env::scoped().set("DOCK_HOME", dock_home.path());
    if !chrome_or_skip("dropped hub") {
        return;
    }
    let hub = BrowserHub::new();
    ok(&hub, "a", "browser_open", json!({"url": "about:blank"})).await;
    let ws = dock_browser::devtools_ws_url(&dock_browser::browser_user_data_dir())
        .expect("hub launched Chromium");
    let user_data = dock_browser::browser_user_data_dir();
    drop(hub);
    assert!(
        chromium_gone(&ws).await,
        "a dropped hub must not orphan the Chromium it launched"
    );
    // 主进程之外的 GPU / renderer / utility 进程也不能留下（它们的命令行都带这个 profile）。
    let mut left = Vec::new();
    for _ in 0..50 {
        left = processes_using(&user_data);
        if left.is_empty() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    assert!(left.is_empty(), "Chromium helpers left behind: {left:?}");
}

/// 命令行里带 `dir` 的进程（`pgrep -fl`）。
fn processes_using(dir: &std::path::Path) -> Vec<String> {
    let out = std::process::Command::new("pgrep")
        .arg("-fl")
        .arg(dir.to_string_lossy().as_ref())
        .output()
        .expect("pgrep");
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(|l| l.chars().take(160).collect())
        .collect()
}

#[tokio::test]
#[ignore = "needs a real Chrome; page text and snapshots differ by Chrome version/locale"]
async fn p0_open_press_screenshot_and_close() {
    let dock_home = tempfile::tempdir().unwrap();
    let _env = dock_base::test_env::scoped().set("DOCK_HOME", dock_home.path());
    if !chrome_or_skip("p0") {
        return;
    }
    let hub = BrowserHub::new();
    ok(
        &hub,
        "s",
        "browser_open",
        json!({"url": "data:text/html,<html><body><h1>HelloBUA</h1><select id=s><option value=a>A</option><option value=b>B</option></select><input id=i /></body></html>"}),
    )
    .await;
    let nav = ok(
        &hub,
        "s",
        "browser_open",
        json!({"url": "data:text/html,<html><body><h1>NavOK</h1><input id=x /></body></html>"}),
    )
    .await;
    assert!(nav.text.contains("navigated"), "{}", nav.text);
    let snap = ok(&hub, "s", "browser_snapshot", json!({"interactive": false})).await;
    assert!(snap.text.contains("NavOK"), "{}", snap.text);
    ok(&hub, "s", "browser_press_key", json!({"key": "Tab"})).await;
    let shot = ok(&hub, "s", "browser_screenshot", json!({})).await;
    assert!(shot.image.as_ref().is_some_and(|p| p.is_file()), "{shot:?}");

    ok(&hub, "s", "browser_close", json!({})).await;
    // 关掉之后：看页面的工具报错指路；重新 browser_open 能拉起新页。
    let closed = hub.call("s", "browser_snapshot", &json!({})).await;
    assert!(
        closed.is_error && closed.text.contains("browser_open"),
        "{}",
        closed.text
    );
    let reopened = ok(&hub, "s", "browser_open", json!({"url": "about:blank"})).await;
    assert!(reopened.text.contains("about:blank"), "{}", reopened.text);
    hub.shutdown().await;
}

#[tokio::test]
#[ignore = "needs a real Chrome; page text and snapshots differ by Chrome version/locale"]
async fn p1_resize_dialog_and_upload() {
    let dock_home = tempfile::tempdir().unwrap();
    let _env = dock_base::test_env::scoped().set("DOCK_HOME", dock_home.path());
    if !chrome_or_skip("p1") {
        return;
    }
    let hub = BrowserHub::new();
    ok(
        &hub,
        "s",
        "browser_open",
        json!({"url": "data:text/html,<html><body><div id=a style='width:40px;height:40px'>A</div><input id=f type=file /><script>setTimeout(function(){alert('BUA-D2');},50);</script></body></html>"}),
    )
    .await;
    let resize = ok(
        &hub,
        "s",
        "browser_resize",
        json!({"width": 1024, "height": 768}),
    )
    .await;
    assert!(resize.text.contains("1024x768"), "{}", resize.text);

    tokio::time::sleep(std::time::Duration::from_millis(400)).await;
    ok(&hub, "s", "browser_handle_dialog", json!({"accept": true})).await;

    let upload_path = dock_home.path().join("upload.txt");
    std::fs::write(&upload_path, b"hello").unwrap();
    let snap = ok(&hub, "s", "browser_snapshot", json!({"interactive": true})).await;
    // 页上只有文件框一个可交互元素；按钮文案随系统语言变（「选择文件」/ "Choose File"），
    // 所以直接取第一个 ref。
    let file_ref = snap
        .text
        .lines()
        .find_map(|l| {
            let idx = l.find("ref=e")?;
            let id: String = l[idx + 4..]
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric())
                .collect();
            Some(format!("@{id}"))
        })
        .unwrap_or_else(|| panic!("expected file input ref in snapshot:\n{}", snap.text));
    ok(
        &hub,
        "s",
        "browser_file_upload",
        json!({"ref": file_ref, "paths": [upload_path.display().to_string()]}),
    )
    .await;
    hub.shutdown().await;
}

#[tokio::test]
#[ignore = "needs a real Chrome, Node 18+ and npm; page text and snapshots differ by Chrome version/locale"]
async fn p2_js_network_console_and_iframe() {
    let dock_home = tempfile::tempdir().unwrap();
    let _env = dock_base::test_env::scoped().set("DOCK_HOME", dock_home.path());
    if !chrome_or_skip("p2") {
        return;
    }
    let hub = BrowserHub::new();
    ok(&hub, "s", "browser_open", json!({"url": "about:blank"})).await;
    let ev = ok(
        &hub,
        "s",
        "browser_js",
        json!({"code": "await page.setContent('<h1 id=t>P2Main</h1><iframe id=f name=child src=\"data:text/html,<html><body><button>InsideFrame</button></body></html>\"></iframe>'); await page.evaluate(() => console.log('BUA-P2-LOG')); return 1 + 2;"}),
    )
    .await;
    assert!(ev.text.contains('3'), "{}", ev.text);

    tokio::time::sleep(std::time::Duration::from_millis(400)).await;
    let console = ok(&hub, "s", "browser_console_messages", json!({})).await;
    assert!(
        console.text.contains("BUA-P2-LOG") || console.text.contains("log:"),
        "{}",
        console.text
    );
    ok(&hub, "s", "browser_network_requests", json!({})).await;

    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    let framed = ok(
        &hub,
        "s",
        "browser_snapshot",
        json!({"interactive": true, "frame_selector": "#f"}),
    )
    .await;
    assert!(framed.text.contains("InsideFrame"), "{}", framed.text);

    let missing = hub
        .call(
            "s",
            "browser_snapshot",
            &json!({"interactive": true, "frame_selector": "#missing"}),
        )
        .await;
    assert!(missing.is_error, "{}", missing.text);
    hub.shutdown().await;
}

/// 网关看画面的那条路：hub 开页 → 名册里查到这个会话的活动 target → View 挂上去
/// 收到帧 → 以用户身份点按钮、页面有反应 → 导航与后退。
#[tokio::test]
#[ignore = "needs a real Chrome; page text and snapshots differ by Chrome version/locale"]
async fn view_streams_frames_and_forwards_input() {
    use dock_browser::view::{ScreencastOptions, View};
    let dock_home = tempfile::tempdir().unwrap();
    let _env = dock_base::test_env::scoped().set("DOCK_HOME", dock_home.path());
    if !chrome_or_skip("view") {
        return;
    }
    let hub = BrowserHub::new();
    ok(
        &hub,
        "gui-thread",
        "browser_open",
        json!({"url": "data:text/html,<title>Before</title><button style='position:fixed;left:0;top:0;width:200px;height:100px' onclick=\"document.title='Clicked'\">Go</button>"}),
    )
    .await;
    let tabs = dock_browser::registry::lookup("gui-thread").expect("hub publishes its tabs");
    let target = tabs.active.clone().expect("active target");
    assert_eq!(tabs.targets, vec![target.clone()]);

    let view = View::attach(&target).await.unwrap();
    let mut frames = view.screencast(ScreencastOptions::default()).await.unwrap();
    let frame = tokio::time::timeout(std::time::Duration::from_secs(10), frames.next())
        .await
        .expect("a frame within 10s")
        .expect("stream open");
    assert!(frame.data.len() > 100, "base64 jpeg");
    assert!(
        frame.device_width > 0.0 && frame.device_height > 0.0,
        "{frame:?}"
    );
    view.ack(frame.ack_id).await;

    assert_eq!(view.info().await.title, "Before");
    view.input(&json!({"type": "mouse", "action": "click", "x": 50, "y": 50}))
        .await
        .unwrap();
    let mut clicked = false;
    for _ in 0..40 {
        if view.info().await.title == "Clicked" {
            clicked = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert!(clicked, "user click reached the page");

    let title_becomes = |want: &'static str| {
        let view = &view;
        async move {
            for _ in 0..60 {
                if view.info().await.title == want {
                    return true;
                }
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            }
            false
        }
    };
    view.navigate(&json!({"url": "data:text/html,<title>Second</title>"}))
        .await
        .unwrap();
    assert!(title_becomes("Second").await, "address bar navigation");
    view.navigate(&json!({"action": "back"})).await.unwrap();
    // 后退会重新加载上一页：标题回到页面自己写的 Before（Clicked 是运行时改的）。
    assert!(title_becomes("Before").await, "history back");

    // 关 View 不关页：agent 那边照常。
    view.close().await;
    ok(&hub, "gui-thread", "browser_snapshot", json!({})).await;
    ok(&hub, "gui-thread", "browser_close", json!({})).await;
    assert!(dock_browser::registry::lookup("gui-thread").is_none());
    hub.shutdown().await;
}

/// 面板里像真浏览器一样操作：原生下拉弹层画不进画面，按下 `<select>` 改回选项列表、
/// 选好再设回去；拖动带 `buttons` 才选得中字；⌘A / ⌘C 走编辑命令，复制带回文字。
#[tokio::test]
#[ignore = "needs a real Chrome; page text and snapshots differ by Chrome version/locale"]
async fn view_input_behaves_like_a_real_browser() {
    use dock_browser::view::View;
    let dock_home = tempfile::tempdir().unwrap();
    let _env = dock_base::test_env::scoped().set("DOCK_HOME", dock_home.path());
    if !chrome_or_skip("view input") {
        return;
    }
    let hub = BrowserHub::new();
    let page = "<title>t</title><body style='margin:0;font:16px sans-serif'>\
        <select id=s onchange='document.title=this.value' style='position:fixed;left:10px;top:10px;width:200px'>\
        <option>Apple</option><optgroup label=Fruit><option>Banana</option><option disabled>Cherry</option></optgroup></select>\
        <input id=i value='hello world' style='position:fixed;left:10px;top:60px;width:300px'>\
        <p style='position:fixed;left:10px;top:110px;margin:0;width:600px'>The quick brown fox jumps over the lazy dog</p>";
    ok(
        &hub,
        "gui-input",
        "browser_open",
        json!({ "url": format!("data:text/html,{page}") }),
    )
    .await;
    let target = dock_browser::registry::lookup("gui-input")
        .and_then(|t| t.active)
        .expect("active target");
    let view = View::attach(&target).await.unwrap();
    let input = |event: Value| {
        let view = &view;
        async move { view.input(&event).await.unwrap() }
    };

    // 下拉框：按下回选项，不发给页面；抬起也吞掉；选第 1 项（Banana）触发 change。
    let picked =
        input(json!({"type":"mouse","action":"down","x":50,"y":20,"button":"left","buttons":1}))
            .await;
    let select = &picked["select"];
    assert_eq!(select["selectedIndex"], 0, "{picked}");
    let labels: Vec<&str> = select["options"]
        .as_array()
        .unwrap()
        .iter()
        .map(|o| o["label"].as_str().unwrap())
        .collect();
    assert_eq!(labels, ["Apple", "Banana", "Cherry"]);
    assert_eq!(select["options"][1]["group"], "Fruit");
    assert_eq!(select["options"][2]["disabled"], true);
    assert_eq!(
        input(json!({"type":"mouse","action":"up","x":50,"y":20,"button":"left"})).await,
        json!({})
    );
    input(json!({"type":"select","index":1})).await;
    let mut changed = false;
    for _ in 0..40 {
        if view.info().await.title == "Banana" {
            changed = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert!(changed, "change event reached the page");
    // 一次点开只认一次选择：迟到的第二个 select 回错，不会再改值。
    assert!(
        view.input(&json!({"type":"select","index":0}))
            .await
            .is_err(),
        "picked select is cleared after use"
    );
    assert_eq!(view.info().await.title, "Banana");

    // 拖选：按下 → 带 buttons 的移动 → 抬起，再 ⌘C 带回选中的字。
    input(json!({"type":"mouse","action":"down","x":12,"y":120,"button":"left","buttons":1})).await;
    for x in [80, 160, 240] {
        input(json!({"type":"mouse","action":"move","x":x,"y":120,"buttons":1})).await;
    }
    input(json!({"type":"mouse","action":"up","x":240,"y":120,"button":"left"})).await;
    let copied = input(json!({"type":"key","action":"press","key":"c","modifiers":["Meta"]})).await;
    let text = copied["copied"].as_str().unwrap_or_default();
    assert!(
        text.starts_with("The quick"),
        "drag selected text: {copied}"
    );

    // 输入框里 ⌘A 全选、⌘C 拿到整段。
    input(json!({"type":"mouse","action":"click","x":100,"y":70,"button":"left"})).await;
    input(json!({"type":"key","action":"press","key":"a","modifiers":["Meta"]})).await;
    let copied = input(json!({"type":"key","action":"press","key":"c","modifiers":["Meta"]})).await;
    assert_eq!(copied["copied"], "hello world");

    // 不给倍数 = 按原生像素截、不带 clip.scale（有头浏览器用：clip.scale 会让真窗口跟着闪）。
    // 无头 DPR 是 1：图宽正好是视口 CSS 宽。
    let still = view.still(80, None).await.unwrap();
    let jpeg =
        base64::Engine::decode(&base64::engine::general_purpose::STANDARD, &still.data).unwrap();
    assert_eq!(jpeg_width(&jpeg), Some(still.device_width as u32));

    view.close().await;
    ok(&hub, "gui-input", "browser_close", json!({})).await;
    hub.shutdown().await;
}

/// 两个画面（主窗口和拖出去的面板窗各开一个）同时补放大静止帧：Chrome 并发的
/// `clip.scale` 截图互相把对方的临时视口当成原尺寸恢复，视口每次翻倍（900 → 1800 →
/// 3600…，最后渲染进程崩掉），画面一会儿全一会儿不全。同一页的静止帧要排队截。
#[tokio::test]
#[ignore = "needs a real Chrome; page text and snapshots differ by Chrome version/locale"]
async fn concurrent_stills_keep_the_viewport() {
    use dock_browser::view::View;
    let dock_home = tempfile::tempdir().unwrap();
    let _env = dock_base::test_env::scoped().set("DOCK_HOME", dock_home.path());
    if !chrome_or_skip("stills") {
        return;
    }
    let hub = BrowserHub::new();
    ok(
        &hub,
        "a",
        "browser_open",
        json!({"url": "data:text/html,<div style='min-width:1100px;height:3000px'>x</div>"}),
    )
    .await;
    ok(
        &hub,
        "a",
        "browser_resize",
        json!({"width": 900, "height": 642}),
    )
    .await;
    let target = dock_browser::registry::lookup("a")
        .and_then(|t| t.active)
        .expect("active target");
    let first = View::attach(&target).await.unwrap();
    let second = View::attach(&target).await.unwrap();
    let size = json!({"code": "return await page.evaluate(() => `${innerWidth}x${innerHeight}`)"});
    for _ in 0..3 {
        let (a, b) = tokio::join!(first.still(85, Some(2.0)), second.still(85, Some(2.0)));
        assert_eq!(a.unwrap().device_width, 900.0);
        assert_eq!(b.unwrap().device_width, 900.0);
        let now = ok(&hub, "a", "browser_js", size.clone()).await;
        assert!(now.text.contains("900x642"), "{}", now.text);
    }
    drop((first, second));
    hub.shutdown().await;
}

/// 标签页在 hub 之外没了（渲染进程崩掉被回收、别的连接关掉）：hub 不能一直攥着死页——
/// 名册得改（不然网关永远挂不上，面板一直「浏览器已退出」），agent 再 `browser_open`
/// 要能开出新页，而不是一直报 `receiver is gone`。
#[tokio::test]
#[ignore = "needs a real Chrome; page text and snapshots differ by Chrome version/locale"]
async fn tab_closed_elsewhere_is_forgotten() {
    use chromiumoxide::browser::Browser;
    use chromiumoxide::cdp::browser_protocol::target::{CloseTargetParams, TargetId};
    use dock_browser::session::{browser_user_data_dir, devtools_ws_url};
    use futures_util::StreamExt;
    let dock_home = tempfile::tempdir().unwrap();
    let _env = dock_base::test_env::scoped().set("DOCK_HOME", dock_home.path());
    if !chrome_or_skip("closed tab") {
        return;
    }
    let hub = BrowserHub::new();
    ok(
        &hub,
        "a",
        "browser_open",
        json!({"url": "data:text/html,<p>First</p>"}),
    )
    .await;
    let dead = dock_browser::registry::lookup("a")
        .and_then(|t| t.active)
        .expect("active target");
    let (other, mut handler) = Browser::connect(devtools_ws_url(&browser_user_data_dir()).unwrap())
        .await
        .unwrap();
    tokio::spawn(async move { while handler.next().await.is_some() {} });
    other
        .execute(CloseTargetParams::new(TargetId::from(dead.clone())))
        .await
        .unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;

    // 网关挂不上时会先调一次 browser_tabs：调完名册里就没有死页了（会话一页不剩，回「先 open」）。
    let tabs = hub.call("a", "browser_tabs", &json!({})).await;
    assert!(tabs.text.contains("browser_open"), "{}", tabs.text);
    assert!(
        dock_browser::registry::lookup("a").is_none(),
        "registry still points at the closed tab"
    );
    let again = ok(
        &hub,
        "a",
        "browser_open",
        json!({"url": "data:text/html,<p>Second</p>"}),
    )
    .await;
    assert!(again.text.starts_with("opened"), "{}", again.text);
    let fresh = dock_browser::registry::lookup("a")
        .and_then(|t| t.active)
        .expect("new tab published");
    assert_ne!(fresh, dead);
    let second = ok(&hub, "a", "browser_snapshot", json!({"interactive": false})).await;
    assert!(second.text.contains("Second"), "{}", second.text);
    hub.shutdown().await;
}

/// 快照里名字是 `name` 的那一行的 ref（`[ref=eN]`）。
fn ref_of(snapshot: &str, name: &str) -> String {
    let line = snapshot
        .lines()
        .find(|l| l.contains(&format!("\"{name}\"")) && l.contains("[ref="))
        .unwrap_or_else(|| panic!("no ref for {name}: {snapshot}"));
    let start = line.find("[ref=").unwrap() + 5;
    let end = line[start..].find(']').unwrap() + start;
    line[start..end].to_string()
}

/// 页面自己开的标签页（`target=_blank` 链接、`window.open`）算这个会话的：agent 下一步
/// 就在新页上，名册也要有它（面板的标签栏、画面跟着切）。不然 agent 和面板都看不到它。
#[tokio::test]
#[ignore = "needs a real Chrome; page text and snapshots differ by Chrome version/locale"]
async fn tabs_the_page_opens_join_the_session() {
    let dock_home = tempfile::tempdir().unwrap();
    let _env = dock_base::test_env::scoped().set("DOCK_HOME", dock_home.path());
    if !chrome_or_skip("popup tabs") {
        return;
    }
    let hub = BrowserHub::new();
    let page = "data:text/html,<a href='about:blank%23link' target='_blank'>viaLink</a>\
        <button onclick=\"window.open('about:blank%23script')\">viaScript</button>";
    ok(&hub, "a", "browser_open", json!({ "url": page })).await;
    let first = dock_browser::registry::lookup("a").expect("published");
    assert_eq!(first.targets.len(), 1);

    let snap = ok(&hub, "a", "browser_snapshot", json!({})).await.text;
    ok(
        &hub,
        "a",
        "browser_click",
        json!({ "ref": ref_of(&snap, "viaLink") }),
    )
    .await;
    tokio::time::sleep(std::time::Duration::from_millis(800)).await;
    let tabs = ok(&hub, "a", "browser_tabs", json!({})).await.text;
    assert!(tabs.contains("* [1] about:blank#link"), "{tabs}");
    let after_link = dock_browser::registry::lookup("a").unwrap();
    assert_eq!(after_link.targets.len(), 2, "{after_link:?}");
    assert_eq!(after_link.active.as_ref(), after_link.targets.get(1));

    // 回到第一页，用脚本开：新页插在打开它的页右边。
    ok(
        &hub,
        "a",
        "browser_tabs",
        json!({ "action": "switch", "index": 0 }),
    )
    .await;
    let snap = ok(&hub, "a", "browser_snapshot", json!({})).await.text;
    ok(
        &hub,
        "a",
        "browser_click",
        json!({ "ref": ref_of(&snap, "viaScript") }),
    )
    .await;
    tokio::time::sleep(std::time::Duration::from_millis(800)).await;
    let tabs = ok(&hub, "a", "browser_tabs", json!({})).await.text;
    assert!(tabs.contains("* [1] about:blank#script"), "{tabs}");
    assert!(tabs.contains("  [2] about:blank#link"), "{tabs}");

    // 别的会话看不到这些页。
    ok(&hub, "b", "browser_open", json!({ "url": "about:blank" })).await;
    let b = ok(&hub, "b", "browser_tabs", json!({})).await.text;
    assert!(!b.contains("#link") && !b.contains("#script"), "{b}");
    hub.shutdown().await;
}

/// 拉起的 Chromium 不自报「被自动化控制」：`navigator.webdriver` 是 false、UA 里没有
/// `HeadlessChrome`。以前两样都露着，Google 搜索一直弹人机验证，人在面板里也过不去。
#[tokio::test]
#[ignore = "needs a real Chrome; page text and snapshots differ by Chrome version/locale"]
async fn launched_chromium_does_not_announce_automation() {
    let dock_home = tempfile::tempdir().unwrap();
    let _env = dock_base::test_env::scoped().set("DOCK_HOME", dock_home.path());
    if !chrome_or_skip("fingerprint") {
        return;
    }
    let hub = BrowserHub::new();
    ok(&hub, "a", "browser_open", json!({"url": "about:blank"})).await;
    let out = ok(
        &hub,
        "a",
        "browser_js",
        json!({"code": "return await page.evaluate(() => JSON.stringify([navigator.webdriver, navigator.userAgent]))"}),
    )
    .await;
    assert!(out.text.contains("false"), "{}", out.text);
    assert!(!out.text.contains("HeadlessChrome"), "{}", out.text);
    assert!(out.text.contains("Chrome/"), "{}", out.text);
    hub.shutdown().await;
}

/// 回归：点一个会弹 `alert` 的按钮，CDP 的鼠标事件要等对话框关掉才返回——以前这一下
/// 就把调用挂住（实测 10 分钟没回），同组后面的调用全排在后面。现在对话框一弹出就先
/// 返回、说清弹了什么；没处理之前别的调用立刻报错，处理完页面接着跑。
#[tokio::test]
#[ignore = "needs a real Chrome; page text and snapshots differ by Chrome version/locale"]
async fn clicking_a_button_that_opens_a_dialog_returns() {
    let dock_home = tempfile::tempdir().unwrap();
    let _env = dock_base::test_env::scoped().set("DOCK_HOME", dock_home.path());
    if !chrome_or_skip("dialog click") {
        return;
    }
    let hub = BrowserHub::new();
    ok(
        &hub,
        "s",
        "browser_open",
        json!({"url": "data:text/html,<html><body><button onclick=\"alert('hi there'); document.getElementById('o').textContent='after'\">Alert</button><button onclick=\"document.getElementById('o').textContent = confirm('sure?') ? 'yes' : 'no'\">Confirm</button><div id=o role=status>idle</div></body></html>"}),
    )
    .await;
    let refs = |text: &str| -> Vec<String> {
        text.lines()
            .filter_map(|l| {
                let i = l.find("[ref=")?;
                Some(l[i + 5..].split(']').next()?.to_string())
            })
            .collect()
    };
    let snap = ok(&hub, "s", "browser_snapshot", json!({})).await;
    let r = refs(&snap.text);
    assert_eq!(r.len(), 2, "{}", snap.text);

    let click = tokio::time::timeout(
        std::time::Duration::from_secs(20),
        hub.call("s", "browser_click", &json!({"ref": r[0]})),
    )
    .await
    .expect("clicking a button that alerts must not hang");
    assert!(!click.is_error, "{}", click.text);
    assert!(
        click.text.contains("alert") && click.text.contains("hi there"),
        "{}",
        click.text
    );

    // 没处理之前：别的调用立刻报错并指路，不去碰被挡住的页。
    let blocked = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        hub.call("s", "browser_snapshot", &json!({})),
    )
    .await
    .expect("calls while a dialog is open must fail fast");
    assert!(blocked.is_error, "{}", blocked.text);
    assert!(
        blocked.text.contains("browser_handle_dialog"),
        "{}",
        blocked.text
    );

    ok(&hub, "s", "browser_handle_dialog", json!({"accept": true})).await;
    let after = ok(&hub, "s", "browser_snapshot", json!({"interactive": false})).await;
    assert!(after.text.contains("after"), "{}", after.text);

    // confirm 选「取消」：页面拿到 false。
    let snap = ok(&hub, "s", "browser_snapshot", json!({})).await;
    let r = refs(&snap.text);
    let click = ok(&hub, "s", "browser_click", json!({"ref": r[1]})).await;
    assert!(click.text.contains("confirm"), "{}", click.text);
    ok(&hub, "s", "browser_handle_dialog", json!({"accept": false})).await;
    let after = ok(&hub, "s", "browser_snapshot", json!({"interactive": false})).await;
    assert!(after.text.contains("no"), "{}", after.text);
    hub.shutdown().await;
}

/// browser_js：一次调用跑一段 Playwright 脚本（参考 Codex 的 node_repl）。第一次用时
/// 把 playwright-core 装进 `$DOCK_HOME/browser/js`（要联网 + npm），之后复用。
#[tokio::test]
#[ignore = "needs a real Chrome, Node 18+ and npm (installs playwright-core)"]
async fn browser_js_runs_playwright_on_the_session_tab() {
    let dock_home = tempfile::tempdir().unwrap();
    let _env = dock_base::test_env::scoped().set("DOCK_HOME", dock_home.path());
    if !chrome_or_skip("browser_js") {
        return;
    }
    let hub = BrowserHub::new();
    ok(
        &hub,
        "s",
        "browser_open",
        json!({"url": "data:text/html,<html><body><input placeholder=name><button onclick=\"document.getElementById('o').textContent='hi '+document.querySelector('input').value\">Greet</button><button onclick=\"alert('stop')\">Alert</button><p id=o></p></body></html>"}),
    )
    .await;

    // 几步一次做完：按 placeholder 填、按角色点、读结果。
    let out = ok(
        &hub,
        "s",
        "browser_js",
        json!({"code": "await page.getByPlaceholder('name').fill('鹈鹕');\nawait page.getByRole('button', { name: 'Greet' }).click();\nlog('clicked');\nreturn await page.locator('#o').textContent();"}),
    )
    .await;
    assert!(out.text.contains("hi 鹈鹕"), "{}", out.text);
    assert!(out.text.contains("clicked"), "log 要带上：{}", out.text);

    // 单个表达式直接当返回值；state 跨调用保留。
    ok(&hub, "s", "browser_js", json!({"code": "state.n = 41"})).await;
    let n = ok(&hub, "s", "browser_js", json!({"code": "state.n + 1"})).await;
    assert!(n.text.contains("42"), "{}", n.text);

    let snap = ok(&hub, "s", "browser_js", json!({"code": "snapshot()"})).await;
    assert!(snap.text.contains("Greet"), "{}", snap.text);

    let shot = ok(
        &hub,
        "s",
        "browser_js",
        json!({"code": "await screenshot(); return 'shot'"}),
    )
    .await;
    assert!(shot.image.as_ref().is_some_and(|p| p.is_file()), "{shot:?}");

    // 脚本里点出了对话框：提前返回，交给 browser_handle_dialog。
    let dialog = tokio::time::timeout(
        std::time::Duration::from_secs(20),
        hub.call(
            "s",
            "browser_js",
            &json!({"code": "await page.getByRole('button', { name: 'Alert' }).click(); await new Promise((r) => setTimeout(r, 3000)); state.resumed = true; return 'never'"}),
        ),
    )
    .await
    .expect("a script that opens a dialog must not hang");
    assert!(!dialog.is_error, "{}", dialog.text);
    assert!(dialog.text.contains("stop"), "{}", dialog.text);
    ok(&hub, "s", "browser_handle_dialog", json!({"accept": true})).await;
    // 对话框关掉后那段脚本接着跑：跑完之前同一会话的新脚本不许和它同时动这一页。
    let overlap = hub
        .call("s", "browser_js", &json!({"code": "page.url()"}))
        .await;
    assert!(
        overlap.is_error && overlap.text.contains("still running"),
        "{}",
        overlap.text
    );
    tokio::time::sleep(std::time::Duration::from_millis(3500)).await;
    let resumed = ok(&hub, "s", "browser_js", json!({"code": "state.resumed"})).await;
    assert!(resumed.text.contains("true"), "{}", resumed.text);

    // 超时：脚本停不下来，执行器整个重起才算停了；state 跟着清空，晚到的结果不会再写。
    let slow = hub
        .call(
            "s",
            "browser_js",
            &json!({"code": "state.keep = 1; await new Promise((r) => setTimeout(r, 4000)); state.late = true", "timeout_ms": 1500}),
        )
        .await;
    assert!(slow.is_error, "{}", slow.text);
    assert!(slow.text.contains("restarted"), "{}", slow.text);
    tokio::time::sleep(std::time::Duration::from_millis(4000)).await;
    let cleared = ok(
        &hub,
        "s",
        "browser_js",
        json!({"code": "[state.keep, state.late, state.resumed].map(String).join(',')"}),
    )
    .await;
    assert!(
        cleared.text.contains("undefined,undefined,undefined"),
        "{}",
        cleared.text
    );

    // 脚本抛错：标失败，带上错误。
    let err = hub
        .call(
            "s",
            "browser_js",
            &json!({"code": "throw new Error('boom')"}),
        )
        .await;
    assert!(err.is_error && err.text.contains("boom"), "{}", err.text);

    // Playwright 的超时报错带 call log：不带终端颜色码。
    let timeout = hub
        .call(
            "s",
            "browser_js",
            &json!({"code": "await page.getByRole('button', { name: 'Nope' }).click({ timeout: 500 })"}),
        )
        .await;
    assert!(timeout.is_error, "{}", timeout.text);
    assert!(!timeout.text.contains('\u{1b}'), "{:?}", timeout.text);

    // 没开过页的会话：先开一个空白页再跑。
    let fresh = ok(&hub, "t", "browser_js", json!({"code": "page.url()"})).await;
    assert!(fresh.text.contains("about:blank"), "{}", fresh.text);
    hub.shutdown().await;
}

/// 脚本里先声明怎么处理对话框（`onDialog`），再点会弹框的按钮：一次调用跑完，不用另调
/// browser_handle_dialog；`docs()` 给出完整用法指南。
#[tokio::test]
#[ignore = "needs a real Chrome, Node 18+ and npm (installs playwright-core)"]
async fn browser_js_handles_dialogs_in_the_script_and_serves_the_guide() {
    let dock_home = tempfile::tempdir().unwrap();
    let _env = dock_base::test_env::scoped().set("DOCK_HOME", dock_home.path());
    if !chrome_or_skip("browser_js dialogs") {
        return;
    }
    let hub = BrowserHub::new();
    ok(
        &hub,
        "s",
        "browser_open",
        json!({"url": "data:text/html,<html><body><button onclick=\"alert('saved'); document.getElementById('o').textContent='after alert'\">Save</button><button onclick=\"document.getElementById('o').textContent = confirm('delete?') ? 'deleted' : 'kept'\">Delete</button><p id=o></p></body></html>"}),
    )
    .await;

    let saved = tokio::time::timeout(
        std::time::Duration::from_secs(20),
        hub.call(
            "s",
            "browser_js",
            &json!({"code": "onDialog('accept');\nawait page.getByRole('button', { name: 'Save' }).click();\nreturn await page.locator('#o').textContent();"}),
        ),
    )
    .await
    .expect("a handled dialog must not stall the script");
    assert!(!saved.is_error, "{}", saved.text);
    assert!(
        saved.text.contains("after alert"),
        "脚本要跑完：{}",
        saved.text
    );
    assert!(
        saved.text.contains("saved"),
        "处理过的对话框要记进 log：{}",
        saved.text
    );

    let kept = ok(
        &hub,
        "s",
        "browser_js",
        json!({"code": "onDialog('dismiss');\nawait page.getByRole('button', { name: 'Delete' }).click();\nreturn await page.locator('#o').textContent();"}),
    )
    .await;
    assert!(kept.text.contains("kept"), "{}", kept.text);
    // 处理完的对话框不该把本组挡住。
    ok(&hub, "s", "browser_snapshot", json!({})).await;

    let guide = ok(&hub, "s", "browser_js", json!({"code": "docs()"})).await;
    assert!(
        guide.text.contains("getByRole") && guide.text.contains("onDialog"),
        "{}",
        guide.text
    );
    hub.shutdown().await;
}

/// 脚本里开新标签页（`tabs.new`）并切过去（`tabs.select`）：新页登记进本会话
/// （browser_tabs 列得到、GUI 画面跟得过去），之后的 `page` 就是它；点链接弹出的新页
/// 跑完就收进来，不用等下一次调用。
#[tokio::test]
#[ignore = "needs a real Chrome, Node 18+ and npm (installs playwright-core)"]
async fn browser_js_opens_and_switches_tabs_in_the_session() {
    let dock_home = tempfile::tempdir().unwrap();
    let _env = dock_base::test_env::scoped().set("DOCK_HOME", dock_home.path());
    if !chrome_or_skip("browser_js tabs") {
        return;
    }
    let hub = BrowserHub::new();
    ok(
        &hub,
        "s",
        "browser_open",
        json!({"url": "data:text/html,<p>TabA</p><a href=\"data:text/html,<p>TabC</p>\" target=_blank>pop</a>"}),
    )
    .await;
    let listed = ok(
        &hub,
        "s",
        "browser_js",
        json!({"code": "const b = await tabs.new('data:text/html,<p>TabB</p>');\nawait tabs.select(b);\nconst all = await tabs.list();\nreturn all.map((t) => `${t.index}:${t.active}`).join(',');"}),
    )
    .await;
    assert!(listed.text.contains("0:false,1:true"), "{}", listed.text);

    let tabs = ok(&hub, "s", "browser_tabs", json!({})).await;
    assert!(
        tabs.text.contains("TabB"),
        "新页要登记进本会话：{}",
        tabs.text
    );
    let now = ok(&hub, "s", "browser_js", json!({"code": "page.content()"})).await;
    assert!(
        now.text.contains("TabB"),
        "切过去之后 page 是新页：{}",
        now.text
    );

    // 回到第一页点弹出链接：跑完就收进来，并成为活动页。
    ok(
        &hub,
        "s",
        "browser_js",
        json!({"code": "const a = await tabs.get(0);\nawait a.getByText('pop').click();\nawait a.waitForTimeout(500);"}),
    )
    .await;
    let tabs = ok(&hub, "s", "browser_tabs", json!({})).await;
    assert!(
        tabs.text.contains("TabC"),
        "弹出的页要收进来：{}",
        tabs.text
    );
    hub.shutdown().await;
}

/// 脚本里有固定等待、整页抠文本时，结果里附一句提示（只提醒，不拦）：实测 intern 16 个
/// 脚本里 11 个用 waitForTimeout，光写在工具描述里它不看。
#[tokio::test]
#[ignore = "needs a real Chrome, Node 18+ and npm (installs playwright-core)"]
async fn browser_js_hints_at_fixed_sleeps_and_body_scraping() {
    let dock_home = tempfile::tempdir().unwrap();
    let _env = dock_base::test_env::scoped().set("DOCK_HOME", dock_home.path());
    if !chrome_or_skip("browser_js hints") {
        return;
    }
    let hub = BrowserHub::new();
    ok(
        &hub,
        "s",
        "browser_open",
        json!({"url": "data:text/html,<p id=o>hello</p>"}),
    )
    .await;
    let slept = ok(
        &hub,
        "s",
        "browser_js",
        json!({"code": "await page.waitForTimeout(50);\nconst t = await page.locator('body').innerText();\nreturn t.indexOf('hello');"}),
    )
    .await;
    assert!(slept.text.contains("hint:"), "{}", slept.text);
    assert!(slept.text.contains("waitForTimeout"), "{}", slept.text);
    assert!(slept.text.contains("whole page"), "{}", slept.text);
    // 结果照常回来。
    assert!(slept.text.contains('0'), "{}", slept.text);

    let clean = ok(
        &hub,
        "s",
        "browser_js",
        json!({"code": "await page.locator('#o').waitFor();\nreturn await page.locator('#o').innerText();"}),
    )
    .await;
    assert!(!clean.text.contains("hint:"), "{}", clean.text);
    hub.shutdown().await;
}

/// 审阅指出：对话框监听以前只挂在脚本开始时的活动页上。tabs.new / tabs.get 拿到的页弹框时
/// onDialog 不生效、也不提前返回，空监听让它一直开着——脚本卡到超时、执行器重启、所有会话
/// 的 state 被清空。现在本会话的每一页都盯着；没声明 onDialog 时提前返回，并且能接着用
/// browser_handle_dialog 处理那一页的对话框。
#[tokio::test]
#[ignore = "needs a real Chrome, Node 18+ and npm (installs playwright-core)"]
async fn browser_js_handles_dialogs_on_other_tabs_too() {
    let dock_home = tempfile::tempdir().unwrap();
    let _env = dock_base::test_env::scoped().set("DOCK_HOME", dock_home.path());
    if !chrome_or_skip("browser_js dialogs on other tabs") {
        return;
    }
    let hub = BrowserHub::new();
    ok(
        &hub,
        "s",
        "browser_open",
        json!({"url": "data:text/html,<p>A</p>"}),
    )
    .await;
    let page_b = "data:text/html,<button onclick=\\\"document.getElementById('o').textContent = confirm('sure?') ? 'yes' : 'no'\\\">Ask</button><p id=o></p>";

    // 声明了 onDialog：新开的页上弹框也就地处理，一次跑完。
    let handled = tokio::time::timeout(
        std::time::Duration::from_secs(20),
        hub.call(
            "s",
            "browser_js",
            &json!({"code": format!("onDialog('accept');\nconst b = await tabs.new(\"{page_b}\");\nawait b.getByRole('button', {{ name: 'Ask' }}).click();\nreturn await b.locator('#o').textContent();"), "timeout_ms": 15000}),
        ),
    )
    .await
    .expect("a dialog on another tab must not stall the script");
    assert!(!handled.is_error, "{}", handled.text);
    assert!(handled.text.contains("yes"), "{}", handled.text);

    // 没声明：提前返回；对话框在哪一页，browser_handle_dialog 就处理哪一页。
    let early = tokio::time::timeout(
        std::time::Duration::from_secs(20),
        hub.call(
            "s",
            "browser_js",
            &json!({"code": "const b = await tabs.get(1);\nawait b.getByRole('button', { name: 'Ask' }).click();\nreturn 'never';", "timeout_ms": 15000}),
        ),
    )
    .await
    .expect("an unhandled dialog on another tab must return early");
    assert!(!early.is_error, "{}", early.text);
    assert!(early.text.contains("sure?"), "{}", early.text);
    ok(&hub, "s", "browser_handle_dialog", json!({"accept": false})).await;
    // 对话框关掉后，那段脚本要再跑一小会儿才结束（期间新脚本会被拦，报错里叫模型稍后再试）。
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    let after = ok(
        &hub,
        "s",
        "browser_js",
        json!({"code": "return await (await tabs.get(1)).locator('#o').textContent();"}),
    )
    .await;
    assert!(after.text.contains("no"), "{}", after.text);
    hub.shutdown().await;
}

/// readPages：在临时标签页里同时打开几个网址、读出内容、关掉（参考 Codex 的 tabs.content），
/// 比一页一页 navigate + 读少很多来回。打不开的那项带 error，不影响别的；临时页不进会话。
#[tokio::test]
#[ignore = "needs a real Chrome, Node 18+ and npm (installs playwright-core)"]
async fn browser_js_reads_several_pages_at_once() {
    let dock_home = tempfile::tempdir().unwrap();
    let _env = dock_base::test_env::scoped().set("DOCK_HOME", dock_home.path());
    if !chrome_or_skip("readPages") {
        return;
    }
    let hub = BrowserHub::new();
    ok(
        &hub,
        "s",
        "browser_open",
        json!({"url": "data:text/html,<p>Home</p>"}),
    )
    .await;
    let out = ok(
        &hub,
        "s",
        "browser_js",
        json!({"code": "const pages = await readPages(['data:text/html,<title>One</title><main>first page</main>', 'http://127.0.0.1:1/', 'data:text/html,<title>Three</title><main>third page<script>alert(1)</script></main>'], { selector: 'main' });\nreturn pages.map((p) => `${p.title}|${p.text ?? ''}|${p.error ? 'ERR' : ''}`);"}),
    )
    .await;
    assert!(out.text.contains("One|first page|"), "{}", out.text);
    assert!(
        out.text.contains("|ERR"),
        "打不开的那项要带 error：{}",
        out.text
    );
    assert!(
        out.text.contains("Three|third page|"),
        "弹框的页也要读完：{}",
        out.text
    );
    let tabs = ok(&hub, "s", "browser_tabs", json!({})).await;
    assert!(
        !tabs.text.contains("first page") && !tabs.text.contains("One"),
        "临时页不进会话：{}",
        tabs.text
    );
    assert_eq!(
        tabs.text.lines().filter(|l| l.contains("data:")).count(),
        1,
        "{}",
        tabs.text
    );
    hub.shutdown().await;
}

/// readPages 的总截止时间（#217 审阅）：网址多、页又慢时，以前会一路读到脚本超时、执行器
/// 重启、已读到的结果全丢。现在按脚本时限留余量收手：没轮到的标 skipped，已读的照常返回。
/// 另外：单个字符串当一个网址（以前被拆成一个个字符），mode 写错直接报错。
#[tokio::test]
#[ignore = "needs a real Chrome, Node 18+ and npm (installs playwright-core)"]
async fn read_pages_stops_at_a_deadline_and_validates_input() {
    let dock_home = tempfile::tempdir().unwrap();
    let _env = dock_base::test_env::scoped().set("DOCK_HOME", dock_home.path());
    if !chrome_or_skip("readPages deadline") {
        return;
    }
    // 只接连接、永远不回话的服务：页一直在加载。
    let stuck = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = stuck.local_addr().unwrap().port();
    std::thread::spawn(move || {
        let mut held = Vec::new();
        for conn in stuck.incoming().flatten() {
            held.push(conn);
        }
    });
    let hub = BrowserHub::new();
    ok(
        &hub,
        "s",
        "browser_open",
        json!({"url": "data:text/html,<p>Home</p>"}),
    )
    .await;
    let started = std::time::Instant::now();
    let out = hub
        .call(
            "s",
            "browser_js",
            &json!({
                "code": format!("const urls = Array.from({{ length: 4 }}, (_, i) => 'http://127.0.0.1:{port}/' + i);\nconst r = await readPages(urls, {{ concurrency: 1, timeoutMs: 3000 }});\nreturn r.map((p) => p.error ? p.error.slice(0, 20) : 'ok');"),
                "timeout_ms": 10000
            }),
        )
        .await;
    assert!(
        !out.is_error,
        "到截止时间要返回已读部分，不该超时重启：{}",
        out.text
    );
    assert!(out.text.contains("skipped"), "{}", out.text);
    assert!(
        started.elapsed() < std::time::Duration::from_secs(10),
        "{:?}",
        started.elapsed()
    );

    let solo = ok(
        &hub,
        "s",
        "browser_js",
        json!({"code": "const r = await readPages('data:text/html,<main>solo</main>', { selector: 'main' });\nreturn r.length + ':' + r[0].text;"}),
    )
    .await;
    assert!(
        solo.text.contains("1:solo"),
        "单个字符串是一个网址：{}",
        solo.text
    );

    let bad = hub
        .call(
            "s",
            "browser_js",
            &json!({"code": "await readPages(['data:text/html,x'], { mode: 'aria' })"}),
        )
        .await;
    assert!(bad.is_error && bad.text.contains("mode"), "{}", bad.text);
    hub.shutdown().await;
}

/// JPEG 的像素宽（SOF0–SOF2 段）。
fn jpeg_width(bytes: &[u8]) -> Option<u32> {
    let mut i = 2;
    while i + 9 < bytes.len() {
        if bytes[i] != 0xFF {
            return None;
        }
        let marker = bytes[i + 1];
        let len = u16::from_be_bytes([bytes[i + 2], bytes[i + 3]]) as usize;
        if (0xC0..=0xC2).contains(&marker) {
            return Some(u16::from_be_bytes([bytes[i + 7], bytes[i + 8]]) as u32);
        }
        i += 2 + len;
    }
    None
}

/// 本地测试站（每个连接一个线程）：
/// - `/page`：DOM 立刻就绪，但有一张图 `/slow?4000` 4 秒才回来，`load` 被它拖住。
/// - `/delayed`：点按钮 300ms 后发一个 600ms 的请求，回来再改字。
/// - 其余路径：普通页（标题 Other）。
fn slow_site() -> u16 {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for conn in listener.incoming().flatten() {
            std::thread::spawn(move || serve_one(conn));
        }
    });
    port
}

fn serve_one(mut conn: std::net::TcpStream) {
    use std::io::{BufRead, BufReader, Write};
    let Ok(clone) = conn.try_clone() else {
        return;
    };
    let mut reader = BufReader::new(clone);
    let mut line = String::new();
    if reader.read_line(&mut line).is_err() {
        return;
    }
    loop {
        let mut header = String::new();
        if reader.read_line(&mut header).is_err() || header == "\r\n" || header.is_empty() {
            break;
        }
    }
    let path = line.split_whitespace().nth(1).unwrap_or("/").to_string();
    let (ctype, body): (&str, String) = if let Some(ms) = path.strip_prefix("/slow?") {
        std::thread::sleep(std::time::Duration::from_millis(ms.parse().unwrap_or(1000)));
        ("image/gif", "GIF89a".into())
    } else if path == "/page" {
        (
            "text/html",
            "<title>Slow</title><h1 id=h>ready</h1><img src=\"/slow?4000\">".into(),
        )
    } else if path == "/delayed" {
        (
            "text/html",
            "<title>Delayed</title><button id=b onclick=\"setTimeout(() => fetch('/slow?600').then(() => { document.getElementById('r').textContent = 'loaded' }), 300)\">Load</button><p id=r></p>".into(),
        )
    } else {
        ("text/html", "<title>Other</title><p>other</p>".into())
    };
    let _ = write!(
        conn,
        "HTTP/1.1 200 OK\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
}

/// 以前跳转等到 `load`：一张 4 秒的图就让它等 4 秒；chromiumoxide 还把同一页的
/// 跳转排队，紧接着的下一次跳转要等上一页的慢图；连不上的地址等满它的 30 秒请求超时才报
/// `Request timed out`。现在到 DOMContentLoaded 就回（`load` 最多再等 1 秒），跳转不排队，
/// 网络错误当场报，锚点跳转马上回来。
#[tokio::test]
#[ignore = "needs a real Chrome; page text and snapshots differ by Chrome version/locale"]
async fn open_returns_at_dom_ready_without_queueing_behind_slow_loads() {
    let dock_home = tempfile::tempdir().unwrap();
    let _env = dock_base::test_env::scoped().set("DOCK_HOME", dock_home.path());
    if !chrome_or_skip("fast open") {
        return;
    }
    let port = slow_site();
    let base = format!("http://127.0.0.1:{port}");
    let hub = BrowserHub::new();
    ok(
        &hub,
        "s",
        "browser_open",
        json!({"url": "data:text/html,<p>home</p>"}),
    )
    .await;

    let t = std::time::Instant::now();
    let out = ok(
        &hub,
        "s",
        "browser_open",
        json!({"url": format!("{base}/page")}),
    )
    .await;
    assert!(out.text.ends_with("/page"), "{}", out.text);
    assert!(
        t.elapsed() < std::time::Duration::from_secs(3),
        "等了慢图：{:?}",
        t.elapsed()
    );

    // 紧接着跳走：上一页的图还在加载，这一次不能排在它后面。
    let t = std::time::Instant::now();
    ok(
        &hub,
        "s",
        "browser_open",
        json!({"url": format!("{base}/other")}),
    )
    .await;
    assert!(
        t.elapsed() < std::time::Duration::from_secs(2),
        "排队了：{:?}",
        t.elapsed()
    );

    // 页内锚点跳转：没有新文档，马上回来，网址带上锚点。
    let t = std::time::Instant::now();
    let out = ok(
        &hub,
        "s",
        "browser_open",
        json!({"url": format!("{base}/other#part")}),
    )
    .await;
    assert!(out.text.ends_with("/other#part"), "{}", out.text);
    assert!(
        t.elapsed() < std::time::Duration::from_secs(1),
        "{:?}",
        t.elapsed()
    );

    // 连不上：当场报网络错误。
    let t = std::time::Instant::now();
    let out = hub
        .call("s", "browser_open", &json!({"url": "http://127.0.0.1:1/"}))
        .await;
    assert!(
        out.is_error && out.text.contains("net::ERR"),
        "{}",
        out.text
    );
    assert!(
        t.elapsed() < std::time::Duration::from_secs(5),
        "{:?}",
        t.elapsed()
    );

    // 下一次跳转不被上一次的错误页带歪（迟到的事件不算这一次的）。
    let out = ok(
        &hub,
        "s",
        "browser_open",
        json!({"url": format!("{base}/other")}),
    )
    .await;
    assert!(out.text.ends_with("/other"), "{}", out.text);
    hub.shutdown().await;
}

/// 第一页加载时就弹框（`<script>alert()</script>`）：以前 new_page 等 `load`，被对话框挡住，
/// 一直等到 45 秒超时报错。现在先开空白页、挂好监听再跳转，调用当场返回、说明弹了什么。
#[tokio::test]
#[ignore = "needs a real Chrome; page text and snapshots differ by Chrome version/locale"]
async fn first_open_returns_when_the_page_alerts_while_loading() {
    let dock_home = tempfile::tempdir().unwrap();
    let _env = dock_base::test_env::scoped().set("DOCK_HOME", dock_home.path());
    if !chrome_or_skip("alert on first load") {
        return;
    }
    let hub = BrowserHub::new();
    let t = std::time::Instant::now();
    let out = ok(
        &hub,
        "s",
        "browser_open",
        json!({"url": "data:text/html,<script>alert('on load')</script><p>after</p>"}),
    )
    .await;
    assert!(
        out.text.contains("dialog") && out.text.contains("on load"),
        "{}",
        out.text
    );
    assert!(
        t.elapsed() < std::time::Duration::from_secs(20),
        "{:?}",
        t.elapsed()
    );
    let handled = ok(&hub, "s", "browser_handle_dialog", json!({"accept": true})).await;
    assert!(handled.text.contains("on load"), "{}", handled.text);
    let snap = ok(&hub, "s", "browser_snapshot", json!({"interactive": false})).await;
    assert!(!snap.text.contains("dialog is open"), "{}", snap.text);
    hub.shutdown().await;
}

/// browser_js 的速度与覆盖：page.goto 不等慢图、settle() 等页面安静、snapshot() 看得到 iframe
/// 里面、tabs.close、脚本里关掉的页不让调用干等、定位不到时 10 秒就回并附上页面结构、结果
/// 带上跑完时在哪一页。
#[tokio::test]
#[ignore = "needs a real Chrome, Node 18+ and npm (installs playwright-core)"]
async fn browser_js_is_fast_and_sees_frames() {
    let dock_home = tempfile::tempdir().unwrap();
    let _env = dock_base::test_env::scoped().set("DOCK_HOME", dock_home.path());
    if !chrome_or_skip("browser_js speed") {
        return;
    }
    let port = slow_site();
    let base = format!("http://127.0.0.1:{port}");
    let hub = BrowserHub::new();
    ok(
        &hub,
        "s",
        "browser_open",
        json!({"url": format!("{base}/other")}),
    )
    .await;

    let t = std::time::Instant::now();
    let out = ok(
        &hub,
        "s",
        "browser_js",
        json!({"code": format!("await page.goto('{base}/page'); return await page.locator('#h').innerText();")}),
    )
    .await;
    assert!(out.text.contains("ready"), "{}", out.text);
    assert!(
        out.text.contains(&format!("page: {base}/page (Slow)")),
        "{}",
        out.text
    );
    assert!(
        t.elapsed() < std::time::Duration::from_secs(3),
        "page.goto 等了慢图：{:?}",
        t.elapsed()
    );

    // settle()：点了之后等请求回来、DOM 改完，不用猜要 sleep 多久。
    ok(
        &hub,
        "s",
        "browser_open",
        json!({"url": format!("{base}/delayed")}),
    )
    .await;
    let out = ok(
        &hub,
        "s",
        "browser_js",
        json!({"code": "await page.locator('#b').click(); const s = await settle(); return s.settled + ':' + await page.locator('#r').innerText();"}),
    )
    .await;
    assert!(out.text.contains("true:loaded"), "{}", out.text);

    // iframe 里面也进快照。
    let out = ok(
        &hub,
        "s",
        "browser_js",
        json!({"code": "await page.setContent('<h1>outer</h1><iframe src=\"data:text/html,<button>Inside</button>\"></iframe>'); await page.frames()[1]?.waitForLoadState(); return await snapshot();"}),
    )
    .await;
    assert!(
        out.text.contains("- frame \"data:text/html"),
        "{}",
        out.text
    );
    assert!(out.text.contains("button \"Inside\""), "{}", out.text);
    // srcdoc 的 iframe（网址是 about:srcdoc）也进快照。以前按网址把 about:* 的 iframe 都去掉了。
    let out = ok(
        &hub,
        "s",
        "browser_js",
        json!({"code": "await page.setContent('<h1>outer</h1><iframe srcdoc=\"<button>InSrcdoc</button>\"></iframe>'); await page.frames()[1]?.waitForLoadState(); return await snapshot();"}),
    )
    .await;
    assert!(out.text.contains("button \"InSrcdoc\""), "{}", out.text);
    // settle() 等完就把页面里的 MutationObserver 拆掉，不一直挂着。
    let out = ok(
        &hub,
        "s",
        "browser_js",
        json!({"code": "await settle({ quietMs: 100 }); return String(await page.evaluate(() => window.__dockMutations));"}),
    )
    .await;
    assert!(out.text.contains("undefined"), "{}", out.text);

    // tabs.close；脚本里开了又关的页不让调用干等（以前等满 3 秒）。
    let out = ok(
        &hub,
        "s",
        "browser_js",
        json!({"code": "const p = await tabs.new('data:text/html,x'); return 'left ' + await tabs.close(p);"}),
    )
    .await;
    assert!(out.text.contains("left 1"), "{}", out.text);
    let t = std::time::Instant::now();
    ok(
        &hub,
        "s",
        "browser_js",
        json!({"code": "const p = await tabs.new('data:text/html,y'); await p.close(); return 1;"}),
    )
    .await;
    assert!(
        t.elapsed() < std::time::Duration::from_secs(2),
        "{:?}",
        t.elapsed()
    );
    let tabs = ok(&hub, "s", "browser_tabs", json!({})).await;
    assert_eq!(tabs.text.lines().count(), 1, "{}", tabs.text);

    // 定位不到：默认 10 秒就回（以前 Playwright 默认 30 秒），附上当时页面上有什么。
    let t = std::time::Instant::now();
    let out = hub
        .call(
            "s",
            "browser_js",
            &json!({"code": "await page.getByRole('button', { name: 'Nope' }).click();"}),
        )
        .await;
    assert!(out.is_error, "{}", out.text);
    assert!(
        out.text.contains("page now (ARIA snapshot)"),
        "{}",
        out.text
    );
    assert!(out.text.contains("outer"), "{}", out.text);
    assert!(
        t.elapsed() < std::time::Duration::from_secs(13),
        "{:?}",
        t.elapsed()
    );
    hub.shutdown().await;
}

/// 以前点击 / 选择 / 填表 / 拖拽 / 上传之后整份快照的 refs 全部作废：接着用同一份快照里的
/// 下一个 ref 就报 `unknown ref (have 0 refs)`，只能再拍一次（实测 8 次，click 失败率 40%）。
/// 现在 refs 留到页面真的变了（跳转、换标签页、新快照）；节点真没了才报，并说清要重拍。
#[tokio::test]
#[ignore = "needs a real Chrome; page text and snapshots differ by Chrome version/locale"]
async fn refs_from_one_snapshot_survive_several_actions() {
    let dock_home = tempfile::tempdir().unwrap();
    let _env = dock_base::test_env::scoped().set("DOCK_HOME", dock_home.path());
    if !chrome_or_skip("refs across actions") {
        return;
    }
    let hub = BrowserHub::new();
    ok(
        &hub,
        "s",
        "browser_open",
        json!({"url": "data:text/html,<input aria-label=Email id=e><select aria-label=City id=c><option value=''>--</option><option value=bj>Beijing</option></select><button onclick=\"document.getElementById('o').textContent=document.getElementById('e').value+':'+document.getElementById('c').value\">Go</button><button onclick=\"document.querySelector('button').remove()\">DropGo</button><div id=o role=status>idle</div>"}),
    )
    .await;
    let snap = ok(&hub, "s", "browser_snapshot", json!({})).await;
    let email = ref_of(&snap.text, "Email");
    let city = ref_of(&snap.text, "City");
    let go = ref_of(&snap.text, "Go");
    let drop_go = ref_of(&snap.text, "DropGo");
    ok(
        &hub,
        "s",
        "browser_type",
        json!({"ref": email, "text": "a@b.c"}),
    )
    .await;
    ok(
        &hub,
        "s",
        "browser_fill_form",
        json!({"fields": [{"ref": email, "value": "x@y.z"}, {"ref": city, "value": "Beijing"}]}),
    )
    .await;
    ok(&hub, "s", "browser_click", json!({"ref": go})).await;
    // 移除 Go 按钮但不刷新 snapshot（也不调 browser_js）以保留 refs，验证节点移除精确报错。
    ok(&hub, "s", "browser_click", json!({"ref": drop_go})).await;
    let gone = hub.call("s", "browser_click", &json!({"ref": go})).await;
    assert!(gone.is_error, "{}", gone.text);
    assert!(gone.text.contains("no longer on the page"), "{}", gone.text);
    let out = ok(&hub, "s", "browser_snapshot", json!({"interactive": false})).await;
    assert!(out.text.contains("x@y.z:bj"), "{}", out.text);
    hub.shutdown().await;
}

/// 回归：点击把主框架带到了新文档，refs 也作废（同 browser_open），不拿旧文档的节点号
/// 去点新文档。以前只有跳转 / 换标签才清，点击、输入带走的跳转要等下一次
/// 操作失败才知道，新文档要是重用了那个节点号就点错了地方。
#[tokio::test]
#[ignore = "needs a real Chrome"]
async fn a_click_that_navigates_invalidates_the_refs() {
    let dock_home = tempfile::tempdir().unwrap();
    let _env = dock_base::test_env::scoped().set("DOCK_HOME", dock_home.path());
    if !chrome_or_skip("refs after a navigating click") {
        return;
    }
    let port = slow_site();
    let base = format!("http://127.0.0.1:{port}");
    let hub = BrowserHub::new();
    ok(
        &hub,
        "s",
        "browser_open",
        json!({"url": format!("data:text/html,<a href=\"{base}/page\">Next</a><button>Stay</button>")}),
    )
    .await;
    let snap = ok(&hub, "s", "browser_snapshot", json!({})).await;
    let next = ref_of(&snap.text, "Next");
    let stay = ref_of(&snap.text, "Stay");
    ok(&hub, "s", "browser_click", json!({"ref": next})).await;
    // 等到新文档。用 browser_tabs 看 URL，不用 browser_js/snapshot（它们会主动清 refs）。
    let mut arrived = false;
    for _ in 0..100 {
        let out = hub.call("s", "browser_tabs", &json!({})).await;
        if !out.is_error && out.text.contains("/page") {
            arrived = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert!(arrived, "点击之后没跳到 /page");
    // 等待主框架 FrameNavigated CDP 事件交付到后台监听器后再验证旧 ref 作废。
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    let stale = hub.call("s", "browser_click", &json!({"ref": stay})).await;
    assert!(stale.is_error, "{}", stale.text);
    assert!(stale.text.contains("unknown ref"), "{}", stale.text);
    hub.shutdown().await;
}

/// 会话开着审计（Dock 在 `_meta` 里带了目录）：它标签页的网络请求记进 `browser.jsonl`，
/// 页面文档和 fetch 的正文都抓到（浏览器里本来就是明文）；关了就不再记。
#[tokio::test]
#[ignore = "needs a real Chrome, Node 18+ and npm; page text and snapshots differ by Chrome version/locale"]
async fn audited_sessions_record_their_tabs_network() {
    let dock_home = tempfile::tempdir().unwrap();
    let _env = dock_base::test_env::scoped().set("DOCK_HOME", dock_home.path());
    if !chrome_or_skip("browser audit") {
        return;
    }
    let port = slow_site();
    let base = format!("http://127.0.0.1:{port}");
    let audit = tempfile::tempdir().unwrap();
    let hub = BrowserHub::new();
    hub.set_audit("s", Some(audit.path().to_path_buf())).await;
    ok(
        &hub,
        "s",
        "browser_open",
        json!({"url": format!("{base}/other")}),
    )
    .await;
    ok(
        &hub,
        "s",
        "browser_js",
        json!({"code": "return await page.evaluate(() => fetch('/delayed', { method: 'POST', body: 'q=1' }).then(r => r.text()).then(t => t.length))"}),
    )
    .await;
    let mut events = Vec::new();
    for _ in 0..100 {
        events = dock_sandbox::audit::store::read(audit.path());
        if events.iter().any(|e| e["path"] == "/delayed") {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    let doc = events
        .iter()
        .find(|e| e["kind"] == "net" && e["path"] == "/other")
        .unwrap_or_else(|| panic!("页面文档要记：{events:?}"));
    assert!(
        doc["tag"].as_str().unwrap().starts_with("browser:"),
        "{doc}"
    );
    assert_eq!(doc["status"], 200);
    assert_eq!(doc["decrypted"], true);
    let sha = doc["response"]["body"]["sha256"].as_str().unwrap();
    let body = std::fs::read_to_string(audit.path().join("bodies").join(sha)).unwrap();
    assert!(body.contains("other"), "{body}");
    let xhr = events.iter().find(|e| e["path"] == "/delayed").unwrap();
    assert_eq!(xhr["method"], "POST");
    let sha = xhr["request"]["body"]["sha256"].as_str().unwrap();
    assert_eq!(
        std::fs::read_to_string(audit.path().join("bodies").join(sha)).unwrap(),
        "q=1"
    );
    assert!(dock_sandbox::audit::store::verify(audit.path())
        .iter()
        .all(|v| v.broken_at.is_none()));

    hub.set_audit("s", None).await;
    let before = dock_sandbox::audit::store::read(audit.path()).len();
    ok(
        &hub,
        "s",
        "browser_open",
        json!({"url": format!("{base}/again")}),
    )
    .await;
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    assert_eq!(
        dock_sandbox::audit::store::read(audit.path()).len(),
        before,
        "关了就不记"
    );
    hub.shutdown().await;
}

/// 页面里的 WebSocket（CDP 单独报 `webSocket*`，不走普通请求那几个事件）：握手记一条
/// `ws`、101 的 `net`，只记一条；之后两个方向的消息和关闭按段记在 `kind = "ws"` 里，
/// 握手一回来就发的那几条也不丢。
#[tokio::test]
#[ignore = "needs a real Chrome, Node 18+ and npm; page text and snapshots differ by Chrome version/locale"]
async fn audited_sessions_record_websocket_messages() {
    let dock_home = tempfile::tempdir().unwrap();
    let _env = dock_base::test_env::scoped().set("DOCK_HOME", dock_home.path());
    if !chrome_or_skip("browser websocket audit") {
        return;
    }
    let port = slow_site();
    let ws_port = ws_echo_site();
    let audit = tempfile::tempdir().unwrap();
    let hub = BrowserHub::new();
    hub.set_audit("s", Some(audit.path().to_path_buf())).await;
    ok(
        &hub,
        "s",
        "browser_open",
        json!({"url": format!("http://127.0.0.1:{port}/other")}),
    )
    .await;
    // 连开 ROUNDS 条，每条握手一回来就连发三条：帧的事件和握手的事件走不同的通道，以前同时
    // 就绪时随机取，先处理了帧就找不到连接、丢掉（一条大约一半的机会撞上）。
    const ROUNDS: usize = 4;
    let out = ok(
        &hub,
        "s",
        "browser_js",
        json!({"code": format!(
            "return await page.evaluate(async () => {{ let last; for (let i = 0; i < {ROUNDS}; i++) {{ last = await new Promise((done) => {{ \
             const ws = new WebSocket('ws://127.0.0.1:{ws_port}/live?x=' + i); \
             ws.onopen = () => {{ ws.send('a'); ws.send('b'); ws.send('ping from page'); }}; \
             let n = 0; \
             ws.onmessage = (e) => {{ if (++n < 3) return; ws.onclose = () => done(e.data); ws.close(1000, 'done'); }}; }}); }} return last; }})"
        )}),
    )
    .await;
    assert!(out.text.contains("ping from page"), "{}", out.text);
    let mut events = Vec::new();
    for _ in 0..100 {
        events = dock_sandbox::audit::store::read(audit.path());
        let closed = events
            .iter()
            .filter(|e| e["kind"] == "ws" && e["ws"]["part"]["done"] == true)
            .count();
        if closed >= ROUNDS {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    let mut conns = Vec::new();
    for i in 0..ROUNDS {
        let path = format!("/live?x={i}");
        let handshakes: Vec<&Value> = events
            .iter()
            .filter(|e| e["kind"] == "net" && e["path"] == path.as_str())
            .collect();
        assert_eq!(handshakes.len(), 1, "握手只记一条：{events:?}");
        let hs = handshakes[0];
        assert_eq!(
            (&hs["scheme"], &hs["status"]),
            (&json!("ws"), &json!(101)),
            "{hs}"
        );
        conns.push(
            hs["ws"]["conn"]
                .as_str()
                .expect("握手带 ws.conn")
                .to_string(),
        );
        let detail = dock_sandbox::audit::packet::flow_detail(
            audit.path(),
            &dock_sandbox::audit::packet::record_id(hs).unwrap(),
            false,
        )
        .unwrap();
        let msgs: Vec<(String, String, String)> = detail["ws"]["messages"]
            .as_array()
            .unwrap()
            .iter()
            .map(|m| {
                (
                    m["dir"].as_str().unwrap().to_string(),
                    m["op"].as_str().unwrap().to_string(),
                    m["text"].as_str().unwrap_or("").to_string(),
                )
            })
            .collect();
        let ups: Vec<&str> = msgs
            .iter()
            .filter(|(dir, op, _)| dir == "up" && op == "text")
            .map(|(_, _, text)| text.as_str())
            .collect();
        assert_eq!(ups, ["a", "b", "ping from page"], "第 {i} 条：{msgs:?}");
        let downs = msgs
            .iter()
            .filter(|(dir, op, _)| dir == "down" && op == "text")
            .count();
        assert_eq!(downs, 3, "第 {i} 条：{msgs:?}");
        assert_eq!(detail["ws"]["open"], false, "{detail}");
    }
    assert!(events
        .iter()
        .filter(|e| e["kind"] == "ws")
        .all(|e| conns.iter().any(|c| e["ws"]["conn"] == c.as_str())));
    assert!(dock_sandbox::audit::store::verify(audit.path())
        .iter()
        .all(|v| v.intact()));
    hub.shutdown().await;
}

/// WebSocket 回声：握手（不接 permessage-deflate），之后收到的文本帧原样回，关闭帧回一个就断。
fn ws_echo_site() -> u16 {
    use std::io::{BufRead, BufReader, Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for conn in listener.incoming().flatten() {
            std::thread::spawn(move || {
                let mut conn = conn;
                let mut reader = BufReader::new(conn.try_clone().unwrap());
                let mut key = String::new();
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                        break;
                    }
                    if let Some(v) = line.to_ascii_lowercase().strip_prefix("sec-websocket-key:") {
                        key = line[line.len() - v.len()..].trim().to_string();
                    }
                }
                use base64::Engine as _;
                let accept = base64::engine::general_purpose::STANDARD.encode(sha1(
                    format!("{key}258EAFA5-E914-47DA-95CA-C5AB0DC85B11").as_bytes(),
                ));
                let _ = write!(
                    conn,
                    "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\n\r\n"
                );
                loop {
                    let mut head = [0u8; 2];
                    if reader.read_exact(&mut head).is_err() {
                        return;
                    }
                    let mut len = (head[1] & 0x7f) as u64;
                    if len == 126 {
                        let mut b = [0u8; 2];
                        reader.read_exact(&mut b).unwrap();
                        len = u16::from_be_bytes(b) as u64;
                    } else if len == 127 {
                        let mut b = [0u8; 8];
                        reader.read_exact(&mut b).unwrap();
                        len = u64::from_be_bytes(b);
                    }
                    let mut mask = [0u8; 4];
                    if head[1] & 0x80 != 0 {
                        reader.read_exact(&mut mask).unwrap();
                    }
                    let mut payload = vec![0u8; len as usize];
                    reader.read_exact(&mut payload).unwrap();
                    for (i, b) in payload.iter_mut().enumerate() {
                        *b ^= mask[i % 4];
                    }
                    let mut out = vec![head[0]];
                    if payload.len() < 126 {
                        out.push(payload.len() as u8);
                    } else {
                        out.push(126);
                        out.extend_from_slice(&(payload.len() as u16).to_be_bytes());
                    }
                    out.extend_from_slice(&payload);
                    if conn.write_all(&out).is_err() || head[0] & 0x0f == 8 {
                        return;
                    }
                }
            });
        }
    });
    port
}

/// 握手的 `Sec-WebSocket-Accept` 要 SHA-1（真 Chrome 会校验）。测试里够用的最小实现。
fn sha1(data: &[u8]) -> [u8; 20] {
    let mut h: [u32; 5] = [0x67452301, 0xEFCDAB89, 0x98BADCFE, 0x10325476, 0xC3D2E1F0];
    let mut msg = data.to_vec();
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&((data.len() as u64) * 8).to_be_bytes());
    for block in msg.chunks(64) {
        let mut w = [0u32; 80];
        for i in 0..16 {
            w[i] = u32::from_be_bytes(block[i * 4..i * 4 + 4].try_into().unwrap());
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }
        let [mut a, mut b, mut c, mut d, mut e] = h;
        for (i, wi) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | (!b & d), 0x5A827999),
                20..=39 => (b ^ c ^ d, 0x6ED9EBA1),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1BBCDC),
                _ => (b ^ c ^ d, 0xCA62C1D6),
            };
            let t = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(*wi);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = t;
        }
        for (x, y) in h.iter_mut().zip([a, b, c, d, e]) {
            *x = x.wrapping_add(y);
        }
    }
    let mut out = [0u8; 20];
    for (i, x) in h.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&x.to_be_bytes());
    }
    out
}

/// 沙箱的主机规则（Dock 在 `_meta["dock/policy"]` 带来）拦这个会话标签页的请求：被阻断的
/// 主机连不上，别的照常；规则清空就恢复。用 `no-cors`：跨源本来就读不到响应，别把 CORS
/// 失败当成被拦。
#[tokio::test]
#[ignore = "needs a real Chrome; page text and snapshots differ by Chrome version/locale"]
async fn sandbox_host_rules_block_tab_requests() {
    let dock_home = tempfile::tempdir().unwrap();
    let _env = dock_base::test_env::scoped().set("DOCK_HOME", dock_home.path());
    if !chrome_or_skip("browser blocked urls") {
        return;
    }
    let port = slow_site();
    let hub = BrowserHub::new();
    hub.set_blocked("s", vec![("localhost".into(), true)]).await;
    ok(
        &hub,
        "s",
        "browser_open",
        json!({"url": format!("http://127.0.0.1:{port}/other")}),
    )
    .await;
    let fetch = |host: &str| json!({"code": format!("return await page.evaluate(() => fetch('http://{host}:{port}/x', {{ mode: 'no-cors' }}).then(() => 'ok', () => 'blocked'))")});
    let out = ok(&hub, "s", "browser_js", fetch("localhost")).await;
    assert!(
        out.text.starts_with("blocked"),
        "被规则阻断的主机：{}",
        out.text
    );
    let out = ok(&hub, "s", "browser_js", fetch("127.0.0.1")).await;
    assert!(out.text.starts_with("ok"), "{}", out.text);
    hub.set_blocked("s", Vec::new()).await;
    let out = ok(&hub, "s", "browser_js", fetch("localhost")).await;
    assert!(out.text.starts_with("ok"), "规则清空就恢复：{}", out.text);
    hub.shutdown().await;
}

/// 无头时每个标签页默认都是笔记本大小（[`DEFAULT_VIEWPORT`]）：agent 和看画面的人默认看到的是
/// 同一个、完整的桌面版页面，不是无头窗口默认的 756×469。新开的标签页也一样。
/// 整页截图不能把视口改回去：以前 chromiumoxide 的 `full_page` 截完清掉覆盖，页面回到窗口大小，
/// 面板定的尺寸也没了（看画面的人眼看着页面重排）。
#[tokio::test]
#[ignore = "needs a real Chrome; page text and snapshots differ by Chrome version/locale"]
async fn tabs_default_to_laptop_viewport_and_full_page_shot_keeps_it() {
    use dock_browser::session::DEFAULT_VIEWPORT;
    let dock_home = tempfile::tempdir().unwrap();
    let _env = dock_base::test_env::scoped().set("DOCK_HOME", dock_home.path());
    if !chrome_or_skip("default viewport") {
        return;
    }
    let hub = BrowserHub::new();
    let size = json!({"code": "return await page.evaluate(() => `${innerWidth}x${innerHeight}`)"});
    let laptop = format!("{}x{}", DEFAULT_VIEWPORT.0, DEFAULT_VIEWPORT.1);
    ok(
        &hub,
        "a",
        "browser_open",
        json!({"url": "data:text/html,<div style='height:3000px'>tall</div>"}),
    )
    .await;
    let first = ok(&hub, "a", "browser_js", size.clone()).await;
    assert!(first.text.contains(&laptop), "第一页：{}", first.text);
    ok(
        &hub,
        "a",
        "browser_tabs",
        json!({"action": "new", "url": "data:text/html,<p>second</p>"}),
    )
    .await;
    let second = ok(&hub, "a", "browser_js", size.clone()).await;
    assert!(second.text.contains(&laptop), "新标签页：{}", second.text);

    ok(
        &hub,
        "a",
        "browser_tabs",
        json!({"action": "switch", "index": 0}),
    )
    .await;
    ok(&hub, "a", "browser_screenshot", json!({"full_page": true})).await;
    let after = ok(&hub, "a", "browser_js", size.clone()).await;
    assert!(
        after.text.contains(&laptop),
        "整页截图后的默认视口：{}",
        after.text
    );

    // 用户在画面里改过尺寸（网关经 browser_resize）：整页截图后还是那个尺寸。
    ok(
        &hub,
        "a",
        "browser_resize",
        json!({"width": 900, "height": 642}),
    )
    .await;
    ok(&hub, "a", "browser_screenshot", json!({"full_page": true})).await;
    let resized = ok(&hub, "a", "browser_js", size).await;
    assert!(
        resized.text.contains("900x642"),
        "整页截图后的自定尺寸：{}",
        resized.text
    );
    hub.shutdown().await;
}
