//! `browser/view/*`：看某个会话正在用的浏览器标签页，并能接手操作。
//!
//! - `browser/view/open { threadId?, url?, viewport?, quality?, maxWidth?, maxHeight?, crisp? }` →
//!   `{ viewId, threadId, targetId, url, title, tabs, headed, crisp }`。之后这条连接收 `browser/view/frame` /
//!   `status` / `closed` 推送。会话还没有标签页时带 `url` 就替它开一页（经浏览器 MCP，
//!   记在这个会话名下，agent 接着能用）；`viewport { width?, height?, deviceScaleFactor? }`
//!   只定这个画面的静止帧按几倍截，**不改页面尺寸**（见下「页面尺寸」）。
//! - `browser/view/resize { viewId, width?, height?, deviceScaleFactor? }`：用户在画面里改页面
//!   尺寸（带宽高），或只是画面显示的大小变了、换个倍数截静止帧（只带 `deviceScaleFactor`）。
//! - `browser/view/input { viewId, event }`：用户的鼠标、滚轮、按键、文字、下拉选择（见
//!   [`dock_browser::view::View::input`]）→ `{ ok, select?, copied? }`：按下落在 `<select>`
//!   上回选项列表（原生弹层画不进画面，客户端自己画菜单），⌘/Ctrl+C / X 回复制的文字。
//! - `browser/view/focus { viewId }`：有头浏览器把窗口切到最前。
//! - `browser/view/navigate { viewId, url? | action? }`：地址栏 / back / forward / reload。
//! - `browser/view/tab { viewId, action: "switch"|"close"|"new", targetId?, url? }`：标签栏。
//!   经浏览器 MCP 的 `browser_tabs`（以这页的身份）：用户和 agent 共用一个浏览器，面板切到
//!   哪页，agent 接着就在哪页操作。
//! - `browser/view/close { viewId }`；连接断开时自动全关。
//!
//! 标签栏：`tabs` = `[{ targetId, url, title, active }]`，按名册里的顺序（和 `browser_tabs`
//! 的序号一致）。变了推 `browser/view/tabs`。页面自己开的新页（`target=_blank`、
//! `window.open`）要浏览器 MCP 收进会话（见 `ConnectedSession::sync_targets`）才进名册：
//! agent 没在调用时，这里看到有没收的就以这页的身份调一次 `browser_tabs` 催它收。
//!
//! 标签页来自浏览器 MCP 写的运行时名册（`dock_browser::registry`）：按页的会话身份
//! （[`dock_spine::mcp_session_key`]，和 MCP 客户端带给服务端的是同一个）找到这个
//! 会话的活动标签页。agent 切了标签页，画面跟着切；会话的标签页都关了，推 `closed`。
//!
//! 页面尺寸：默认是浏览器 MCP 给每页套的笔记本大小（`dock_browser::session::DEFAULT_VIEWPORT`），
//! agent 和所有画面看到的是同一页、同一尺寸。同一页可能同时有好几个画面在看（GUI 的面板、
//! Spatial 画布卡、拖出去的独立窗口，各是一条连接或一个视图）：
//! - 只有 `resize` 带宽高（用户在某个画面里改尺寸）才改页面，记进全网关共用的一份
//!   （[`SHARED_SIZES`]，按会话、按标签页），最后改的算；别的画面按帧的宽高缩放显示，不去改回来。
//! - `open` 不改尺寸：新开一个画面不会把别人定的尺寸挤掉。以前每个画面按自己的面板大小定尺寸、
//!   各自隔 1.5 秒重设一次，两个画面同时开着时页面在两个尺寸之间来回跳。
//! - 改经浏览器 MCP 的 `browser_resize`（[`dock_spine::Mcp::call_as`]），设在 MCP 自己那条
//!   CDP 连接上，面板关了也不回弹。换标签页时新页没有：帧尺寸和定下的对不上就再设一次。
//!
//! 设备像素比不改页面（agent 的截图不变）：每个画面各自按它的倍数补静止帧（[`View::still`]）。
//!
//! 两种画面（`crisp`）：
//! - 清晰：流里的帧只当「画面变了」的信号，推的是按设备像素比截的静止帧（节流，一次只截
//!   一张）。带 `viewport` 的客户端连本机网关时默认（带宽不成问题，Retina 上滚动、打字时
//!   也清楚）。
//! - 省流：推流里的 CSS 像素帧，停下来 [`SETTLE`] 再补一张清晰的。远程网关默认。
//!
//! 有头浏览器（`[browser] headed`，和浏览器 MCP 启动 Chromium 用的是同一个配置）：页面
//! 跟着真窗口走，不按面板改视口；`open` 回 `headed: true`，客户端可以用
//! `browser/view/focus` 把窗口叫到前面。有头的流本来就是设备像素，所以不开清晰画面；
//! 补的静止帧也按原生像素截、不带 `clip.scale`——那会让真窗口按倍数重渲染、一直闪。
//!
//! 视图是**连接级**的：不进会话、不落盘，只活在这条 WebSocket 上。
//!
//! 网关每个请求各开任务跑，这里有两处要按**收到的顺序**来（见 [`BrowserViews::order`]，
//! 在读循环里同步定序）：
//! - 同一会话连发 `open`：最后收到的那个留下。先完成的早已回了 `viewId`，被顶掉时推
//!   `closed { reason: "replaced" }`；晚完成的发现自己不是最新，回 `superseded`。
//! - 同一视图的 `input`：一个做完下一个才发给页面，按下 / 抬起、连打的字不会乱序。

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

use cordis::Context;
use dock_base::config::BROWSER_MCP_SERVER;
use dock_browser::registry;
use dock_browser::view::{Frames, PageInfo, ScreencastOptions, View};
use dock_spine::{mcp_session_key, Mcp, MCP};
use serde_json::{json, Value};
use tokio::sync::{oneshot, Notify};
use tokio::task::JoinHandle;

use crate::handle::GatewayHandle;
use crate::protocol::{self, RpcError};
use crate::threads;
use crate::ws::{OutTx, Outgoing};

