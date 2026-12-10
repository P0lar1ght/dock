//! 网关看某个标签页：CDP screencast 推帧、转发鼠标键盘、导航。
//!
//! [`View::attach`] 按 `DevToolsActivePort` 另开一条 CDP 连接，挂到指定 target 上；
//! 和 MCP 服务那条连接互不干扰（chromiumoxide 默认的 `HandlerConfig` 不设视口，
//! 不会改 agent 那一页的尺寸）。关掉 View 只断自己的连接，不关页、不关浏览器。
//!
//! 流控靠 CDP 自己：Chrome 收到上一帧的 `screencastFrameAck` 才发下一帧。调用方
//! 在帧真正写出去之后再 [`View::ack`]，慢客户端就不会攒出一长串帧。

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;

use chromiumoxide::browser::Browser;
use chromiumoxide::cdp::browser_protocol::input::{
    DispatchMouseEventParams, DispatchMouseEventType, InsertTextParams, MouseButton,
};
use chromiumoxide::cdp::browser_protocol::page::{
    BringToFrontParams, CaptureScreenshotFormat, CaptureScreenshotParams, EventScreencastFrame,
    GetNavigationHistoryParams, NavigateParams, NavigateToHistoryEntryParams, ReloadParams,
    ScreencastFrameAckParams, StartScreencastFormat, StartScreencastParams, StopScreencastParams,
    Viewport,
};
use chromiumoxide::cdp::browser_protocol::target::{
    GetTargetInfoParams, GetTargetsParams, TargetId,
};
use chromiumoxide::listeners::EventStream;
use chromiumoxide::page::Page;
use futures_util::StreamExt;
use serde_json::{json, Value};
use tokio::task::JoinHandle;

use crate::session::{browser_user_data_dir, devtools_ws_url, key_event, KeyPhase};

const ATTACH_TIMEOUT: Duration = Duration::from_secs(5);

/// 一帧：base64 JPEG 原样透传（不解码），外加把画面坐标换回页面坐标要用的元数据。
#[derive(Clone, Debug)]
pub struct Frame {
    pub data: String,
    /// 页面视口的 CSS 像素宽高（画面可能被 `maxWidth` / `maxHeight` 缩过）。
    pub device_width: f64,
    pub device_height: f64,
    pub page_scale_factor: f64,
    pub offset_top: f64,
    pub scroll_x: f64,
    pub scroll_y: f64,
    /// 回 [`View::ack`] 用的帧号。
    pub ack_id: i64,
}

/// 画面参数。缺省：JPEG、质量 70、最长边 1280。
#[derive(Clone, Copy, Debug)]
pub struct ScreencastOptions {
    pub quality: i64,
    pub max_width: i64,
    pub max_height: i64,
}

impl Default for ScreencastOptions {
    fn default() -> Self {
        Self {
            quality: 70,
            max_width: 1280,
            max_height: 1280,
        }
    }
}

/// 页面现在的地址与标题。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PageInfo {
    pub url: String,
    pub title: String,
}

/// Chrome 里的一个 target（标签栏用：标题、地址，和谁开的它）。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TargetSummary {
    pub id: String,
    /// `page` / `iframe` / `service_worker` …
    pub kind: String,
    pub url: String,
    pub title: String,
    /// 打开它的页（`target=_blank` 链接、`window.open`）。
    pub opener: Option<String>,
}

pub struct View {
    browser: Arc<Browser>,
    handler: JoinHandle<()>,
    page: Page,
    target_id: String,
    /// 上一次按下落在 `<select>` 上、被换成了选项列表（见 [`View::input`]）：
    /// 跟着的那次抬起也不发给页面。
    swallow_up: AtomicBool,
}

