//! 一次 `tools/call`：协议本身（MRTR 补输入重试、`-32042` URL 交互、结果转成 [`ToolResult`]）
//! 和连接的形状（[`Connection`]、[`RpcFn`]）。参数里放什么（调用方会话、工作目录、审计目录）
//! 是宿主的事，经 [`ParamsFn`] 传进来（Dock 里在 dock-spine 的 `tools/mcp`）。

use std::future::Future;
use std::pin::Pin;

use dock_base::types::{ToolCall, ToolResult, UserImage};

use crate::elicitation::Elicitation;
use crate::protocol::{self, raw_tool_name};

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// `(公开工具名, 实参 JSON 文本)` → `tools/call` 的 params。
pub type ParamsFn = std::sync::Arc<dyn Fn(&str, &str) -> serde_json::Value + Send + Sync>;

/// 只放服务器上的原名和实参（不带调用方会话等 `_meta`）。
pub fn plain_params(public: &str, arguments: &str) -> serde_json::Value {
    let args: serde_json::Value = serde_json::from_str(arguments).unwrap_or(serde_json::json!({}));
    serde_json::json!({ "name": raw_tool_name(public), "arguments": args })
}

fn tool_result(call: ToolCall, content: impl Into<String>) -> ToolResult {
    ToolResult {
        call_id: call.id,
        name: call.name,
        content: content.into(),
        ..Default::default()
    }
}

fn tool_result_with_images(
    call: ToolCall,
    content: impl Into<String>,
    images: Vec<UserImage>,
) -> ToolResult {
    ToolResult {
        call_id: call.id,
        name: call.name,
        content: content.into(),
        images: dock_base::tool_images::cap_images(images),
        is_error: false,
    }
}

pub type CallFn =
    std::sync::Arc<dyn Fn(String, ToolCall) -> BoxFuture<'static, ToolResult> + Send + Sync>;

/// 一条连接上的原始 JSON-RPC：`(method, params)` → 整条回复（含 `result` / `error`）。
/// 传输层负责协议版本的 `_meta`；调用方会话、工作目录由上层（[`ParamsFn`]）放。
pub type RpcFn = std::sync::Arc<
    dyn Fn(String, serde_json::Value) -> BoxFuture<'static, Result<serde_json::Value, String>>
        + Send
        + Sync,
>;

/// 在一条连接上跑 `tools/call`，结果收成 [`ToolResult`]。参数怎么放（调用方会话、工作目录）由 `params` 定。
///
/// 带 MRTR 重试：服务器回 `resultType: "input_required"` 时（规范 2026-07-28），
/// 客户端把 `inputRequests` 里的提问收齐，**用新 id 重发**原请求（带上
/// `inputResponses` + `requestState`），直到拿到最终结果。
pub fn call_via(rpc: RpcFn, elicit: Elicitation, server: String, params: ParamsFn) -> CallFn {
    std::sync::Arc::new(move |public: String, c: ToolCall| {
        let rpc = rpc.clone();
        let server = server.clone();
        let elicit = elicit.clone();
        let params = params.clone();
        Box::pin(async move {
            let params = params(&public, &c.arguments);
            match call_with_input(rpc, server, params, elicit).await {
                Ok(v) => call_result(c, &v),
                Err(e) => tool_result(c, e),
            }
        })
    })
}

/// MRTR 重试循环。
///
/// 规范（2026-07-28 MRTR）：客户端收到 `resultType: "input_required"` 时
/// **MUST**构造出 `inputRequests` 要求的输入再重试原请求；重试的 JSON-RPC `id`
/// **MUST**与初次不同（是两次独立请求）；`requestState` **MUST**原样回传、
/// **MUST NOT**解析或修改。
///
/// 服务器可以反复要输入（规范允许），但每次都弹框会烦人 —— 限制轮数，
/// 超过就报错，别把整轮对话挂死。
const MAX_INPUT_ROUNDS: usize = 8;