/// 多久看一次名册（agent 换没换标签页）和页面地址标题。
const FOLLOW_EVERY: Duration = Duration::from_millis(400);
/// 画面尺寸和期望视口对不上时，最多隔这么久重设一次（agent 整页截图会清掉覆盖）。
const HEAL_EVERY: Duration = Duration::from_millis(1500);
/// 替会话开了页之后，等 MCP 进程把名册写盘的上限。
const REGISTRY_WAIT: Duration = Duration::from_secs(3);
/// 带了 `viewport` 时流里的帧不再额外缩小（无头 screencast 本来就只出 CSS 像素）。
const NATIVE_MAX: i64 = 4096;
/// 画面停下来多久补一张静止帧（[`View::still`]）：无头 screencast 只出 CSS 像素、页面不动时
/// 一帧不推（刚挂上也不推），补这一张静止页面才有画面、Retina 上才清楚。
const SETTLE: Duration = Duration::from_millis(150);
/// 清晰画面：画面变了之后最多等这么久截下一张（节流，不是防抖：连续滚动时照样出帧）。
const CRISP_DELAY: Duration = Duration::from_millis(30);
/// 浏览器 MCP 对没开过页的会话回的错（`dock_browser` 的 `NEED_OPEN`）。
const NO_SESSION_TAB: &str = "has no browser tab yet";
/// 看到页面自己开的新页还没进名册时，最多隔这么久催一次浏览器 MCP 收下。
const ADOPT_EVERY: Duration = Duration::from_millis(1000);
/// 静止帧的 JPEG 质量（它要清楚，比流里的帧高一点）。
const STILL_QUALITY: i64 = 85;

/// 一条连接上开着的视图。丢掉（连接断开）时中止全部推送任务，CDP 连接随 View 一起断。
#[derive(Default)]
pub(crate) struct BrowserViews {
    open: Mutex<HashMap<String, ViewEntry>>,
    /// 每个会话最后收到的那次 `open` 的序号。
    latest_open: Mutex<HashMap<String, u64>>,
    next_open: AtomicU64,
    /// 每个视图最后一个 `input` 的「做完了」信号，下一个先等它。
    last_input: Mutex<HashMap<String, oneshot::Receiver<()>>>,
}

/// 请求在读循环里定下的先后（见 [`BrowserViews::order`]）。
pub(crate) enum Order {
    None,
    Open(u64),
    Input {
        prev: Option<oneshot::Receiver<()>>,
        /// 这一个做完（或失败、被丢掉）时随 drop 通知下一个。
        _done: oneshot::Sender<()>,
    },
}

struct ViewEntry {
    thread_id: String,
    /// 会话身份（[`mcp_session_key`]）：在名册里找它的标签页。
    key: String,
    current: Current,
    task: JoinHandle<()>,
    /// 这页的 ctx：以它的身份调浏览器 MCP（改视口）。
    page: Context,
    /// 这个画面的静止帧按几倍截（客户端的设备像素比 × 显示缩放）。
    scale: ScaleCell,
    /// 改完视口叫推送任务补一张静止帧：从别的连接改视口，screencast 不一定出新帧。
    kick: Arc<Notify>,
    /// 有头浏览器：页面跟着真窗口走，不按面板改视口。
    headed: bool,
}

type Current = Arc<Mutex<Option<Arc<View>>>>;
/// 一个画面的静止帧倍数（`Arc` 让请求和推送任务共用一份）。
type ScaleCell = Arc<Mutex<f64>>;

/// 用户定下的页面尺寸，按会话身份（[`mcp_session_key`]）分：全网关共用一份，所有连接上看
/// 同一页的画面都按它补（见模块文档「页面尺寸」）。没定过的会话不在里面（页面是默认尺寸）。
static SHARED_SIZES: LazyLock<Mutex<HashMap<String, Sizes>>> = LazyLock::new(Default::default);

/// 这个会话的某个标签页定下的尺寸（没定过回 `None`，页面保持默认尺寸）。
fn shared_size(key: &str, target: &str) -> Option<Size> {
    SHARED_SIZES.lock().unwrap().get(key)?.get(target)
}

/// 每个标签页记住自己的尺寸：切回去还是那个大小；没定过的页用最近一次定的尺寸。
#[derive(Default)]
struct Sizes {
    by_target: HashMap<String, Size>,
    last: Option<Size>,
}

impl Sizes {
    /// 记下这个标签页定的尺寸（它也是最近一次定的）。
    fn set(&mut self, target: &str, size: Size) {
        self.by_target.insert(target.to_string(), size);
        self.last = Some(size);
    }

    /// 定了一个尺寸：有活动标签页就记在它名下；没有就只记成「最近一次定的」，
    /// 不往 `by_target` 里塞空 key。
    fn record(&mut self, target: Option<&str>, size: Size) {
        match target {
            Some(target) => self.set(target, size),
            None => self.last = Some(size),
        }
    }

    /// 关掉的标签页不再记尺寸：只留名册里还在的。
    fn retain(&mut self, alive: &[String]) {
        self.by_target.retain(|target, _| alive.contains(target));
    }

    /// 只记住这个标签页的尺寸（不改「最近一次定的」）。
    fn remember(&mut self, target: &str, size: Size) {
        self.by_target.insert(target.to_string(), size);
    }

    /// 这个标签页自己的尺寸；它没定过就用最近一次的。
    fn get(&self, target: &str) -> Option<Size> {
        self.by_target.get(target).copied().or(self.last)
    }
}

/// 页面尺寸（CSS 像素）。
#[derive(Clone, Copy, Debug, PartialEq)]
struct Size {
    width: i64,
    height: i64,
}

/// 客户端带来的 `viewport`：宽高（省了就不改页面尺寸）、静止帧倍数（省了就不改），至少带一样。
#[derive(Clone, Copy, Debug, PartialEq)]
struct Viewport {
    size: Option<Size>,
    scale: Option<f64>,
}

impl Drop for BrowserViews {
    fn drop(&mut self) {
        for (_, entry) in self.open.lock().unwrap().drain() {
            entry.task.abort();
        }
    }
}

impl BrowserViews {
    fn view(&self, params: &Value) -> Result<Arc<View>, RpcError> {
        let id = view_id(params)?;
        let current = self
            .open
            .lock()
            .unwrap()
            .get(id)
            .map(|entry| entry.current.clone())
            .ok_or_else(|| RpcError::app("not_found", format!("没有视图 {id}")))?;
        let view = current.lock().unwrap().clone();
        view.ok_or_else(|| RpcError::app("browser_unavailable", "画面正在切换标签页，稍后再试"))
    }

    fn entry_parts(
        &self,
        id: &str,
    ) -> Result<(Context, ScaleCell, Arc<Notify>, bool, String), RpcError> {
        self.open
            .lock()
            .unwrap()
            .get(id)
            .map(|e| {
                (
                    e.page.clone(),
                    e.scale.clone(),
                    e.kick.clone(),
                    e.headed,
                    e.key.clone(),
                )
            })
            .ok_or_else(|| RpcError::app("not_found", format!("没有视图 {id}")))
    }

    fn remove(&self, id: &str) -> Option<ViewEntry> {
        self.last_input.lock().unwrap().remove(id);
        self.open.lock().unwrap().remove(id)
    }

