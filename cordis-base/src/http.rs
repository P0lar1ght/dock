//! HTTP 客户端的统一起点：各 crate 建 `reqwest::Client` 都从 [`client_builder`] 开始。
//!
//! 测试进程不读系统代理：macOS 上 `ClientBuilder::build` 每次都要找 configd 要代理设置
//! （`SCDynamicStoreCreate`），nextest 一条测试一个进程，十几个进程一起排队，一条只连本机
//! 假服务的测试从 0.5 秒拖到 5–7 秒，网关用例单次 RPC 就过了 5 秒。`.config/nextest.toml`
//! 的 setup 脚本给测试进程设 [`TEST_NO_PROXY_ENV`]；正式运行不设，照常读系统代理。

/// 设成 `1` 时客户端不走任何代理（系统的、环境变量的都不读）。只给测试进程用。
pub const TEST_NO_PROXY_ENV: &str = "DOCK_TEST_NO_PROXY";

/// `reqwest::Client::builder()`；[`TEST_NO_PROXY_ENV`] 为 `1` 时加 `no_proxy()`。
pub fn client_builder() -> reqwest::ClientBuilder {
    let builder = reqwest::Client::builder();
    if test_no_proxy() {
        builder.no_proxy()
    } else {
        builder
    }
}

fn test_no_proxy() -> bool {
    std::env::var_os(TEST_NO_PROXY_ENV).is_some_and(|v| v == "1")
}