impl View {
    /// 挂到 `target_id` 那一页。浏览器没在跑、或这个 target 已经没了都回错。
    pub async fn attach(target_id: &str) -> Result<Self, String> {
        let ws = devtools_ws_url(&browser_user_data_dir())
            .ok_or_else(|| "浏览器没有在运行".to_string())?;
        let (mut browser, mut handler) = tokio::time::timeout(ATTACH_TIMEOUT, Browser::connect(ws))
            .await
            .map_err(|_| "连接浏览器超时".to_string())?
            .map_err(|e| format!("连接浏览器失败：{e}"))?;
        let handler = tokio::spawn(async move {
            while let Some(h) = handler.next().await {
                if h.is_err() {
                    break;
                }
            }
        });
        let found = async {
            browser
                .fetch_targets()
                .await
                .map_err(|e| format!("列出标签页失败：{e}"))?;
            // fetch_targets 只是开始挂；页要过一小会儿才拿得到。
            for _ in 0..40 {
                if let Ok(page) = browser
                    .get_page(TargetId::from(target_id.to_string()))
                    .await
                {
                    return Ok(page);
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            Err(format!("标签页 {target_id} 已经不在了"))
        };
        match tokio::time::timeout(ATTACH_TIMEOUT, found).await {
            Ok(Ok(page)) => Ok(Self {
                browser: Arc::new(browser),
                handler,
                page,
                target_id: target_id.to_string(),
                swallow_up: AtomicBool::new(false),
            }),
            Ok(Err(e)) => {
                handler.abort();
                Err(e)
            }
            Err(_) => {
                handler.abort();
                Err(format!("挂到标签页 {target_id} 超时"))
            }
        }
    }

    pub fn target_id(&self) -> &str {
        &self.target_id
    }

    /// 连接还在吗（浏览器被关掉时 handler 流结束）。
    pub fn is_alive(&self) -> bool {
        !self.handler.is_finished()
    }

    /// 开始推画面。先挂监听再开 screencast，第一帧不会漏。
    pub async fn screencast(&self, opts: ScreencastOptions) -> Result<Frames, String> {
        let events = self
            .page
            .event_listener::<EventScreencastFrame>()
            .await
            .map_err(|e| format!("监听画面失败：{e}"))?;
        self.resume(opts).await?;
        Ok(Frames { events })
    }

    /// 暂停推画面（监听不动）。补静止帧前用：`clip.scale` 截图时 Chrome 临时放大视口，
    /// 这几帧过渡画面不该推给客户端。之后 [`View::resume`] 接着推。
    pub async fn pause(&self) {
        let _ = self.page.execute(StopScreencastParams::default()).await;
    }

    /// 接着推画面（[`View::screencast`] 开始时也走这里）。静止的页面恢复后不会自己推帧。
    pub async fn resume(&self, opts: ScreencastOptions) -> Result<(), String> {
        let params = StartScreencastParams::builder()
            .format(StartScreencastFormat::Jpeg)
            .quality(opts.quality.clamp(10, 100))
            .max_width(opts.max_width.clamp(64, 4096))
            .max_height(opts.max_height.clamp(64, 4096))
            .build();
        self.page
            .execute(params)
            .await
            .map(|_| ())
            .map_err(|e| format!("开始推画面失败：{e}"))
    }

    /// 页面现在的视口（CSS 像素，`getLayoutMetrics`）。等这一页正在截的静止帧截完再问
    /// （[`still_lock`]）：截的时候 Chrome 临时按倍数放大了视口，那时问到的不是页面的。
    ///
    /// 同一页有好几个画面时，别的画面补静止帧（`clip.scale`）那一下，这个画面的流里会混进
    /// 一帧按倍数放大的过渡帧（自己补帧时先停流，别人的停不了）。帧的尺寸变了就拿这个对一下。
    pub async fn viewport_size(&self) -> Result<(f64, f64), String> {
        let lock = still_lock(&self.target_id);
        let _turn = lock.lock().await;
        let view = self
            .page
            .layout_metrics()
            .await
            .map_err(|e| format!("读视口失败：{e}"))?
            .css_visual_viewport;
        Ok((view.client_width, view.client_height))
    }

    /// 静止画面：截一张当前可见的视口（JPEG），按 `scale` 倍重新栅格化。
    ///
    /// 无头 Chrome 的 screencast 只按 CSS 像素出帧，页面不动时也一帧不推（刚开始推也不推）；
    /// 画面停下来时补这一张：静止页面一定有画面，`scale: 2` 时 Retina 上也清楚。
    /// 用 `clip.scale` 而不是改页面的设备像素比：agent 看到的页面和它的截图都不受影响。
    /// 返回的 [`Frame`] 元数据取自 `getLayoutMetrics`（CSS 像素），`ack_id` 为 0（不用回 ack）。
    ///
    /// 同一页同一时刻只截一张（[`still_lock`]）：两个 View 并发 `clip.scale` 截图时，Chrome
    /// 把对方的临时视口当成原尺寸恢复，页面视口每次翻倍、回不去。
    ///
    /// `scale: None`：按页面原生像素截，不带 `clip`。有头浏览器用这个：它在 Retina 上本来就是
    /// 2 倍，而 `clip.scale` 会让 Chrome 在用户看得见的真窗口里按那个倍数重新渲染一遍——
    /// 每补一帧窗口就忽大忽小地闪一下。
    pub async fn still(&self, quality: i64, scale: Option<f64>) -> Result<Frame, String> {
        let lock = still_lock(&self.target_id);
        let _turn = lock.lock().await;
        let view = self
            .page
            .layout_metrics()
            .await
            .map_err(|e| format!("读视口失败：{e}"))?
            .css_visual_viewport;
        let mut params = CaptureScreenshotParams::builder()
            .format(CaptureScreenshotFormat::Jpeg)
            .quality(quality.clamp(10, 100));
        if let Some(scale) = scale {
            params = params.clip(Viewport {
                x: view.page_x,
                y: view.page_y,
                width: view.client_width,
                height: view.client_height,
                scale: scale.clamp(1.0, 3.0),
            });
        }
        let shot = self
            .page
            .execute(params.build())
            .await
            .map_err(|e| format!("截静止画面失败：{e}"))?;
        Ok(Frame {
            data: AsRef::<str>::as_ref(&shot.result.data).to_string(),
            device_width: view.client_width,
            device_height: view.client_height,
            page_scale_factor: view.scale,
            offset_top: 0.0,
            scroll_x: view.page_x,
            scroll_y: view.page_y,
            ack_id: 0,
        })
    }

    /// 把这页所在的窗口切到最前（有头浏览器：用户直接在真窗口里操作）。
    pub async fn bring_to_front(&self) -> Result<(), String> {
        self.page
            .execute(BringToFrontParams::default())
            .await
            .map(|_| ())
            .map_err(|e| format!("切到浏览器窗口失败：{e}"))
    }

    /// 这一帧已经送出去了：让 Chrome 发下一帧。
    pub async fn ack(&self, ack_id: i64) {
        let _ = self
            .page
            .execute(ScreencastFrameAckParams::new(ack_id))
            .await;
    }

    pub async fn info(&self) -> PageInfo {
        match self
            .browser
            .execute(
                GetTargetInfoParams::builder()
                    .target_id(TargetId::from(self.target_id.clone()))
                    .build(),
            )
            .await
        {
            Ok(resp) => PageInfo {
                url: resp.result.target_info.url.clone(),
                title: resp.result.target_info.title.clone(),
            },
            Err(_) => PageInfo::default(),
        }
    }

    /// 整个浏览器的 target（所有会话的都在里面，调用方按名册挑）。
    pub async fn targets(&self) -> Result<Vec<TargetSummary>, String> {
        let resp = self
            .browser
            .execute(GetTargetsParams::default())
            .await
            .map_err(|e| format!("列出标签页失败：{e}"))?;
        Ok(resp
            .result
            .target_infos
            .iter()
            .map(|t| TargetSummary {
                id: t.target_id.inner().to_string(),
                kind: t.r#type.clone(),
                url: t.url.clone(),
                title: t.title.clone(),
                opener: t.opener_id.as_ref().map(|o| o.inner().to_string()),
            })
            .collect())
    }

    /// 转发一次用户输入。坐标是页面视口的 CSS 像素（客户端按帧元数据换算）。
    ///
    /// - `{type:"mouse", action:"move"|"down"|"up"|"click", x, y, button?, buttons?, clickCount?, modifiers?}`
    ///   `buttons`：此刻按着的键（DOM `MouseEvent.buttons` 位：左 1、右 2、中 4）。拖动时的
    ///   `move` 要带上，不然页面当成悬停，拖选文字、拖滑块都不动。
    /// - `{type:"wheel", x, y, deltaX, deltaY, modifiers?}`
    /// - `{type:"key", action:"down"|"up"|"press", key, modifiers?}`（`key` 用 DOM 键名：`Enter`、`a`）
    /// - `{type:"text", text}`：直接插入文字（输入法上屏、粘贴）
    /// - `{type:"select", index}`：把上一次点开的 `<select>` 设成第 `index` 项（见下）
    ///
    /// `modifiers`：`["Alt","Control","Meta","Shift"]` 的子集。
    ///
    /// 回值平时是 `{}`，两种情况带东西：
    /// - 按下落在单选 `<select>` 上：原生下拉弹层画在页面之外，screencast 和截图里都看不见，
    ///   点开了只会隐形地吃掉后面的按键。所以不把这次按下发给页面，回
    ///   `{select:{x,y,width,height,selectedIndex,options:[{label,disabled,group}]}}`，
    ///   由客户端画菜单，选好了再发 `{type:"select", index}`。
    /// - ⌘/Ctrl+C、⌘/Ctrl+X：回 `{copied: "选中的文字"}`，客户端写进自己那台机器的剪贴板
    ///   （页面的剪贴板在浏览器那台机器上，用户拿不到）。
    pub async fn input(&self, event: &Value) -> Result<Value, String> {
        let kind = event.get("type").and_then(Value::as_str).unwrap_or("");
        let modifiers = modifier_bits(event.get("modifiers"));
        match kind {
            "mouse" => {
                let (x, y) = point(event)?;
                let button = mouse_button(event.get("button").and_then(Value::as_str))?;
                let buttons = event.get("buttons").and_then(Value::as_i64);
                let clicks = event.get("clickCount").and_then(Value::as_i64).unwrap_or(1);
                let action = event
                    .get("action")
                    .and_then(Value::as_str)
                    .unwrap_or("click");
                if matches!(action, "down" | "click") && button == MouseButton::Left {
                    if let Some(select) = self.select_at(x, y).await {
                        self.swallow_up.store(action == "down", Ordering::Relaxed);
                        return Ok(json!({ "select": select }));
                    }
                }
                if action == "up" && self.swallow_up.swap(false, Ordering::Relaxed) {
                    return Ok(json!({}));
                }
                let phases: &[DispatchMouseEventType] = match action {
                    "move" => &[DispatchMouseEventType::MouseMoved],
                    "down" => &[DispatchMouseEventType::MousePressed],
                    "up" => &[DispatchMouseEventType::MouseReleased],
                    "click" => &[
                        DispatchMouseEventType::MouseMoved,
                        DispatchMouseEventType::MousePressed,
                        DispatchMouseEventType::MouseReleased,
                    ],
                    other => return Err(format!("不认识的鼠标动作：{other}")),
                };
                for phase in phases {
                    let moving = *phase == DispatchMouseEventType::MouseMoved;
                    // 移动时的「哪个键」取按着的那个：拖动是「按着左键移动」，不是悬停。
                    let held = buttons.map_or(MouseButton::None, held_button);
                    let mut params = DispatchMouseEventParams::builder()
                        .r#type(phase.clone())
                        .x(x)
                        .y(y)
                        .modifiers(modifiers)
                        .button(if moving { held } else { button.clone() })
                        .click_count(if moving { 0 } else { clicks })
                        .build()
                        .map_err(|e| e.to_string())?;
                    params.buttons = buttons;
                    self.dispatch(params).await?;
                }
                Ok(json!({}))
            }
            "wheel" => {
                let (x, y) = point(event)?;
                let dx = event.get("deltaX").and_then(Value::as_f64).unwrap_or(0.0);
                let dy = event.get("deltaY").and_then(Value::as_f64).unwrap_or(0.0);
                let params = DispatchMouseEventParams::builder()
                    .r#type(DispatchMouseEventType::MouseWheel)
                    .x(x)
                    .y(y)
                    .delta_x(dx)
                    .delta_y(dy)
                    .modifiers(modifiers)
                    .build()
                    .map_err(|e| e.to_string())?;
                self.dispatch(params).await?;
                Ok(json!({}))
            }
            "key" => {
                let key = event
                    .get("key")
                    .and_then(Value::as_str)
                    .filter(|k| !k.is_empty())
                    .ok_or_else(|| "key 不能为空".to_string())?;
                let action = event
                    .get("action")
                    .and_then(Value::as_str)
                    .unwrap_or("press");
                let phases: &[KeyPhase] = match action {
                    "down" => &[KeyPhase::Down],
                    "up" => &[KeyPhase::Up],
                    "press" => &[KeyPhase::Down, KeyPhase::Up],
                    other => return Err(format!("不认识的按键动作：{other}")),
                };
                // ⌘/Ctrl 编辑快捷键：macOS 上这些由系统菜单处理，光发按键页面不动，要带
                // `commands` 让 Blink 直接执行。复制 / 剪切先把选中的文字取出来带回去。
                let command = editing_command(key, modifiers);
                let copied = match command {
                    Some("copy" | "cut") => self.selected_text().await,
                    _ => None,
                };
                for phase in phases {
                    let mut params = key_event(key, modifiers, *phase)?;
                    if *phase == KeyPhase::Down {
                        if let Some(command) = command {
                            params.commands = Some(vec![command.to_string()]);
                        }
                    }
                    self.page.execute(params).await.map_err(|e| e.to_string())?;
                }
                Ok(match copied {
                    Some(text) if !text.is_empty() => json!({ "copied": text }),
                    _ => json!({}),
                })
            }
            "text" => {
                let text = event.get("text").and_then(Value::as_str).unwrap_or("");
                if text.is_empty() {
                    return Ok(json!({}));
                }
                self.page
                    .execute(InsertTextParams::new(text))
                    .await
                    .map_err(|e| e.to_string())?;
                Ok(json!({}))
            }
            "select" => {
                let index = event
                    .get("index")
                    .and_then(Value::as_i64)
                    .filter(|i| *i >= 0)
                    .ok_or_else(|| "index 必须是非负整数".to_string())?;
                let done = self.eval(&format!("({CHOOSE_SELECT_JS})({index})")).await?;
                if done.as_bool() != Some(true) {
                    return Err("下拉框已经不在页面上了".into());
                }
                Ok(json!({}))
            }
            other => Err(format!("不认识的输入类型：{other}")),
        }
    }

    /// `(x, y)` 处是不是一个能点开的单选 `<select>`：是就记下它、回选项列表。
    async fn select_at(&self, x: f64, y: f64) -> Option<Value> {
        let found = self
            .eval(&format!("({PROBE_SELECT_JS})({x}, {y})"))
            .await
            .ok()?;
        found.is_object().then_some(found)
    }

    /// 当前选中的文字：输入框里的选区优先，否则页面选区。
    async fn selected_text(&self) -> Option<String> {
        self.eval(SELECTED_TEXT_JS)
            .await
            .ok()?
            .as_str()
            .map(str::to_string)
    }

    async fn eval(&self, expression: &str) -> Result<Value, String> {
        let result = self
            .page
            .evaluate_expression(expression)
            .await
            .map_err(|e| e.to_string())?;
        Ok(result.value().cloned().unwrap_or(Value::Null))
    }

    async fn dispatch(&self, params: DispatchMouseEventParams) -> Result<(), String> {
        self.page
            .execute(params)
            .await
            .map(|_| ())
            .map_err(|e| e.to_string())
    }

    /// 地址栏 / 后退 / 前进 / 刷新 / 强制重新加载（`hard_reload`：绕过缓存）。
    pub async fn navigate(&self, request: &Value) -> Result<(), String> {
        let back = match nav_action(request)? {
            NavAction::Url(url) => {
                let url = address_bar_url(&url)?;
                // chromiumoxide 把 Page.navigate 挂到「页面加载完」才回，而这条旁路连接挂上的页
                // 收不到它等的生命周期事件，会一直等到超时。地址栏不需要等加载完——用户在画面
                // 里看得到——所以放到后台发出去就回。
                let page = self.page.clone();
                tokio::spawn(async move {
                    let _ = tokio::time::timeout(
                        Duration::from_secs(30),
                        page.execute(NavigateParams::new(url)),
                    )
                    .await;
                });
                return Ok(());
            }
            // hard = 强制重新加载：绕过缓存（和 Shift+刷新一样）。
            NavAction::Reload { hard } => {
                return self
                    .page
                    .execute(reload_params(hard))
                    .await
                    .map(|_| ())
                    .map_err(|e| e.to_string());
            }
            NavAction::Back => true,
            NavAction::Forward => false,
        };
        let history = self
            .page
            .execute(GetNavigationHistoryParams::default())
            .await
            .map_err(|e| e.to_string())?;
        let step: i64 = if back { -1 } else { 1 };
        let index = history.result.current_index + step;
        let entry = usize::try_from(index)
            .ok()
            .and_then(|i| history.result.entries.get(i))
            .ok_or_else(|| {
                if back {
                    "已经是第一页".to_string()
                } else {
                    "已经是最后一页".to_string()
                }
            })?;
        self.page
            .execute(NavigateToHistoryEntryParams::new(entry.id))
            .await
            .map(|_| ())
            .map_err(|e| e.to_string())
    }

    /// 停推画面、断开自己这条连接。页和浏览器都留着。
    pub async fn close(self) {
        let _ = self.page.execute(StopScreencastParams::default()).await;
    }
}

impl Drop for View {
    /// 直接丢掉（比如网关连接断了、任务被中止）也要断开这条 CDP 连接。
    fn drop(&mut self) {
        self.handler.abort();
    }
}

/// 画面流。`next` 为 `None` 表示页没了或连接断了。
pub struct Frames {
    events: EventStream<EventScreencastFrame>,
}

impl Frames {
    pub async fn next(&mut self) -> Option<Frame> {
        let ev = self.events.next().await?;
        let m = &ev.metadata;
        Some(Frame {
            data: AsRef::<str>::as_ref(&ev.data).to_string(),
            device_width: m.device_width,
            device_height: m.device_height,
            page_scale_factor: m.page_scale_factor,
            offset_top: m.offset_top,
            scroll_x: m.scroll_offset_x,
            scroll_y: m.scroll_offset_y,
            ack_id: ev.session_id,
        })
    }
}

/// 每页一把「补静止帧」的锁（进程内：看画面的 View 都开在网关进程里）。没人在等的锁顺手清掉。
fn still_lock(target_id: &str) -> Arc<tokio::sync::Mutex<()>> {
    static LOCKS: LazyLock<Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>> =
        LazyLock::new(Default::default);
    let mut locks = LOCKS.lock().unwrap();
    locks.retain(|_, lock| Arc::strong_count(lock) > 1);
    locks.entry(target_id.to_string()).or_default().clone()
}

/// `navigate` 请求要做的事：地址栏 / 刷新（`hard` = 绕过缓存）/ 后退 / 前进。
#[derive(Debug, PartialEq)]
enum NavAction {
    Url(String),
    Reload { hard: bool },
    Back,
    Forward,
}

/// 解析 `navigate` 请求：有 `url` 走地址栏，否则按 `action` 分发。
fn nav_action(request: &Value) -> Result<NavAction, String> {
    if let Some(url) = request.get("url").and_then(Value::as_str) {
        return Ok(NavAction::Url(url.to_string()));
    }
    match request.get("action").and_then(Value::as_str).unwrap_or("") {
        "reload" => Ok(NavAction::Reload { hard: false }),
        "hard_reload" => Ok(NavAction::Reload { hard: true }),
        "back" => Ok(NavAction::Back),
        "forward" => Ok(NavAction::Forward),
        other => Err(format!(
            "navigate 需要 url 或 action（back / forward / reload / hard_reload）：{other}"
        )),
    }
}

/// 刷新页面的 CDP 参数：`hard` = 强制重新加载（绕过缓存，和 Shift+刷新一样）。
fn reload_params(hard: bool) -> ReloadParams {
    if hard {
        ReloadParams::builder().ignore_cache(true).build()
    } else {
        ReloadParams::default()
    }
}

/// 地址栏：没写协议的补 `https://`；只放行 http / https / about / data / file。
/// 像不像网址：带协议（`https://`、`about:` 这类认得的）、本机、IP，或者主机名里有点、
/// 最后一段是字母（`douyin.com`、`例子.中国`）。有空白、没有点的词（`抖音`）都不算。
/// 没有后缀名单：`node.js` 会被当成网址，和老一点的浏览器一样。
fn looks_like_url(raw: &str) -> bool {
    const SCHEMES: &[&str] = &[
        "http",
        "https",
        "about",
        "data",
        "file",
        "javascript",
        "vbscript",
        "chrome",
        "blob",
        "view-source",
        "ftp",
        "ws",
        "wss",
        "mailto",
    ];
    if raw.contains("://") {
        return true;
    }
    if let Some((scheme, _)) = raw.split_once(':') {
        if SCHEMES.contains(&scheme.to_ascii_lowercase().as_str()) {
            return true;
        }
    }
    if raw.chars().any(char::is_whitespace) {
        return false;
    }
    if raw.starts_with('[') {
        return true;
    }
    let authority = raw.split(['/', '?', '#']).next().unwrap_or("");
    let (host, port) = match authority.split_once(':') {
        Some((host, port)) => (host, Some(port)),
        None => (authority, None),
    };
    if port.is_some_and(|p| p.is_empty() || !p.chars().all(|c| c.is_ascii_digit())) {
        return false;
    }
    let host = host.to_lowercase();
    if host == "localhost"
        || host.ends_with(".localhost")
        || host.parse::<std::net::IpAddr>().is_ok()
    {
        return true;
    }
    let labels: Vec<&str> = host.split('.').collect();
    labels.len() >= 2
        && labels.iter().all(|l| !l.is_empty())
        && labels
            .last()
            .is_some_and(|tld| tld.chars().count() >= 2 && tld.chars().all(char::is_alphabetic))
}

/// 搜索地址：搜索词按 UTF-8 百分号编码，空格变 `+`。
fn search_url(query: &str) -> String {
    let mut out = String::from(SEARCH_URL);
    for byte in query
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .bytes()
    {
        match byte {
            b' ' => out.push('+'),
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char)
            }
            other => out.push_str(&format!("%{other:02X}")),
        }
    }
    out
}