    /// 在连接的读循环里、按收到的顺序同步调用（不能挪进各自的任务里：任务开跑的先后
    /// 不保证）。`open` 记下序号，`input` 排到同一视图上一个输入后面。
    pub(crate) fn order(&self, method: &str, params: &Value) -> Order {
        match method {
            protocol::BROWSER_VIEW_OPEN => {
                let seq = self.next_open.fetch_add(1, Ordering::Relaxed) + 1;
                self.latest_open
                    .lock()
                    .unwrap()
                    .insert(threads::thread_param(params), seq);
                Order::Open(seq)
            }
            // 改视口、输入、标签栏排同一条队：连拖几下分隔线，最后那次一定最后生效；
            // 点了新标签页紧接着敲的字，落在新页上。
            protocol::BROWSER_VIEW_INPUT
            | protocol::BROWSER_VIEW_RESIZE
            | protocol::BROWSER_VIEW_TAB => {
                let Ok(id) = view_id(params) else {
                    return Order::None;
                };
                let (done, next) = oneshot::channel();
                let prev = self.last_input.lock().unwrap().insert(id.to_string(), next);
                Order::Input { prev, _done: done }
            }
            _ => Order::None,
        }
    }
}

pub(crate) fn is_browser_view(method: &str) -> bool {
    matches!(
        method,
        protocol::BROWSER_VIEW_OPEN
            | protocol::BROWSER_VIEW_INPUT
            | protocol::BROWSER_VIEW_NAVIGATE
            | protocol::BROWSER_VIEW_CLOSE
            | protocol::BROWSER_VIEW_RESIZE
            | protocol::BROWSER_VIEW_TAB
            | protocol::BROWSER_VIEW_FOCUS
    )
}

pub(crate) async fn dispatch(
    gateway: &GatewayHandle,
    views: &Arc<BrowserViews>,
    out: &OutTx,
    method: &str,
    params: Value,
    order: Order,
) -> Result<Value, RpcError> {
    match method {
        protocol::BROWSER_VIEW_OPEN => {
            let seq = match order {
                Order::Open(seq) => seq,
                _ => 0,
            };
            open(gateway, views, out, params, seq).await
        }
        protocol::BROWSER_VIEW_INPUT => {
            // 等上一个输入做完；`order` 活到这个分支结束，drop 时放下一个。
            let _order = match order {
                Order::Input { prev, _done } => {
                    if let Some(prev) = prev {
                        let _ = prev.await;
                    }
                    Some(_done)
                }
                _ => None,
            };
            let event = params
                .get("event")
                .filter(|e| e.is_object())
                .ok_or_else(|| RpcError::invalid_params("event is required"))?;
            let extra = views
                .view(&params)?
                .input(event)
                .await
                .map_err(RpcError::invalid_params)?;
            let mut result = json!({ "ok": true });
            if let (Some(out), Some(extra)) = (result.as_object_mut(), extra.as_object()) {
                out.extend(extra.clone());
            }
            Ok(result)
        }
        protocol::BROWSER_VIEW_FOCUS => {
            views
                .view(&params)?
                .bring_to_front()
                .await
                .map_err(|e| RpcError::app("browser_unavailable", e))?;
            Ok(json!({ "ok": true }))
        }
        protocol::BROWSER_VIEW_RESIZE => {
            let _order = match order {
                Order::Input { prev, _done } => {
                    if let Some(prev) = prev {
                        let _ = prev.await;
                    }
                    Some(_done)
                }
                _ => None,
            };
            let id = view_id(&params)?;
            let viewport = parse_viewport(&params)?.ok_or_else(|| {
                RpcError::invalid_params("width and height, or deviceScaleFactor, are required")
            })?;
            let (page, scale, kick, headed, key) = views.entry_parts(id)?;
            if let Some(next) = viewport.scale {
                *scale.lock().unwrap() = next;
            }
            // 有头：页面跟着真窗口，不按面板改视口（静止帧也按原生像素截，见 `Pump::pump`）。
            if let (Some(size), false) = (viewport.size, headed) {
                // 记进共用的那份：别的画面按它补，不会按自己的改回去。切回这个标签页时还是这个大小。
                let target = active_target(&key);
                SHARED_SIZES
                    .lock()
                    .unwrap()
                    .entry(key)
                    .or_default()
                    .record(target.as_deref(), size);
                apply_viewport(&page, size)
                    .await
                    .map_err(|e| RpcError::app("browser_unavailable", e))?;
            }
            kick.notify_one();
            Ok(json!({ "ok": true }))
        }
        protocol::BROWSER_VIEW_TAB => {
            let _order = match order {
                Order::Input { prev, _done } => {
                    if let Some(prev) = prev {
                        let _ = prev.await;
                    }
                    Some(_done)
                }
                _ => None,
            };
            tab(views, &params).await
        }
        protocol::BROWSER_VIEW_NAVIGATE => {
            views
                .view(&params)?
                .navigate(&params)
                .await
                .map_err(RpcError::invalid_params)?;
            Ok(json!({ "ok": true }))
        }
        protocol::BROWSER_VIEW_CLOSE => {
            let id = view_id(&params)?;
            let entry = views
                .remove(id)
                .ok_or_else(|| RpcError::app("not_found", format!("没有视图 {id}")))?;
            entry.task.abort();
            let view = entry.current.lock().unwrap().take();
            if let Some(view) = view.and_then(|v| Arc::try_unwrap(v).ok()) {
                view.close().await;
            }
            Ok(json!({ "ok": true, "viewId": id }))
        }
        _ => Err(RpcError::method_not_found(method)),
    }
}

