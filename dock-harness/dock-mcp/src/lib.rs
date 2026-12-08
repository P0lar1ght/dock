//! MCP 客户端引擎：协议、三种传输（stdio / Streamable HTTP / SSE）、OAuth 与凭据、
//! 服务器向客户端的提问（elicitation）、`tools/call`（含 MRTR 补输入重试）、工具索引。
//!
//! 只是库：不含插件。Dock 里把它接成 `mcp-client` 插件、往 `"tools"` 表登记 `mcp_*` 工具、
//! 按预设 / 工作区找服务器、资源与 MCP Apps 的，是 dock-spine 的 `tools/mcp`。宿主经
//! [`elicitation::ElicitHost`]（通知界面、当前页）与 [`call::ParamsFn`]（参数里放调用方会话）接进来。

pub mod call;
pub mod credentials;
pub mod elicitation;
pub mod http;
pub mod incoming;
pub mod oauth;
pub mod protocol;
pub mod sse;
pub mod stdio;
pub mod tool_index;
pub mod tools_list;

pub use call::{
    call_result, call_via, plain_params, BoxFuture, CallFn, Connection, ParamsFn, RelistFn, RpcFn,
};
pub use elicitation::{ElicitHost, ElicitPrompt, Elicitation};
pub use protocol::{is_mcp_public_name, public_tool_name, raw_tool_name, split_mcp_public_name};

/// 建 `reqwest::Client` 从这里开始（[`dock_base::http::client_builder`]）。
/// 本 crate 的单测一律不走代理：它们只连本机假服务。
pub(crate) fn client_builder() -> reqwest::ClientBuilder {
    let builder = dock_base::http::client_builder();
    if cfg!(test) {
        builder.no_proxy()
    } else {
        builder
    }
}