/// 没写协议时补哪个：本机和内网地址（`localhost`、`127.0.0.1`、`192.168.x.x`…）补 http——
/// 本地开发服务几乎都不带证书，真浏览器也是这么补的；其余补 https。
fn default_scheme(raw: &str) -> &'static str {
    let authority = raw.split(['/', '?', '#']).next().unwrap_or("");
    let host = match authority.strip_prefix('[') {
        Some(v6) => v6.split(']').next().unwrap_or(""),
        None => authority.split(':').next().unwrap_or(""),
    };
    let host = host.to_ascii_lowercase();
    let local = host == "localhost"
        || host.ends_with(".localhost")
        || match host.parse::<std::net::IpAddr>() {
            Ok(std::net::IpAddr::V4(ip)) => {
                ip.is_loopback() || ip.is_private() || ip.is_unspecified()
            }
            Ok(std::net::IpAddr::V6(ip)) => ip.is_loopback(),
            Err(_) => false,
        };
    if local {
        "http"
    } else {
        "https"
    }
}

/// 地址栏里不像网址的输入拿去搜（和真浏览器的地址栏一样）。
const SEARCH_URL: &str = "https://www.google.com/search?q=";

/// 地址栏输入 → 要打开的地址。像网址的补协议（见 [`default_scheme`]），不像的拿去搜索
/// （[`looks_like_url`]）；`?` 开头强制搜索。带了协议的只放行 http / https / about / data / file。
pub fn address_bar_url(raw: &str) -> Result<String, String> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Err("url 不能为空".into());
    }
    if let Some(query) = raw.strip_prefix('?') {
        let query = query.trim();
        if query.is_empty() {
            return Err("搜索词不能为空".into());
        }
        return Ok(search_url(query));
    }
    if !looks_like_url(raw) {
        return Ok(search_url(raw));
    }
    let with_scheme = match raw.split_once(':') {
        // `[::1]:8080`：方括号里是 IPv6 主机。
        _ if raw.starts_with('[') => format!("{}://{raw}", default_scheme(raw)),
        Some((scheme, _))
            if !scheme.is_empty()
                && scheme
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c))
                && !raw.contains("://")
                && !matches!(scheme, "about" | "data") =>
        {
            // `localhost:3000`、`example.com:8080/x` 这种：冒号前是主机，不是协议。
            if raw[scheme.len() + 1..].starts_with(|c: char| c.is_ascii_digit()) {
                format!("{}://{raw}", default_scheme(raw))
            } else {
                raw.to_string()
            }
        }
        Some(_) => raw.to_string(),
        None => format!("{}://{raw}", default_scheme(raw)),
    };
    let scheme = with_scheme
        .split_once(':')
        .map(|(s, _)| s.to_ascii_lowercase())
        .unwrap_or_default();
    match scheme.as_str() {
        "http" | "https" | "about" | "data" | "file" => Ok(with_scheme),
        other => Err(format!("不支持的地址协议：{other}")),
    }
}

