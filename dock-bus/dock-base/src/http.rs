//! HTTP 客户端的统一起点：各 crate 建 `reqwest::Client` 都从 [`client_builder`] 开始。
//!
//! 测试进程不读系统代理：macOS 上 `ClientBuilder::build` 每次都要找 configd 要代理设置
//! （`SCDynamicStoreCreate`），nextest 一条测试一个进程，十几个进程一起排队，一条只连本机
//! 假服务的测试从 0.5 秒拖到 5–7 秒，网关用例单次 RPC 就过了 5 秒。`.config/nextest.toml`
//! 的 setup 脚本给测试进程设 [`TEST_NO_PROXY_ENV`]；正式运行不设，照常读系统代理。

/// 设成 `1` 时客户端不走任何代理（系统的、环境变量的都不读）。只给测试进程用。
pub const TEST_NO_PROXY_ENV: &str = "DOCK_TEST_NO_PROXY";

/// 最多跟几次重定向（reqwest 自己的默认值）。
const MAX_REDIRECTS: usize = 10;

/// TLS 用 [`crate::tls`]、重定向用 [`redirects`] 的 `reqwest::Client::builder()`；
/// [`TEST_NO_PROXY_ENV`] 为 `1` 时加 `no_proxy()`。
pub fn client_builder() -> reqwest::ClientBuilder {
    let builder = reqwest::Client::builder()
        .use_preconfigured_tls(crate::tls::client_config())
        .redirect(redirects(MAX_REDIRECTS));
    if test_no_proxy() {
        builder.no_proxy()
    } else {
        builder
    }
}

/// 最多跟 `max` 次重定向，**不跟从 https 降到 http 的**：reqwest 默认会跟，请求正文、
/// `x-api-key` 这类头就明文发出去了，下载的安装脚本也可能在半路被换掉。
pub fn redirects(max: usize) -> reqwest::redirect::Policy {
    reqwest::redirect::Policy::custom(move |attempt| {
        let from_https = attempt
            .previous()
            .last()
            .is_some_and(|u| u.scheme() == "https");
        if from_https && attempt.url().scheme() != "https" {
            return attempt.error("服务器要从 https 跳到 http，已中止：内容会明文传输");
        }
        reqwest::redirect::Policy::limited(max).redirect(attempt)
    })
}

fn test_no_proxy() -> bool {
    std::env::var_os(TEST_NO_PROXY_ENV).is_some_and(|v| v == "1")
}