pub async fn call_with_input(
    rpc: RpcFn,
    server: String,
    params: serde_json::Value,
    elicit: Elicitation,
) -> Result<serde_json::Value, String> {
    let mut params = params;
    // 这次调用归属哪一页：**进循环前**就定下来。
    //
    // MRTR / `-32042` 的提问是 `tools/call` **返回之后**才弹的 —— 那时
    // `inflight` 里已经没有这次调用了（`RequestGuard` 已 drop），靠 `pick_origin`
    // 猜会落到别的页上：别的页会看到这题，或者把它抢去回答。
    //
    // `exec_ctx` 是 task-local，工具执行期间一直挂着（`Tools::execute_on` 的
    // scope），所以在这里读得到。
    let page = elicit.current_page();
    for _ in 0..MAX_INPUT_ROUNDS {
        let v = rpc("tools/call".into(), params.clone()).await?;
        // `-32042`（2025-11-25）：服务器说「这个请求要先做一次 URL 交互」。
        // 2026-07-28 不用这个码了（改走 MRTR），但老服务器还会发。
        if protocol::is_url_elicitation_required(&v) {
            let elicitations = protocol::url_elicitations(&v);
            if elicitations.is_empty() {
                return Err("服务器要 URL 交互，但没说要哪个 URL".into());
            }
            for e in &elicitations {
                let url = e
                    .get("url")
                    .and_then(|u| u.as_str())
                    .unwrap_or("")
                    .to_string();
                let message = e
                    .get("message")
                    .and_then(|m| m.as_str())
                    .unwrap_or("请在浏览器里完成这次交互")
                    .to_string();
                let id = e
                    .get("elicitationId")
                    .and_then(|i| i.as_str())
                    .unwrap_or("")
                    .to_string();
                // `reply_on_consent = false`：这里没有挂着的 JSON-RPC 请求要回，
                // 等 `notifications/elicitation/complete` 到了再重试原请求。
                elicit
                    .require_url(&server, &url, &message, &id, page.clone())
                    .await
                    .map_err(|e| format!("URL 交互没完成：{e}"))?;
            }
            // 用户同意过了：重试原请求（服务器自己看 `requestState` 判断做完没有）。
            continue;
        }
        if !protocol::needs_input(&v) {
            return Ok(v);
        }
        let state = protocol::request_state(&v);
        let requests = protocol::input_requests(&v);
        let responses = match requests {
            Some(requests) => {
                let answers = elicit
                    .answer_requests(&server, requests, page.clone())
                    .await
                    .map_err(|e| format!("MCP 服务器要的信息没答成：{e}"))?;
                // 用户拒了或取消了：不该重试。
                //
                // 规范（MRTR）：「Servers **MUST NOT** assume that clients will
                // fulfill the `inputRequests` or retry the original request.」
                // 用户不答，重试也没意义；硬重试还会让服务器再弹一次框，没人答，
                // 就挂死了。
                if answers
                    .values()
                    .any(|r| r.get("action").and_then(serde_json::Value::as_str) != Some("accept"))
                {
                    return Err("MCP 服务器要的信息没答成：用户没有回答".into());
                }
                Some(answers)
            }
            None => {
                // `input_required` 但没给 `inputRequests`：规范说服务器**MUST**至少给
                // `inputRequests` 或 `requestState` 一个。只有 `requestState` 时客户端
                // **MAY**直接重试（规范：「If the InputRequiredResult does not contain
                // the `inputRequests` field, the client **MAY** retry the original
                // request immediately.」）。
                if state.is_none() {
                    return Err("服务器说需要更多输入，但没说要什么".into());
                }
                None
            }
        };
        params = protocol::with_input_responses(params, responses, state);
    }

    Err("MCP 服务器反复要输入，已放弃".into())
}

/// `tools/call` 的 JSON-RPC 结果 → [`ToolResult`]：文本 + 图片，外加服务器的 `isError`。
pub fn call_result(call: ToolCall, v: &serde_json::Value) -> ToolResult {
    let (text, images) = protocol::format_call_result_parts(v);
    let mut result = if images.is_empty() {
        tool_result(call, text)
    } else {
        tool_result_with_images(call, text, images)
    };
    result.is_error = protocol::call_is_error(v);
    result
}

pub type RelistFn = std::sync::Arc<
    dyn Fn() -> BoxFuture<'static, Result<Vec<protocol::ListedTool>, String>> + Send + Sync,
>;

/// One connected transport: tools, RPC, and the handshake snapshot.
pub struct Connection {
    pub listed: Vec<protocol::ListedTool>,
    pub rpc: RpcFn,
    pub relist: RelistFn,
    pub profile: protocol::ServerProfile,
}

#[cfg(test)]
mod tests {
    /// MCP 回图原样回到 `ToolResult.images`（原在 dock-spine 的 tools/tool_images.rs）。
    #[test]
    fn tool_result_images_round_trip() {
        use dock_base::tool_images::{user_image_from_bytes, IMAGE_INLINE_PLACEHOLDER};
        use dock_base::types::ToolCall;
        // 1x1 PNG
        let png = vec![
            0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48,
            0x44, 0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x02, 0x00, 0x00,
            0x00, 0x90, 0x77, 0x53, 0xde, 0x00, 0x00, 0x00, 0x0c, 0x49, 0x44, 0x41, 0x54, 0x08,
            0xd7, 0x63, 0xf8, 0xff, 0xff, 0x3f, 0x00, 0x05, 0xfe, 0x02, 0xfe, 0xa7, 0x35, 0x81,
            0x84, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
        ];
        let img = user_image_from_bytes(png, Some("image/png")).unwrap();
        let call = ToolCall {
            id: "c1".into(),
            name: "read_file".into(),
            arguments: "{}".into(),
        };
        let result =
            super::tool_result_with_images(call, IMAGE_INLINE_PLACEHOLDER, vec![img.clone()]);
        assert_eq!(result.images.len(), 1);
        assert_eq!(result.images[0].data, img.data);
        assert_eq!(result.content, IMAGE_INLINE_PLACEHOLDER);
    }
}
