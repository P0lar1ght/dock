//! CUA 悬浮画中画：agent 用 cua-driver 操作桌面时，在屏幕一角浮一扇小窗放它正在操作的窗口的实时画面
//! （Codex Computer Use 那种）。
//!
//! - 系统级：无边框、透明、置顶、所有桌面空间都在，Dock 最小化了也看得到。
//! - 四周一圈原生磨砂材质（圆角），画面嵌在里面；这一圈就是拖动改大小的手柄（页面里 startResizeDragging）。
//! - 截屏、录屏照常截得到（和 Codex 一样）。cua-driver 截的是单个窗口，画中画不会混进 agent 的截图。
//! - 不抢焦点：开出来不激活，键盘还在用户原来的地方；放大成可操作的窗口时页面自己要焦点（直接打字）。
//! - 全局只有一扇（label 固定）：换了会话 / 网关就关掉旧的重开，页面只连自己那一台。
//!
//! 什么时候开由主窗口决定（看到哪个会话开始调 cua-driver）；什么时候关由画中画自己决定
//! （那一轮结束后淡出再关窗；放大着不关），见前端 `features/cua-pip/`。

use tauri::Manager;

/// 窗口 label：落在 capabilities 的 `panel-*` 里，拿得到窗口权限。
pub const LABEL: &str = "panel-cua-pip";
/// 默认大小（逻辑像素）。页面拿到第一帧后会按画面比例改。
const SIZE: (f64, f64) = (420.0, 276.0);
/// 磨砂外圈的圆角（和 CuaPip.tsx 的 RADIUS 一致）。
const RADIUS: f64 = 18.0;
/// 离屏幕可用区右下角的距离。
const MARGIN: f64 = 20.0;

/// 打开（或换到这个会话）画中画。已经开着、看的就是这个会话：只确保它显示着，不动位置。
#[tauri::command]
pub async fn cua_pip_show(
    app: tauri::AppHandle,
    session_id: String,
    gateway: Option<String>,
) -> Result<(), String> {
    let url = crate::with_gateway(
        format!(
            "index.html?session={}&pip=desktop",
            crate::url_component(&session_id)
        ),
        &gateway,
    );
    if let Some(win) = app.get_webview_window(LABEL) {
        let same = win
            .url()
            .map(|u| u.as_str().ends_with(&url))
            .unwrap_or(false);
        if same {
            return win.show().map_err(|e| e.to_string());
        }
        // 换了会话：页面的连接和订阅都跟着会话，直接重开比在页里切干净。保留原来的位置。
        let pos = win
            .outer_position()
            .ok()
            .zip(win.scale_factor().ok())
            .map(|(p, sf)| p.to_logical::<f64>(sf))
            .map(|p| (p.x, p.y));
        win.destroy().map_err(|e| e.to_string())?;
        return build(&app, url, pos);
    }
    let pos = corner(&app);
    build(&app, url, pos)
}

/// 主窗口所在屏幕可用区（去掉菜单栏和程序坞）的右下角。
fn corner(app: &tauri::AppHandle) -> Option<(f64, f64)> {
    let mon = app
        .get_webview_window("main")
        .and_then(|w| w.current_monitor().ok().flatten())
        .or_else(|| app.primary_monitor().ok().flatten())?;
    let sf = mon.scale_factor();
    let area = mon.work_area();
    let pos = area.position.to_logical::<f64>(sf);
    let size = area.size.to_logical::<f64>(sf);
    Some((
        pos.x + size.width - SIZE.0 - MARGIN,
        pos.y + size.height - SIZE.1 - MARGIN,
    ))
}

fn build(app: &tauri::AppHandle, url: String, pos: Option<(f64, f64)>) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        // webview 配置只能在主线程建（webkit.rs）：整个 build 挪到主线程，结果捎回来。
        let (tx, rx) = std::sync::mpsc::channel();
        let handle = app.clone();
        app.run_on_main_thread(move || {
            let mtm = objc2::MainThreadMarker::new().expect("run_on_main_thread 在主线程");
            let built = builder(&handle, url, pos)
                .with_webview_configuration(crate::webkit::configuration(mtm))
                .build();
            let _ = tx.send(built.map(|_| ()).map_err(|e| e.to_string()));
        })
        .map_err(|e| e.to_string())?;
        rx.recv().map_err(|e| e.to_string())?
    }
    #[cfg(not(target_os = "macos"))]
    builder(app, url, pos)
        .build()
        .map(|_| ())
        .map_err(|e| e.to_string())
}

fn builder<'a>(
    app: &'a tauri::AppHandle,
    url: String,
    pos: Option<(f64, f64)>,
) -> tauri::WebviewWindowBuilder<'a, tauri::Wry, tauri::AppHandle> {
    let mut b = tauri::WebviewWindowBuilder::new(app, LABEL, tauri::WebviewUrl::App(url.into()))
        .title("Dock · 桌面画面")
        .inner_size(SIZE.0, SIZE.1)
        .min_inner_size(240.0, 160.0)
        .decorations(false)
        .transparent(true)
        .shadow(true)
        .always_on_top(true)
        .visible_on_all_workspaces(true)
        .skip_taskbar(true)
        .focused(false)
        .resizable(true)
        // 没在前台时第一下点击也算数（放大后直接点画面、拖窗口）。
        .accept_first_mouse(true)
        // 拖动区双击不要放大成全屏。
        .maximizable(false)
        // 深色磨砂、一直亮着（不随窗口失焦变灰）；圆角裁掉四角，系统阴影跟着圆角走。
        .effects(tauri::utils::config::WindowEffectsConfig {
            effects: vec![tauri::window::Effect::HudWindow],
            state: Some(tauri::window::EffectState::Active),
            radius: Some(RADIUS),
            ..Default::default()
        });
    if let Some((x, y)) = pos {
        b = b.position(x, y);
    }
    b
}
