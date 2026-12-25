//! 联网引擎：取网页（`web_fetch`）、搜网页（`web_search`）、SSRF 策略。
//!
//! 不含插件：把它们登记成工具的是 `dock-spine` 的 `tools/web.rs`；插件脚本的
//! `http_request` 也用这里的 [`ssrf`]，策略只有一份。

mod body;
pub mod config;
pub mod domain;
pub mod error;
mod fetch;
mod http;
pub mod search;
pub mod ssrf;
#[cfg(test)]
mod test_server;

pub use body::Body;
pub use config::WebFetchParams;
pub use error::WebFetchError;
pub use fetch::{fetch_url, Fetched, Reader};

/// [`dock_base::http::client_builder`]；本 crate 的单测不走代理，它们只连本机假服务。
fn client_builder() -> reqwest::ClientBuilder {
    let builder = dock_base::http::client_builder();
    if cfg!(test) {
        builder.no_proxy()
    } else {
        builder
    }
}

/// 上游说的 `Retry-After`（秒数写法；HTTP 日期写法少见，当没说）。
fn retry_after(headers: &reqwest::header::HeaderMap) -> Option<std::time::Duration> {
    headers
        .get(reqwest::header::RETRY_AFTER)?
        .to_str()
        .ok()?
        .trim()
        .parse()
        .ok()
        .map(std::time::Duration::from_secs)
}
