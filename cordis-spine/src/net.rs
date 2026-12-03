//! spine 里建 `reqwest::Client` 都从 [`client_builder`] 开始，见 [`cordis_base::http`]。
//!
//! spine 自己的单测（`cfg(test)`）一律不走代理：它们只连本机假服务，也不必等 nextest 的
//! setup 脚本设环境变量（`cargo test` 跑单测时同样受益）。

/// [`cordis_base::http::client_builder`]；spine 单测里加 `no_proxy()`。
pub(crate) fn client_builder() -> reqwest::ClientBuilder {
    let builder = cordis_base::http::client_builder();
    if cfg!(test) {
        builder.no_proxy()
    } else {
        builder
    }
}