/// 点到的单选 `<select>`：记在页面上（下次 `select` 输入用），回位置与选项。多选、
/// 列表样式（`size > 1`）、禁用的不拦：它们没有弹层，照常点。
const PROBE_SELECT_JS: &str = r#"(x, y) => {
  const hit = document.elementFromPoint(x, y);
  const s = hit && hit.closest ? hit.closest('select') : null;
  if (!s || s.multiple || s.size > 1 || s.disabled) return null;
  s.focus();
  globalThis.__dockPickedSelect = s;
  const r = s.getBoundingClientRect();
  return {
    x: r.left, y: r.top, width: r.width, height: r.height,
    selectedIndex: s.selectedIndex,
    options: Array.from(s.options).map((o) => {
      const g = o.parentElement && o.parentElement.tagName === 'OPTGROUP' ? o.parentElement : null;
      return { label: o.label || o.text, disabled: o.disabled || !!(g && g.disabled), group: g ? g.label : null };
    }),
  };
}"#;

/// 把记下的 `<select>` 设成第 `i` 项，照用户亲手选那样发 `input` / `change`。
/// 取出就清掉：一次点开只认一次选择，迟到的 `select` 不会打到旧控件上（导航后页面的
/// `globalThis` 本来就换了）。
const CHOOSE_SELECT_JS: &str = r#"(i) => {
  const s = globalThis.__dockPickedSelect;
  globalThis.__dockPickedSelect = null;
  if (!s || !s.isConnected || i >= s.options.length) return false;
  s.focus();
  if (s.selectedIndex !== i) {
    s.selectedIndex = i;
    s.dispatchEvent(new Event('input', { bubbles: true }));
    s.dispatchEvent(new Event('change', { bubbles: true }));
  }
  return true;
}"#;

