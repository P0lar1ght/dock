//! 统一鉴权（Auth Manager）与两家订阅（ChatGPT、Grok）的 provider。
//!
//! 只是库：不含插件。Dock 里把 [`AuthManager`] 挂成 named service `"auth"`、把 provider
//! 注册进去、`/auth` 斜杠命令、打开浏览器的登录界面，都在 dock-spine 的 `auth/`。
//!
//! 一家订阅一个 provider 实现（`dock_base::auth::AuthProvider`）。模型条目
//! 写 `auth = "chatgpt"` / `auth = "grok"` 就走订阅通道，没写的老配置一点不变——密钥照旧从
//! `api_key` / `env_key` / `secrets.json` 取。
//!
//! 推理侧只经 [`AuthManager`] 拿 [`dock_base::auth::Lease`]：短期 access
//! token。refresh token 不出 provider，**子代理与 workflow 也拿不到**。
//!
//! OAuth 的共用原语（PKCE、回环回调、私有文件原子写、跨进程锁）在 [`oauth`]，
//! MCP 的 OAuth 也用它。

mod callback_page;
mod chatgpt;
mod credentials;
mod grok;
mod jwt;
mod manager;
pub mod oauth;

pub use chatgpt::{
    subscription_disabled as chatgpt_subscription_disabled, ChatGptProvider,
    MODELS_MAX_AGE as CHATGPT_MODELS_MAX_AGE, PROVIDER_ID as CHATGPT_PROVIDER_ID,
    SUBSCRIPTION_ENV as CHATGPT_SUBSCRIPTION_ENV,
};
pub use credentials::{now_unix as credentials_now, Credential, CredentialStore};
pub use grok::{
    GrokProvider, MODELS_MAX_AGE as GROK_MODELS_MAX_AGE, PROVIDER_ID as GROK_PROVIDER_ID,
    SUBSCRIPTION_ENV as GROK_SUBSCRIPTION_ENV,
};
pub use manager::{AuthManager, ChangeListener, LoginState, Registration};

// 上游错误 → AuthError 的分类、「token 失效」判定：生产路径经 provider 的
// `classify`；dock-spine 推理层的测试配假 provider 用这里真的逻辑。
#[doc(hidden)]
pub use chatgpt::classify as classify_upstream_error;
#[doc(hidden)]
pub use grok::{classify as classify_grok_error, token_rejected as grok_token_rejected};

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

use dock_base::auth::WirePolicy;

/// SIWC（ChatGPT 套餐）那条通道的 wire 约束。
///
/// 多发一个字段上游就是 400：system 走 `instructions`、`store: false`、
/// `stream: true`，再把官方不收的那 15 个字段摘掉。
///
/// 先放在这儿（provider 插件 P1 才落地）：策略是「这条通道的规矩」，写成
/// 数据后推理层不用知道是哪家。
pub fn chatgpt_policy() -> WirePolicy {
    WirePolicy {
        force_store_false: true,
        force_stream: true,
        system_as_instructions: true,
        strip_fields: &[
            "background",
            "conversation",
            "max_output_tokens",
            "max_tool_calls",
            "metadata",
            "moderation",
            "multi_agent",
            "prompt",
            "prompt_cache_retention",
            "safety_identifier",
            "temperature",
            "top_logprobs",
            "top_p",
            "truncation",
            "user",
        ],
        allow_previous_response_id: false,
        hosted_tools: &["web_search"],
        // `store: false` → 服务端不留存，推理项的 id 下次就不认了：必须把
        // 加密内容要回来（多轮回传靠它）。
        include_fields: &["reasoning.encrypted_content"],
        // 不在禁发的 15 个字段里，实测上游收（200）。
        prompt_cache_key: true,
        // 这条通道按请求头做会话路由，跟官方客户端 Codex 发的一样。2026-11-21
        // 用 gpt-6-luna 实测（每组连发几步，后一步追加前一步的输出）：只带
        // `prompt_cache_key`，后续 20 步 0 次命中；加上这三个头并回传
        // turn-state，60 步里 51 步命中（每次约占输入的 95%）。实测记录见
        // `docs/CHATGPT-SIWC.md`「前缀缓存」。
        session_headers: &["session-id", "thread-id", "x-client-request-id"],
        turn_state_header: Some("x-codex-turn-state"),
    }
}

/// Grok 订阅（`api.x.ai` + `auth.x.ai` 的 OAuth token）那条通道的 wire 约束。
///
/// `api.x.ai/v1/responses` 就是公开 API 那一套 Responses，请求体**不用改**，
/// 只多带 `prompt_cache_key`（xAI 文档：它等同于 `x-grok-conv-id` 头，把同一会话
/// 路由到同一台机器）。2026-11-21 实测（grok-4.6，约 6.2k token 的前缀，连发 4 步、
/// 后一步追加前一步的输出）：带了之后 3 步全中（每次 96–98%），不带只中 1 步。
pub fn grok_policy() -> WirePolicy {
    WirePolicy {
        prompt_cache_key: true,
        ..WirePolicy::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Grok 那条只加 `prompt_cache_key`，别的一概不改：多改一样就不是公开 API 的请求了。
    #[test]
    fn grok_policy_only_adds_the_cache_key() {
        let policy = grok_policy();
        assert!(policy.prompt_cache_key);
        assert_eq!(
            policy,
            WirePolicy {
                prompt_cache_key: true,
                ..WirePolicy::default()
            }
        );
    }

    /// 官方不收的字段一个都不能少：少一个就是 400。
    #[test]
    fn chatgpt_policy_strips_the_fifteen_fields() {
        let policy = chatgpt_policy();
        assert_eq!(policy.strip_fields.len(), 15);
        for field in [
            "background",
            "conversation",
            "max_output_tokens",
            "max_tool_calls",
            "metadata",
            "moderation",
            "multi_agent",
            "prompt",
            "prompt_cache_retention",
            "safety_identifier",
            "temperature",
            "top_logprobs",
            "top_p",
            "truncation",
            "user",
        ] {
            assert!(policy.strip_fields.contains(&field), "少了 {field}");
        }
        assert!(policy.force_store_false);
        assert!(policy.force_stream);
        assert!(policy.system_as_instructions);
        assert!(!policy.allow_previous_response_id);
    }

    /// 少了会话头 / turn-state，这条通道每次请求都落到别的机器，前缀缓存几乎不中。
    #[test]
    fn chatgpt_policy_routes_by_session_headers_and_turn_state() {
        let policy = chatgpt_policy();
        assert!(policy.prompt_cache_key);
        assert_eq!(
            policy.session_headers,
            &["session-id", "thread-id", "x-client-request-id"]
        );
        assert_eq!(policy.turn_state_header, Some("x-codex-turn-state"));
    }
}