async fn open(
    gateway: &GatewayHandle,
    views: &Arc<BrowserViews>,
    out: &OutTx,
    params: Value,
    seq: u64,
) -> Result<Value, RpcError> {
    let thread_id = threads::thread_param(&params);
    let page = threads::resolve(gateway, &thread_id)?;
    let key = mcp_session_key(&*page.sessions()?);
    let viewport = parse_viewport(params.get("viewport").unwrap_or(&Value::Null))?;
    let url = params
        .get("url")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let (target, view) = attach_session_tab(&page.ctx, &key, url).await?;
    let headed = dock_base::config::effective_browser_headed();
    // 清晰画面只给跟着面板定视口的客户端（老客户端带 `maxWidth` 要的是限宽小帧），
    // 且默认只在本机网关开：远程按 1 倍帧省流。
    let crisp = params
        .get("crisp")
        .and_then(Value::as_bool)
        .unwrap_or(viewport.is_some() && !gateway.is_remote())
        // 有头浏览器的流本来就是设备像素（Retina 上 2 倍），不用再截静止帧顶替。
        && !headed;
    // 不按这个画面改页面尺寸（模块文档「页面尺寸」）：别人定过这个标签页的尺寸就先套上它
    // （新页、agent 整页截图之后可能没有），第一帧就是那个尺寸；没定过就是默认尺寸，不动。
    // 改不成（MCP 没连上）照样出画面。有头浏览器不改：页面跟着真窗口走。
    if let (Some(size), false) = (shared_size(&key, &target), headed) {
        let _ = apply_viewport(&page.ctx, size).await;
    }
    let mut opts = options(&params);
    if viewport.is_some() {
        if params.get("maxWidth").is_none() {
            opts.max_width = NATIVE_MAX;
        }
        if params.get("maxHeight").is_none() {
            opts.max_height = NATIVE_MAX;
        }
    }
    let info = view.info().await;
    let tabs = match registry::lookup(&key) {
        Some(session) => tab_rows(&session, &view.targets().await.unwrap_or_default()).0,
        None => Vec::new(),
    };
    let frames = view
        .screencast(opts)
        .await
        .map_err(|e| RpcError::app("browser_unavailable", e))?;

    let view_id = uuid::Uuid::new_v4().simple().to_string();
    let current: Current = Arc::new(Mutex::new(Some(Arc::new(view))));
    let scale: ScaleCell = Arc::new(Mutex::new(viewport.and_then(|v| v.scale).unwrap_or(1.0)));
    let kick = Arc::new(Notify::new());
    let pump = Pump {
        view_id: view_id.clone(),
        thread_id: thread_id.clone(),
        key: key.clone(),
        target: target.clone(),
        info: info.clone(),
        opts,
        current: current.clone(),
        out: out.clone(),
        views: Arc::downgrade(views),
        page: page.ctx.clone(),
        scale: scale.clone(),
        healed_at: None,
        kick: kick.clone(),
        tabs: tabs.clone(),
        adopt_at: None,
        crisp,
        headed,
        confirmed: None,
    };
    // 同一条连接对同一个会话只留一个视图，留最后收到的那次 open。查和装在同一把锁里，
    // 两个 open 不会都以为自己是最新的。
    let installed = {
        let mut open = views.open.lock().unwrap();
        let latest = views.latest_open.lock().unwrap().get(&thread_id).copied();
        if seq != 0 && latest.is_some_and(|l| l != seq) {
            Err(current)
        } else {
            let ids: Vec<String> = open
                .iter()
                .filter(|(_, e)| e.thread_id == thread_id)
                .map(|(id, _)| id.clone())
                .collect();
            let stale: Vec<(String, ViewEntry)> = ids
                .into_iter()
                .filter_map(|id| open.remove(&id).map(|e| (id, e)))
                .collect();
            let task = tokio::spawn(pump.run(frames));
            open.insert(
                view_id.clone(),
                ViewEntry {
                    thread_id: thread_id.clone(),
                    key,
                    current,
                    task,
                    page: page.ctx.clone(),
                    scale,
                    kick,
                    headed,
                },
            );
            Ok(stale)
        }
    };
    let stale = match installed {
        Ok(stale) => stale,
        Err(current) => {
            // 开到一半又来了更新的 open：这个作废，CDP 连接关掉。
            let view = current.lock().unwrap().take();
            if let Some(view) = view.and_then(|v| Arc::try_unwrap(v).ok()) {
                view.close().await;
            }
            return Err(RpcError::app(
                "superseded",
                "同一会话又开了一个画面，这个作废",
            ));
        }
    };
    for (id, entry) in stale {
        entry.task.abort();
        views.last_input.lock().unwrap().remove(&id);
        // 它的 viewId 早回给客户端了：告诉它这个视图没了。
        let _ = out.send(Outgoing::Text(
            json!({
                "method": protocol::BROWSER_VIEW_CLOSED,
                "params": { "viewId": id, "threadId": thread_id, "reason": "replaced" }
            })
            .to_string(),
        ));
    }
    Ok(json!({
        "viewId": view_id,
        "threadId": thread_id,
        "targetId": target,
        "url": info.url,
        "title": info.title,
        "tabs": tabs,
        "headed": headed,
        "crisp": crisp,
    }))
}

/// `browser/view/tab`：以这页的身份调浏览器 MCP 的 `browser_tabs`（关最后一页调
/// `browser_close`）。序号按名册现在的顺序现查（和 `browser_tabs` 的一致）；画面、标签栏由
/// 推送任务下一拍跟上。
async fn tab(views: &BrowserViews, params: &Value) -> Result<Value, RpcError> {
    let id = view_id(params)?;
    let (page, key) = views
        .open
        .lock()
        .unwrap()
        .get(id)
        .map(|e| (e.page.clone(), e.key.clone()))
        .ok_or_else(|| RpcError::app("not_found", format!("没有视图 {id}")))?;
    let action = params.get("action").and_then(Value::as_str).unwrap_or("");
    // 这一页在名册里的序号和会话一共几页（序号和 `browser_tabs` 的一致）。
    let position = || -> Result<(usize, usize), RpcError> {
        let target = params
            .get("targetId")
            .and_then(Value::as_str)
            .ok_or_else(|| RpcError::invalid_params("targetId is required"))?;
        registry::lookup(&key)
            .and_then(|tabs| {
                let at = tabs.targets.iter().position(|t| t == target)?;
                Some((at, tabs.targets.len()))
            })
            .ok_or_else(|| RpcError::app("not_found", "这个标签页已经不在了"))
    };
    let (tool, args) = match action {
        "switch" => (
            "browser_tabs",
            json!({ "action": "switch", "index": position()?.0 }),
        ),
        // 关最后一页 = 关掉这个会话的浏览器页（同 agent 的 `browser_close`）：`browser_tabs`
        // 不让关最后一页。之后推送任务推 `closed { reason: "no_tab" }`，面板回到「还没打开网页」。
        "close" => match position()? {
            (_, 1) => ("browser_close", json!({})),
            (index, _) => ("browser_tabs", json!({ "action": "close", "index": index })),
        },
        "new" => {
            let url = match params.get("url").and_then(Value::as_str).map(str::trim) {
                Some(raw) if !raw.is_empty() => {
                    dock_browser::view::address_bar_url(raw).map_err(RpcError::invalid_params)?
                }
                _ => "about:blank".to_string(),
            };
            ("browser_tabs", json!({ "action": "new", "url": url }))
        }
        other => {
            return Err(RpcError::invalid_params(format!(
                "action 只能是 switch / close / new，收到 {other:?}"
            )))
        }
    };
    let out = mcp(&page)
        .map_err(|e| RpcError::app("browser_unavailable", e))?
        .call_as(&page, BROWSER_MCP_SERVER, tool, args)
        .await
        .map_err(|e| RpcError::app("browser_unavailable", e))?;
    if out.is_error {
        return Err(RpcError::app("tab_failed", out.content));
    }
    Ok(json!({ "ok": true }))
}