const SELECTED_TEXT_JS: &str = r#"(() => {
  const a = document.activeElement;
  if (a && (a.tagName === 'INPUT' || a.tagName === 'TEXTAREA') && typeof a.selectionStart === 'number') {
    return a.value.slice(a.selectionStart, a.selectionEnd);
  }
  return String(getSelection());
})()"#;

/// ⌘ 或 Ctrl（不带 Alt）加字母的编辑快捷键 → Blink 编辑命令名。
fn editing_command(key: &str, modifiers: i64) -> Option<&'static str> {
    const ALT: i64 = 1;
    const CTRL: i64 = 2;
    const META: i64 = 4;
    const SHIFT: i64 = 8;
    if modifiers & (CTRL | META) == 0 || modifiers & ALT != 0 {
        return None;
    }
    let shift = modifiers & SHIFT != 0;
    match (key.to_ascii_lowercase().as_str(), shift) {
        ("a", false) => Some("selectAll"),
        ("c", false) => Some("copy"),
        ("x", false) => Some("cut"),
        ("z", false) => Some("undo"),
        ("z", true) | ("y", false) => Some("redo"),
        _ => None,
    }
}

/// 按着的键（`buttons` 位）里挑一个当 `button`：左 > 右 > 中。
fn held_button(buttons: i64) -> MouseButton {
    if buttons & 1 != 0 {
        MouseButton::Left
    } else if buttons & 2 != 0 {
        MouseButton::Right
    } else if buttons & 4 != 0 {
        MouseButton::Middle
    } else {
        MouseButton::None
    }
}

