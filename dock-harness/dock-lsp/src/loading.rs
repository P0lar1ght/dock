//! 服务器是不是还在加载项目（建索引、读构建配置）。
//!
//! 没加载完时它照样回答：查询回「没有」，诊断要么是空的、要么是一堆「找不到模块」。两种都
//! 不能当真，所以要能问一句「你准备好了吗」。看两样：
//!
//! - `experimental/serverStatus`：rust-analyzer 自己的，直接说歇没歇下来。有它就只听它的；
//! - `$/progress`：通用的进度条。刚起来那一阵，开着没关的就是在加载；之后只算开了一会儿的——
//!   有的服务器（jdtls）每改一个字都亮一下，那是在干活，不是没准备好。

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use async_lsp::lsp_types::notification::Notification;
use async_lsp::lsp_types::{ProgressParams, ProgressParamsValue, ProgressToken, WorkDoneProgress};
use serde::Deserialize;

/// 刚起来的头一会儿：进度条还没来得及出现，先当它在忙。
const GRACE: Duration = Duration::from_secs(2);
/// 加载过一遍之后，进度条开这么久才又算在加载（改了依赖、重新导入项目）。
const LONG: Duration = Duration::from_secs(2);

#[derive(Debug, Clone)]
pub struct Loading {
    inner: Arc<Mutex<State>>,
}

#[derive(Debug)]
struct State {
    since: Instant,
    /// 开着的进度条 → 给人看的一句（`Indexing 45%`）、什么时候开的。
    open: HashMap<String, (String, Instant)>,
    /// 见过进度条：之后不再靠 [`GRACE`] 猜。
    heard: bool,
    /// 起来之后已经加载完一遍了。
    loaded: bool,
    settled: Option<bool>,
}

impl Default for Loading {
    fn default() -> Self {
        Self {
            inner: Arc::new(Mutex::new(State {
                since: Instant::now(),
                open: HashMap::new(),
                heard: false,
                loaded: false,
                settled: None,
            })),
        }
    }
}

impl Loading {
    fn state(&self) -> MutexGuard<'_, State> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// 还在加载就回在忙什么（可能是空串：只知道在忙）。
    pub fn busy(&self) -> Option<String> {
        let mut state = self.state();
        let doing = |min: Duration| {
            let mut bars = state.open.values().filter(|(_, at)| at.elapsed() >= min);
            bars.next().map(|(what, _)| what.clone())
        };
        match state.settled {
            Some(true) => None,
            Some(false) => Some(doing(Duration::ZERO).unwrap_or_default()),
            None if state.loaded => doing(LONG),
            None => {
                let what = doing(Duration::ZERO);
                let early = !state.heard && state.since.elapsed() < GRACE;
                if what.is_none() && early {
                    return Some(String::new());
                }
                state.loaded = what.is_none();
                what
            }
        }
    }

    pub fn progress(&self, params: ProgressParams) {
        let token = match params.token {
            ProgressToken::Number(n) => n.to_string(),
            ProgressToken::String(s) => s,
        };
        let ProgressParamsValue::WorkDone(progress) = params.value;
        let mut state = self.state();
        state.heard = true;
        match progress {
            WorkDoneProgress::Begin(begin) => {
                let text = describe(&begin.title, begin.percentage);
                state.open.insert(token, (text, Instant::now()));
            }
            WorkDoneProgress::Report(report) => {
                let bar = state.open.get_mut(&token);
                if let (Some((text, _)), Some(percent)) = (bar, report.percentage) {
                    let title = text.split(" (").next().unwrap_or_default().to_string();
                    *text = describe(&title, Some(percent));
                }
            }
            WorkDoneProgress::End(_) => {
                state.open.remove(&token);
            }
        }
    }

    pub fn status(&self, status: ServerStatusParams) {
        self.state().settled = Some(status.quiescent);
    }
}

fn describe(title: &str, percent: Option<u32>) -> String {
    match percent {
        Some(p) => format!("{title} ({p}%)"),
        None => title.to_string(),
    }
}

/// rust-analyzer 的扩展：客户端声明 `experimental.serverStatusNotification` 之后才发。
pub enum ServerStatus {}

#[derive(Debug, Deserialize)]
pub struct ServerStatusParams {
    pub quiescent: bool,
}

impl Notification for ServerStatus {
    type Params = serde_json::Value;
    const METHOD: &'static str = "experimental/serverStatus";
}

#[cfg(test)]
mod tests {
    use super::*;

    fn progress(value: serde_json::Value) -> ProgressParams {
        serde_json::from_value(serde_json::json!({ "token": "t", "value": value })).unwrap()
    }

    #[test]
    fn an_open_progress_bar_means_busy() {
        let loading = Loading::default();
        assert!(loading.busy().is_some(), "刚起来先当在忙");
        loading.progress(progress(
            serde_json::json!({ "kind": "begin", "title": "Indexing" }),
        ));
        loading.progress(progress(
            serde_json::json!({ "kind": "report", "percentage": 45 }),
        ));
        assert_eq!(loading.busy().as_deref(), Some("Indexing (45%)"));
        loading.progress(progress(serde_json::json!({ "kind": "end" })));
        assert_eq!(loading.busy(), None, "关了就不忙，不再等那两秒");
        // 加载过之后，改一个字亮一下的那种不算。
        loading.progress(progress(
            serde_json::json!({ "kind": "begin", "title": "Validate documents" }),
        ));
        assert_eq!(loading.busy(), None);
    }

    /// rust-analyzer 两条进度之间会有空档，它自己说没歇下来就还在忙。
    #[test]
    fn the_servers_own_word_outranks_a_gap_between_bars() {
        let loading = Loading::default();
        loading.status(ServerStatusParams { quiescent: false });
        assert!(loading.busy().is_some());
        loading.status(ServerStatusParams { quiescent: true });
        loading.progress(progress(
            serde_json::json!({ "kind": "begin", "title": "cargo check" }),
        ));
        assert_eq!(loading.busy(), None, "它说歇下来了就算");
    }
}