/// 会话的标签栏：名册里的顺序配上 Chrome 里的地址标题；另回有没有「页面自己开了、还没收进
/// 会话」的页（opener 是本会话的页）。名册里有、Chrome 里已经没了的页不列。
fn tab_rows(
    session: &registry::SessionTabs,
    targets: &[dock_browser::view::TargetSummary],
) -> (Vec<Value>, bool) {
    let rows = session
        .targets
        .iter()
        .filter_map(|id| targets.iter().find(|t| &t.id == id))
        .map(|t| {
            json!({
                "targetId": t.id,
                "url": t.url,
                "title": t.title,
                "active": session.active.as_ref() == Some(&t.id),
            })
        })
        .collect();
    let unadopted = targets.iter().any(|t| {
        t.kind == "page"
            && !session.targets.contains(&t.id)
            && t.opener
                .as_ref()
                .is_some_and(|o| session.targets.contains(o))
    });
    (rows, unadopted)
}

/// 找到会话的活动标签页并挂上；会话还没有标签页时带了 `url` 就替它开一页。
///
/// 名册里的页挂不上，可能是它已经没了（渲染进程崩了、被关掉）而名册还没改：浏览器 MCP
/// 只在被调用时才发现死页。先以这页的身份调一次 `browser_tabs` 让它清掉，再查一次——
/// 会话一页不剩就当没开过（`no_tab`，或者带着 `url` 开新页），不报「浏览器退出」。
async fn attach_session_tab(
    page: &Context,
    key: &str,
    url: Option<&str>,
) -> Result<(String, View), RpcError> {
    let no_tab = || {
        RpcError::app(
            "no_tab",
            "这个会话还没有打开浏览器标签页（agent 先 browser_open）",
        )
    };
    let target = match (active_target(key), url) {
        (Some(target), _) => target,
        (None, Some(url)) => open_tab(page, key, url).await?,
        (None, None) => return Err(no_tab()),
    };
    let stale = match View::attach(&target).await {
        Ok(view) => return Ok((target, view)),
        Err(e) => e,
    };
    let target = match (refresh_target(page, key).await, url) {
        (Some(next), _) if next != target => next,
        (Some(_), _) => return Err(RpcError::app("browser_unavailable", stale)),
        (None, Some(url)) => open_tab(page, key, url).await?,
        (None, None) => return Err(no_tab()),
    };
    let view = View::attach(&target)
        .await
        .map_err(|e| RpcError::app("browser_unavailable", e))?;
    Ok((target, view))
}

/// 让浏览器 MCP 清掉这个会话已经没了的标签页（它重写名册之后才回），再查名册。
///
/// MCP 说这个会话一页都没有，就当没有：名册里剩下的是被杀掉的 MCP 进程留下的旧文件
/// （重启 GUI 后常见，进程被杀来不及删自己那份），那些页跟着旧 Chromium 没了。
async fn refresh_target(page: &Context, key: &str) -> Option<String> {
    if let Ok(mcp) = mcp(page) {
        let out = mcp
            .call_as(page, BROWSER_MCP_SERVER, "browser_tabs", json!({}))
            .await;
        if out.is_ok_and(|o| o.is_error && o.content.contains(NO_SESSION_TAB)) {
            return None;
        }
    }
    active_target(key)
}