fn point(event: &Value) -> Result<(f64, f64), String> {
    let x = event.get("x").and_then(Value::as_f64);
    let y = event.get("y").and_then(Value::as_f64);
    match (x, y) {
        (Some(x), Some(y)) if x.is_finite() && y.is_finite() => Ok((x, y)),
        _ => Err("需要数字 x、y".into()),
    }
}

fn mouse_button(name: Option<&str>) -> Result<MouseButton, String> {
    match name.unwrap_or("left") {
        "left" => Ok(MouseButton::Left),
        "middle" => Ok(MouseButton::Middle),
        "right" => Ok(MouseButton::Right),
        "none" => Ok(MouseButton::None),
        other => Err(format!("不认识的鼠标键：{other}")),
    }
}

/// `["Alt","Control","Meta","Shift"]` → CDP 位域（Alt=1 Ctrl=2 Meta=4 Shift=8）。
pub fn modifier_bits(list: Option<&Value>) -> i64 {
    list.and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(|m| match m {
            "Alt" => 1,
            "Control" => 2,
            "Meta" => 4,
            "Shift" => 8,
            _ => 0,
        })
        .fold(0, |acc, bit| acc | bit)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn editing_shortcuts_map_to_blink_commands() {
        let meta = modifier_bits(Some(&json!(["Meta"])));
        let ctrl = modifier_bits(Some(&json!(["Control"])));
        let meta_shift = modifier_bits(Some(&json!(["Meta", "Shift"])));
        let ctrl_alt = modifier_bits(Some(&json!(["Control", "Alt"])));
        assert_eq!(editing_command("a", meta), Some("selectAll"));
        assert_eq!(editing_command("A", ctrl), Some("selectAll"));
        assert_eq!(editing_command("c", meta), Some("copy"));
        assert_eq!(editing_command("x", ctrl), Some("cut"));
        assert_eq!(editing_command("z", meta), Some("undo"));
        assert_eq!(editing_command("z", meta_shift), Some("redo"));
        assert_eq!(editing_command("y", ctrl), Some("redo"));
        // 没有 ⌘/Ctrl、带 Alt、或不是编辑键：照常发按键。
        assert_eq!(editing_command("a", 0), None);
        assert_eq!(editing_command("a", ctrl_alt), None);
        assert_eq!(editing_command("v", meta), None);
        assert_eq!(editing_command("Enter", meta), None);
    }

    #[test]
    fn held_button_prefers_left() {
        assert_eq!(held_button(0), MouseButton::None);
        assert_eq!(held_button(1), MouseButton::Left);
        assert_eq!(held_button(2), MouseButton::Right);
        assert_eq!(held_button(4), MouseButton::Middle);
        assert_eq!(held_button(3), MouseButton::Left);
    }

    #[test]
    fn modifiers_fold_into_cdp_bits() {
        assert_eq!(modifier_bits(None), 0);
        assert_eq!(modifier_bits(Some(&json!(["Control", "Shift"]))), 10);
        assert_eq!(modifier_bits(Some(&json!(["Meta", "Nope"]))), 4);
    }

    #[test]
    fn address_bar_fills_scheme_and_refuses_script_urls() {
        assert_eq!(
            address_bar_url("example.com").unwrap(),
            "https://example.com"
        );
        // 本机 / 内网补 http（本地开发服务不带证书），别的补 https。
        assert_eq!(
            address_bar_url(" localhost:3000/x ").unwrap(),
            "http://localhost:3000/x"
        );
        assert_eq!(
            address_bar_url("127.0.0.1:8765/child.html").unwrap(),
            "http://127.0.0.1:8765/child.html"
        );
        assert_eq!(
            address_bar_url("192.168.1.8").unwrap(),
            "http://192.168.1.8"
        );
        assert_eq!(address_bar_url("[::1]:8080").unwrap(), "http://[::1]:8080");
        assert_eq!(address_bar_url("8.8.8.8").unwrap(), "https://8.8.8.8");
        assert_eq!(
            address_bar_url("localhost.example.com").unwrap(),
            "https://localhost.example.com"
        );
        assert_eq!(address_bar_url("http://a.test").unwrap(), "http://a.test");
        assert_eq!(address_bar_url("about:blank").unwrap(), "about:blank");
        assert!(address_bar_url("data:text/html,<p>x</p>").is_ok());
        assert!(address_bar_url("javascript:alert(1)").is_err());
        assert!(address_bar_url("chrome://settings").is_err());
        assert!(address_bar_url("  ").is_err());
    }

    /// 不像网址的输入拿去搜索（和真浏览器的地址栏一样），像网址的照旧补协议打开。
    #[test]
    fn address_bar_searches_what_is_not_a_url() {
        let search = |q: &str| format!("https://www.google.com/search?q={q}");
        assert_eq!(
            address_bar_url("抖音").unwrap(),
            search("%E6%8A%96%E9%9F%B3")
        );
        assert_eq!(
            address_bar_url(" rust async book ").unwrap(),
            search("rust+async+book")
        );
        assert_eq!(address_bar_url("1.5 + 2?").unwrap(), search("1.5+%2B+2%3F"));
        assert_eq!(
            address_bar_url("c++:tutorial").unwrap(),
            search("c%2B%2B%3Atutorial")
        );
        // 以 ? 开头强制搜索（Chrome 同款），哪怕后面像网址。
        assert_eq!(
            address_bar_url("?douyin.com").unwrap(),
            search("douyin.com")
        );
        assert!(address_bar_url("?  ").is_err());
        // 像网址的：有点和字母后缀、本机、IP、带协议。
        assert_eq!(address_bar_url("douyin.com").unwrap(), "https://douyin.com");
        assert_eq!(
            address_bar_url("www.douyin.com/search/抖音").unwrap(),
            "https://www.douyin.com/search/抖音"
        );
        assert_eq!(address_bar_url("例子.中国").unwrap(), "https://例子.中国");
        assert_eq!(address_bar_url("localhost").unwrap(), "http://localhost");
        assert_eq!(
            address_bar_url("10.0.0.2:8080").unwrap(),
            "http://10.0.0.2:8080"
        );
        // 带了协议的照旧校验，不会被当成搜索词放过。
        assert!(address_bar_url("javascript:alert(1)").is_err());
    }

    #[test]
    fn point_and_button_validate() {
        assert_eq!(point(&json!({"x": 1, "y": 2.5})).unwrap(), (1.0, 2.5));
        assert!(point(&json!({"x": 1})).is_err());
        assert!(mouse_button(Some("thumb")).is_err());
        assert!(matches!(mouse_button(None), Ok(MouseButton::Left)));
    }

    #[tokio::test]
    async fn attach_without_browser_is_a_clear_error() {
        let home = tempfile::tempdir().unwrap();
        let _env = dock_base::test_env::scoped().set("DOCK_HOME", home.path());
        let err = View::attach("nope").await.err().unwrap();
        assert_eq!(err, "浏览器没有在运行");
    }

    /// 强制重新加载要绕过缓存（Shift+刷新）；普通刷新不动缓存。
    #[test]
    fn hard_reload_ignores_the_cache() {
        assert_eq!(reload_params(false).ignore_cache, None);
        assert_eq!(reload_params(true).ignore_cache, Some(true));
    }

    /// navigate 的分发：`hard_reload` 走绕过缓存的刷新，不认识的 action 报错。
    #[test]
    fn navigate_dispatches_hard_reload() {
        assert_eq!(
            nav_action(&json!({ "action": "hard_reload" })),
            Ok(NavAction::Reload { hard: true })
        );
        assert_eq!(
            nav_action(&json!({ "action": "reload" })),
            Ok(NavAction::Reload { hard: false })
        );
        assert_eq!(
            nav_action(&json!({ "action": "back" })),
            Ok(NavAction::Back)
        );
        assert_eq!(
            nav_action(&json!({ "url": "example.com", "action": "hard_reload" })),
            Ok(NavAction::Url("example.com".into()))
        );
        let err = nav_action(&json!({ "action": "shift_reload" })).unwrap_err();
        assert!(err.contains("hard_reload"), "{err}");
    }
}