/// 会话还没有标签页：以这页的身份让浏览器 MCP 开一页（需要时拉起 Chromium），
/// 再等名册里出现它。和 agent 自己 `browser_open` 是同一条路，开出来的页 agent 接着能用。
async fn open_tab(page: &Context, key: &str, url: &str) -> Result<String, RpcError> {
    let url = dock_browser::view::address_bar_url(url).map_err(RpcError::invalid_params)?;
    let out = mcp(page)
        .map_err(|e| RpcError::app("browser_unavailable", e))?
        .call_as(
            page,
            BROWSER_MCP_SERVER,
            "browser_open",
            json!({ "url": url }),
        )
        .await
        .map_err(|e| RpcError::app("browser_unavailable", e))?;
    if out.is_error {
        return Err(RpcError::app("browser_unavailable", out.content));
    }
    // 名册由 MCP 进程写盘，可能比回包晚一点。
    let deadline = Instant::now() + REGISTRY_WAIT;
    loop {
        if let Some(target) = active_target(key) {
            return Ok(target);
        }
        if Instant::now() >= deadline {
            return Err(RpcError::app(
                "no_tab",
                "标签页开了，但还没出现在会话名下，稍后再试",
            ));
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// 以这页的身份改它的活动标签页的视口（浏览器 MCP 的 `browser_resize`）。
async fn apply_viewport(page: &Context, size: Size) -> Result<(), String> {
    let out = mcp(page)?
        .call_as(
            page,
            BROWSER_MCP_SERVER,
            "browser_resize",
            json!({ "width": size.width, "height": size.height }),
        )
        .await?;
    if out.is_error {
        Err(out.content)
    } else {
        Ok(())
    }
}

fn mcp(page: &Context) -> Result<Arc<Mcp>, String> {
    page.get::<Mcp>(MCP)
        .ok_or_else(|| "MCP 客户端没有挂载".to_string())
}

/// `{ width?, height?, deviceScaleFactor? }`：宽高要么都给、要么都不给，至少带一样；
/// `null` / 缺省 = 没要求。
fn parse_viewport(raw: &Value) -> Result<Option<Viewport>, RpcError> {
    if raw.is_null() {
        return Ok(None);
    }
    let int = |key: &str| raw.get(key).and_then(Value::as_i64);
    let size = match (int("width"), int("height")) {
        (Some(width), Some(height)) => {
            if !(64..=10_000).contains(&width) || !(64..=10_000).contains(&height) {
                return Err(RpcError::invalid_params(
                    "viewport width / height must be 64-10000",
                ));
            }
            Some(Size { width, height })
        }
        (None, None) if raw.get("width").is_none() && raw.get("height").is_none() => None,
        _ => {
            return Err(RpcError::invalid_params(
                "viewport needs integer width and height",
            ))
        }
    };
    let scale = raw
        .get("deviceScaleFactor")
        .and_then(Value::as_f64)
        .map(|s| s.clamp(1.0, 3.0));
    if size.is_none() && scale.is_none() {
        return Err(RpcError::invalid_params(
            "viewport needs integer width and height, or deviceScaleFactor",
        ));
    }
    Ok(Some(Viewport { size, scale }))
}

/// 帧的宽高是页面视口按同一个倍数放大的样子：别的画面按 `clip.scale` 补静止帧时，Chrome
/// 临时把视口放大成「倍数 × 页面」，那一下这个画面的流里会混进一帧这么大的。
fn is_scaled_copy(frame: (f64, f64), page: (f64, f64)) -> bool {
    if page.0 <= 0.0 || page.1 <= 0.0 {
        return false;
    }
    let (kw, kh) = (frame.0 / page.0, frame.1 / page.1);
    kw > 1.02 && (kw - kh).abs() <= 0.02 * kw
}

/// 会话的活动标签页；名册里没记活动的就取第一个。
fn active_target(key: &str) -> Option<String> {
    let tabs = registry::lookup(key)?;
    tabs.active.or_else(|| tabs.targets.first().cloned())
}

fn options(params: &Value) -> ScreencastOptions {
    let mut opts = ScreencastOptions::default();
    let int = |key: &str| params.get(key).and_then(Value::as_i64);
    if let Some(q) = int("quality") {
        opts.quality = q;
    }
    if let Some(w) = int("maxWidth") {
        opts.max_width = w;
    }
    if let Some(h) = int("maxHeight") {
        opts.max_height = h;
    }
    opts
}

fn view_id(params: &Value) -> Result<&str, RpcError> {
    params
        .get("viewId")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| RpcError::invalid_params("viewId is required"))
}

/// 一个视图的推送任务：转发帧（写出去才 ack）、跟着 agent 换标签页、报地址标题变化。
struct Pump {
    view_id: String,
    thread_id: String,
    key: String,
    target: String,
    info: PageInfo,
    opts: ScreencastOptions,
    current: Current,
    out: OutTx,
    page: Context,
    /// 这个画面的静止帧倍数。页面尺寸在全网关共用的那份里（[`SHARED_SIZES`]，按 `key`）。
    scale: ScaleCell,
    /// 上次因为尺寸对不上重设视口的时间。
    healed_at: Option<Instant>,
    /// 视口改了：补一张静止帧（见 [`ViewEntry::kick`]）。
    kick: Arc<Notify>,
    views: std::sync::Weak<BrowserViews>,
    /// 上次推给客户端的标签栏。
    tabs: Vec<Value>,
    /// 上次催浏览器 MCP 收下页面自己开的新页的时间。
    adopt_at: Option<Instant>,
    /// 清晰画面：推按设备像素比截的静止帧，流里的帧只当「变了」的信号（见模块文档）。
    crisp: bool,
    /// 有头浏览器：不按面板改视口（[`Pump::heal`] 也不管）。
    headed: bool,
    /// 流里的帧对过的页面尺寸（[`Pump::real_size`]）；换了标签页清掉。
    confirmed: Option<(f64, f64)>,
}

enum Step {
    Frame(Option<dock_browser::view::Frame>),
    Tick,
    /// 画面停下来了：补一张静止帧。
    Settle,
    /// 视口改了：过一会儿补一张静止帧。
    Kick,
}

impl Pump {
    async fn run(mut self, frames: Frames) {
        let reason = self.pump(frames).await;
        if let Some(reason) = reason {
            self.send(json!({
                "method": protocol::BROWSER_VIEW_CLOSED,
                "params": { "viewId": self.view_id, "threadId": self.thread_id, "reason": reason }
            }));
        }
        if let Some(views) = self.views.upgrade() {
            views.remove(&self.view_id);
        }
    }

    /// 返回结束原因；`None` 是连接没了（没人可告诉）。
    async fn pump(&mut self, mut frames: Frames) -> Option<&'static str> {
        let mut tick = tokio::time::interval(FOLLOW_EVERY);
        let mut seq: u64 = 0;
        let mut frames_open = true;
        // 刚挂上就排一次：静止的页面不会推首帧。
        let mut settle_at = Some(Instant::now() + SETTLE);
        // 上一帧流里的画面（判断「补帧引出的同一帧」）。
        let mut last_stream = String::new();
        // 清晰画面下还没推出去的流帧：截静止帧失败时退回推它，画面不至于停在旧的上。
        let mut pending: Option<dock_browser::view::Frame> = None;
        loop {
            let settle = async {
                match settle_at {
                    Some(at) => tokio::time::sleep_until(tokio::time::Instant::from_std(at)).await,
                    None => std::future::pending().await,
                }
            };
            let kick = self.kick.clone();
            let step = if frames_open {
                tokio::select! {
                    frame = frames.next() => Step::Frame(frame),
                    _ = tick.tick() => Step::Tick,
                    _ = settle => Step::Settle,
                    _ = kick.notified() => Step::Kick,
                }
            } else {
                tokio::select! {
                    _ = tick.tick() => Step::Tick,
                    _ = settle => Step::Settle,
                    _ = kick.notified() => Step::Kick,
                }
            };
            match step {
                Step::Frame(Some(frame)) => {
                    let ack_id = frame.ack_id;
                    let view = self.current.lock().unwrap().clone();
                    // 画面没变（重复帧）就不推、也不再排补帧：静止页面不会「补帧 → 新帧 → 再补帧」。
                    // 别的画面补静止帧时混进来的过渡帧（尺寸按倍数放大了）也不推：客户端会以为页面
                    // 变了大小，按新尺寸重排画面、换静止帧倍数，又让对方补帧，几个画面来回闪。
                    let changed = frame.data != last_stream
                        && match &view {
                            Some(view) => self.real_size(view, &frame).await,
                            None => true,
                        };
                    if changed {
                        self.heal(frame.device_width, frame.device_height);
                        last_stream = frame.data.clone();
                        if self.crisp {
                            // 节流：已经排着就不往后推，连续滚动时每 CRISP_DELAY 出一张。
                            settle_at.get_or_insert_with(|| Instant::now() + CRISP_DELAY);
                            pending = Some(frame);
                        } else {
                            seq += 1;
                            self.push(seq, frame, false).await?;
                            settle_at = Some(Instant::now() + SETTLE);
                        }
                    }
                    if let Some(view) = view {
                        view.ack(ack_id).await;
                    }
                }
                Step::Settle => {
                    settle_at = None;
                    let view = self.current.lock().unwrap().clone();
                    // 有头：按原生像素截，`clip.scale` 会让真窗口跟着闪（见 [`View::still`]）。
                    let scale = if self.headed {
                        None
                    } else {
                        Some(*self.scale.lock().unwrap())
                    };
                    // 截的时候先停流：放大栅格化的过渡帧不推；截完接着推。
                    let still = match view {
                        Some(view) => {
                            view.pause().await;
                            let still = view.still(STILL_QUALITY, scale).await.ok();
                            let _ = view.resume(self.opts).await;
                            still
                        }
                        None => None,
                    };
                    let fallback = pending.take();
                    if let Some(frame) = still {
                        seq += 1;
                        self.push(seq, frame, true).await?;
                    } else if let Some(frame) = fallback {
                        seq += 1;
                        self.push(seq, frame, false).await?;
                    }
                }
                Step::Kick => settle_at = Some(Instant::now() + SETTLE),
                Step::Frame(None) => frames_open = false,
                Step::Tick => {
                    let Some(target) = active_target(&self.key) else {
                        return Some("no_tab");
                    };
                    if target != self.target || !frames_open {
                        match self.switch_to(&target).await {
                            Ok(next) => {
                                frames = next;
                                frames_open = true;
                                settle_at = Some(Instant::now() + SETTLE);
                                last_stream.clear();
                            }
                            // 页没了而浏览器还在：清掉名册里的死页，告诉客户端「没有标签页」。
                            Err(_) if refresh_target(&self.page, &self.key).await.is_none() => {
                                return Some("no_tab")
                            }
                            Err(_) => return Some("browser_exited"),
                        }
                        continue;
                    }
                    let view = self.current.lock().unwrap().clone();
                    let Some(view) = view else { continue };
                    if !view.is_alive() {
                        return Some("browser_exited");
                    }
                    let info = view.info().await;
                    if info != self.info {
                        self.info = info;
                        self.status();
                    }
                    self.follow_tabs(&view).await;
                }
            }
            if self.out.is_closed() {
                return None;
            }
        }
    }

    /// 推一帧给客户端，写出去了才返回；连接没了回 `None`（收工）。
    /// `still`：画面停下来时补的静止帧（[`View::still`]），客户端照常画。
    async fn push(&self, seq: u64, frame: dock_browser::view::Frame, still: bool) -> Option<()> {
        let (written, done) = oneshot::channel();
        let note = json!({
            "method": protocol::BROWSER_VIEW_FRAME,
            "params": {
                "viewId": self.view_id,
                "threadId": self.thread_id,
                "targetId": self.target,
                "seq": seq,
                "data": frame.data,
                "mime": "image/jpeg",
                "width": frame.device_width,
                "height": frame.device_height,
                "scaleFactor": frame.page_scale_factor,
                "offsetTop": frame.offset_top,
                "scrollX": frame.scroll_x,
                "scrollY": frame.scroll_y,
                "still": still,
            }
        });
        self.out
            .send(Outgoing::Frame {
                text: note.to_string(),
                written,
            })
            .ok()?;
        done.await.ok()
    }

    /// 流里这一帧是不是页面真实的画面：尺寸和上次对过的一样就是；变了问一次 Chrome 页面的视口
    /// （[`View::viewport_size`]，等这页正在截的静止帧截完再问），是它按同一个倍数放大的样子
    /// 就是别的画面补静止帧时混进来的过渡帧（[`is_scaled_copy`]）。别的对不上（滚动条之类）
    /// 照常当真，问不到也当真：宁可多推一帧，不能把画面卡住。有头不截 `clip.scale`，不用对。
    async fn real_size(&mut self, view: &View, frame: &dock_browser::view::Frame) -> bool {
        let size = (frame.device_width, frame.device_height);
        if self.headed || self.confirmed == Some(size) {
            return true;
        }
        match view.viewport_size().await {
            Ok(page) if is_scaled_copy(size, page) => false,
            _ => {
                self.confirmed = Some(size);
                true
            }
        }
    }

    /// 画面不是定下的尺寸（换了标签页、浏览器 MCP 重连过）：隔一会儿重设一次。
    /// 定下的是全网关共用的那份：几个画面同时开着也都按同一个尺寸补，不会互相改来改去。
    /// 在后台跑，不卡推帧。
    fn heal(&mut self, width: f64, height: f64) {
        if self.headed {
            return;
        }
        // 按当前这个标签页自己的尺寸补（每个标签页分别定过）；没定过就是默认尺寸，不管。
        let Some(wanted) = shared_size(&self.key, &self.target) else {
            return;
        };
        let off = (width - wanted.width as f64).abs() > 2.0
            || (height - wanted.height as f64).abs() > 2.0;
        if !off || self.healed_at.is_some_and(|t| t.elapsed() < HEAL_EVERY) {
            return;
        }
        self.healed_at = Some(Instant::now());
        let page = self.page.clone();
        let kick = self.kick.clone();
        tokio::spawn(async move {
            if apply_viewport(&page, wanted).await.is_ok() {
                kick.notify_one();
            }
        });
    }

    /// agent 换了标签页（或画面流断了）：挂到新的那页上重新推。新页先套上它自己的视口
    /// （这个标签页定过的尺寸；没定过就用最近一次的）。
    async fn switch_to(&mut self, target: &str) -> Result<Frames, String> {
        let old = self.current.lock().unwrap().take();
        drop(old);
        let wanted = {
            let mut shared = SHARED_SIZES.lock().unwrap();
            let sizes = shared.get_mut(&self.key);
            let wanted = sizes.as_ref().and_then(|s| s.get(target));
            // 这个页第一次见：把它现在用的尺寸记成自己的（之后切回来还是这个大小）。
            if let (Some(sizes), Some(w)) = (sizes, wanted) {
                sizes.remember(target, w);
            }
            wanted
        };
        if let Some(wanted) = wanted {
            let _ = apply_viewport(&self.page, wanted).await;
        }
        let view = View::attach(target).await?;
        let frames = view.screencast(self.opts).await?;
        self.info = view.info().await;
        self.target = target.to_string();
        self.confirmed = None;
        *self.current.lock().unwrap() = Some(Arc::new(view));
        self.status();
        Ok(frames)
    }

    /// 标签栏变了就推；有页面自己开的新页还没进名册，就（隔一会儿）在后台催浏览器 MCP
    /// 收下——收下后名册的活动页变成新页，下一拍画面就切过去。
    async fn follow_tabs(&mut self, view: &View) {
        let Some(session) = registry::lookup(&self.key) else {
            return;
        };
        let Ok(targets) = view.targets().await else {
            return;
        };
        let (rows, unadopted) = tab_rows(&session, &targets);
        // 关掉的标签页不再占着尺寸。
        if let Some(sizes) = SHARED_SIZES.lock().unwrap().get_mut(&self.key) {
            sizes.retain(&session.targets);
        }
        if rows != self.tabs {
            self.tabs = rows;
            self.send(json!({
                "method": protocol::BROWSER_VIEW_TABS,
                "params": { "viewId": self.view_id, "threadId": self.thread_id, "tabs": self.tabs }
            }));
        }
        if unadopted && self.adopt_at.is_none_or(|t| t.elapsed() >= ADOPT_EVERY) {
            self.adopt_at = Some(Instant::now());
            let page = self.page.clone();
            tokio::spawn(async move {
                if let Ok(mcp) = mcp(&page) {
                    let _ = mcp
                        .call_as(&page, BROWSER_MCP_SERVER, "browser_tabs", json!({}))
                        .await;
                }
            });
        }
    }

    fn status(&self) {
        self.send(json!({
            "method": protocol::BROWSER_VIEW_STATUS,
            "params": {
                "viewId": self.view_id,
                "threadId": self.thread_id,
                "targetId": self.target,
                "url": self.info.url,
                "title": self.info.title,
            }
        }));
    }

    fn send(&self, note: Value) {
        let _ = self.out.send(Outgoing::Text(note.to_string()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dock_browser::view::TargetSummary;

    fn target(id: &str, kind: &str, opener: Option<&str>) -> TargetSummary {
        TargetSummary {
            id: id.into(),
            kind: kind.into(),
            url: format!("https://{id}.example/"),
            title: format!("{id} title"),
            opener: opener.map(String::from),
        }
    }

    #[test]
    fn tab_rows_follow_registry_order_and_spot_unadopted_popups() {
        let session = registry::SessionTabs {
            targets: vec!["B".into(), "A".into(), "GONE".into()],
            active: Some("A".into()),
        };
        // Chrome 的顺序和名册不一样；别的会话的页（X）和它开的页（Y）不算。
        let mut targets = vec![
            target("A", "page", None),
            target("X", "page", None),
            target("B", "page", None),
            target("Y", "page", Some("X")),
        ];
        let (rows, unadopted) = tab_rows(&session, &targets);
        let ids: Vec<&str> = rows
            .iter()
            .map(|r| r["targetId"].as_str().unwrap())
            .collect();
        assert_eq!(ids, vec!["B", "A"]);
        assert_eq!(rows[1]["active"], true);
        assert_eq!(rows[0]["active"], false);
        assert_eq!(rows[0]["title"], "B title");
        assert!(!unadopted);

        // 本会话的页开了新页、还没进名册：要催。
        targets.push(target("C", "page", Some("B")));
        assert!(tab_rows(&session, &targets).1);
        // 本会话的页起的 worker 不算。
        targets.pop();
        targets.push(target("W", "service_worker", Some("B")));
        assert!(!tab_rows(&session, &targets).1);
    }

    /// 别的画面补静止帧时混进来的过渡帧：宽高按同一个倍数放大（实测 1440×900 的页面混进
    /// 2002×1251、393×852 的混进 594×1287）。滚动条、四舍五入这类对不上不算。
    #[test]
    fn scaled_copies_are_transition_frames() {
        assert!(is_scaled_copy((2002.0, 1251.0), (1440.0, 900.0)));
        assert!(is_scaled_copy((594.0, 1287.0), (393.0, 852.0)));
        assert!(is_scaled_copy((2880.0, 1800.0), (1440.0, 900.0)));
        assert!(!is_scaled_copy((1440.0, 900.0), (1440.0, 900.0)));
        assert!(!is_scaled_copy((1455.0, 900.0), (1440.0, 900.0)), "滚动条");
        assert!(
            !is_scaled_copy((900.0, 642.0), (1440.0, 900.0)),
            "真改了尺寸"
        );
        assert!(
            !is_scaled_copy((1440.0, 900.0), (900.0, 642.0)),
            "比例不一样"
        );
        assert!(!is_scaled_copy((1440.0, 900.0), (0.0, 0.0)));
    }

    /// `viewport`：宽高要么都给要么都不给；只给倍数 = 不改页面尺寸、只换静止帧倍数；什么都没有不行。
    #[test]
    fn viewport_size_and_scale_are_each_optional() {
        let both =
            parse_viewport(&json!({ "width": 900, "height": 642, "deviceScaleFactor": 2.5 }))
                .unwrap()
                .unwrap();
        assert_eq!(
            both.size,
            Some(Size {
                width: 900,
                height: 642
            })
        );
        assert_eq!(both.scale, Some(2.5));
        let size_only = parse_viewport(&json!({ "width": 900, "height": 642 }))
            .unwrap()
            .unwrap();
        assert_eq!(size_only.scale, None, "没带倍数就不改倍数");
        let scale_only = parse_viewport(&json!({ "deviceScaleFactor": 9 }))
            .unwrap()
            .unwrap();
        assert_eq!(scale_only.size, None);
        assert_eq!(scale_only.scale, Some(3.0), "倍数夹在 1–3");
        assert!(parse_viewport(&Value::Null).unwrap().is_none());
        assert!(parse_viewport(&json!({ "width": 900 })).is_err());
        assert!(parse_viewport(&json!({})).is_err());
        assert!(parse_viewport(&json!({ "width": 10, "height": 10 })).is_err());
    }

    /// 每个标签页记住自己的尺寸：切回去还是那个大小；没定过的页用最近一次定的。
    #[test]
    fn sizes_keep_one_viewport_per_tab() {
        let mut sizes = Sizes::default();
        let a = Size {
            width: 1280,
            height: 800,
        };
        let b = Size {
            width: 390,
            height: 844,
        };
        // 还没定过：没有尺寸（页面是默认尺寸，不碰它）。
        assert_eq!(sizes.get("A"), None);
        sizes.set("A", a);
        assert_eq!(sizes.get("A"), Some(a));
        // 另一个标签页：还没定过 → 用最近一次要的。
        assert_eq!(sizes.get("B"), Some(a));
        sizes.set("B", b);
        assert_eq!(sizes.get("B"), Some(b));
        // A 自己的尺寸没被 B 改掉。
        assert_eq!(sizes.get("A"), Some(a));
        // 新开的页用最近一次要的（B）。
        assert_eq!(sizes.get("C"), Some(b));
        // 记住（不改「最近一次要的」）：新页还是用 B。
        sizes.remember("C", a);
        assert_eq!(sizes.get("C"), Some(a));
        assert_eq!(sizes.get("D"), Some(b));
    }

    /// 没有活动标签页时只更新「最近一次要的」，不记在空 key 下；关掉的页剪掉。
    #[test]
    fn sizes_without_active_tab_only_update_last() {
        let mut sizes = Sizes::default();
        let a = Size {
            width: 1280,
            height: 800,
        };
        let narrow = Size {
            width: 390,
            height: 844,
        };
        sizes.record(None, a);
        assert!(sizes.by_target.is_empty(), "不该有空 key");
        assert_eq!(sizes.get("A"), Some(a));
        sizes.record(Some("A"), narrow);
        sizes.record(Some("B"), a);
        assert_eq!(sizes.get("A"), Some(narrow));
        // B 关掉了：名册里只剩 A。
        sizes.retain(&["A".to_string()]);
        assert_eq!(sizes.by_target.len(), 1);
        assert_eq!(sizes.get("A"), Some(narrow));
        // B 的条目没了，回落到最近一次要的。
        assert_eq!(sizes.get("B"), Some(a));
    }
}
