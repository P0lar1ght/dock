//! 统一鉴权（Auth Manager）。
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
//!
//! 鉴权本身（[`AuthManager`]、provider、凭据、OAuth 原语）在 `dock-harness/dock-auth`；
//! 这里是插件接线：挂 `"auth"`、注册 provider、`/auth` 斜杠命令、浏览器登录界面。

mod commands;

pub use commands::auth_commands;
pub(crate) use dock_auth::oauth;
pub use dock_auth::{
    chatgpt_policy, grok_policy, AuthManager, ChatGptProvider, Credential, CredentialStore,
    GrokProvider, LoginState,
};
#[cfg(test)]
pub(crate) use dock_auth::{
    classify_grok_error, classify_upstream_error, credentials_now, grok_token_rejected,
};

use std::sync::Arc;

use cordis::{plugin, Context, Disposable, Inject, Plugin};
use dock_base::auth::AuthProvider;

use crate::names::{AUTH, AUTH_CHANGED};

/// 登录状态变了 → 在插件树上发 [`AUTH_CHANGED`]。
fn changed_event(ctx: &Context) -> dock_auth::ChangeListener {
    let ctx = ctx.clone();
    Arc::new(move |provider: &str| {
        ctx.emit(AUTH_CHANGED, provider.to_string());
    })
}

/// 登录界面：打开系统浏览器 + 记一句状态。
///
/// 终端、桌面端、网关都用这一个——授权页总要在**跑 Dock 的那台机器**上打开。
///
/// `notice` 是提示的出口：终端会把提示弹成一条浮层。授权页地址也走这里——
/// 浏览器没自动打开时，用户得能自己复制那个地址。
pub struct BrowserLoginUi {
    notice: Option<Arc<crate::host::slash::Slash>>,
}

impl BrowserLoginUi {
    /// 不往客户端送提示（网关那种同步等待、结果自己带回去的用法）。
    pub fn plain() -> Self {
        Self { notice: None }
    }

    /// 登录过程往客户端送提示（终端 / 桌面端）。
    pub fn with_notice(slash: Arc<crate::host::slash::Slash>) -> Self {
        Self {
            notice: Some(slash),
        }
    }
}

impl dock_base::auth::LoginUi for BrowserLoginUi {
    fn open_url(&self, url: &str) {
        // 授权 URL 不进日志：里面有 state / PKCE challenge，日志会被抄去报 bug。
        if let Err(e) = webbrowser::open(url) {
            tracing::warn!(%e, "没能自动打开浏览器，请手动打开提示里的地址");
        }
        // 地址也给出去：浏览器没开起来时，用户得自己复制。
        if let Some(slash) = &self.notice {
            slash.queue_notice(
                "订阅通道",
                format!("在浏览器里完成授权（10 分钟内有效）：\n{url}"),
            );
        }
    }

    fn status(&self, message: &str) {
        tracing::info!(message = message, "订阅登录");
        if let Some(slash) = &self.notice {
            slash.queue_notice("订阅通道", message.to_string());
        }
    }
}

/// provider 插件：把自己注册进 `"auth"`。
///
/// 活动账号不进内存——provider 每次都读盘（`credentials/chatgpt/active`），
/// 另一个 Dock 进程登录 / 登出 / 切账号，这边不用重启就看得到。
pub fn chatgpt_auth() -> Plugin {
    use dock_auth::{
        chatgpt_subscription_disabled as subscription_disabled,
        CHATGPT_MODELS_MAX_AGE as MODELS_MAX_AGE, CHATGPT_PROVIDER_ID as PROVIDER_ID,
        CHATGPT_SUBSCRIPTION_ENV as SUBSCRIPTION_ENV,
    };
    plugin("chatgpt-auth", Inject::from([AUTH]), |ctx, _: &()| {
        if subscription_disabled() {
            tracing::info!("{SUBSCRIPTION_ENV} 已关：订阅通道不挂载，走 api_key 的模型不受影响。");
            return Ok(None);
        }
        if let Some(manager) = ctx.get::<AuthManager>(AUTH) {
            let provider = Arc::new(ChatGptProvider::new(CredentialStore::default_store()));
            let registered = Disposable::from_fn({
                let registration = manager.register(provider);
                move || registration.unregister()
            });
            // 模型列表缺了、换过账号、过了一天才在后台重拉；登出了就从目录里拿掉。
            manager.refresh_models_if_stale(PROVIDER_ID, MODELS_MAX_AGE);
            return Ok(Some(registered));
        }
        Ok(None)
    })
}

/// provider 插件：把自己注册进 `"auth"`。开关关掉就不注册（写了 `auth = "grok"` 的
/// 模型会明确报「被开关关掉了」，没写 `auth` 的配置不受影响）。
pub fn grok_auth() -> Plugin {
    use dock_auth::{
        GROK_MODELS_MAX_AGE as MODELS_MAX_AGE, GROK_PROVIDER_ID as PROVIDER_ID,
        GROK_SUBSCRIPTION_ENV as SUBSCRIPTION_ENV,
    };
    plugin("grok-auth", Inject::from([AUTH]), |ctx, _: &()| {
        if dock_base::auth::subscription_disabled(PROVIDER_ID) {
            tracing::info!("{SUBSCRIPTION_ENV} 已关：Grok 订阅通道不挂载。");
            return Ok(None);
        }
        if let Some(manager) = ctx.get::<AuthManager>(AUTH) {
            let provider = Arc::new(GrokProvider::new(CredentialStore::for_provider(
                PROVIDER_ID,
            )));
            let registered = Disposable::from_fn({
                let registration = manager.register(provider);
                move || registration.unregister()
            });
            manager.refresh_models_if_stale(PROVIDER_ID, MODELS_MAX_AGE);
            return Ok(Some(registered));
        }
        Ok(None)
    })
}

/// 把 `AuthManager` 挂成 named service `"auth"`。
pub fn auth_manager() -> Plugin {
    plugin("auth-manager", Inject::new(), |ctx, _: &()| {
        Ok(Some(ctx.provide(
            AUTH,
            AuthManager::with_listener(changed_event(ctx)),
        )?))
    })
}

/// provider 插件用它把自己注册进来。回的 `Disposable` 交给插件持有。
pub fn register_provider(ctx: &Context, provider: Arc<dyn AuthProvider>) -> Option<Disposable> {
    ctx.get::<AuthManager>(AUTH).map(|manager| {
        let registration = manager.register(provider);
        Disposable::from_fn(move || registration.unregister())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;
    use std::time::Duration;

    use dock_base::auth::{
        AccountKey, AccountSummary, AuthError, AuthFuture, Lease, LoginRequest, LoginUi,
        LogoutOutcome, ProviderInfo, RemoteModel, Retry, WirePolicy,
    };

    /// 只为看注册 / 注销与事件：测试碰不到的方法一律报错。
    struct Fake(WirePolicy);

    fn nope<T: Send + 'static>() -> AuthFuture<'static, Result<T, AuthError>> {
        Box::pin(async {
            Err(AuthError::Rejected {
                code: "fake".into(),
                detail: "fake".into(),
            })
        })
    }

    impl AuthProvider for Fake {
        fn id(&self) -> &'static str {
            "fake"
        }
        fn info(&self) -> ProviderInfo {
            ProviderInfo {
                display_name: "Fake",
                usage_url: None,
            }
        }
        fn wire_policy(&self) -> &WirePolicy {
            &self.0
        }
        fn login<'a>(
            &'a self,
            _ui: &'a dyn LoginUi,
            _req: LoginRequest,
        ) -> AuthFuture<'a, Result<AccountKey, AuthError>> {
            nope()
        }
        fn accounts(&self) -> Vec<AccountSummary> {
            Vec::new()
        }
        fn active_account(&self) -> Option<AccountKey> {
            None
        }
        fn set_active(&self, _account_id: &str) -> Result<AccountKey, AuthError> {
            Err(AuthError::Rejected {
                code: "fake".into(),
                detail: "fake".into(),
            })
        }
        fn lease<'a>(
            &'a self,
            _acct: &'a AccountKey,
            _min_valid: Duration,
        ) -> AuthFuture<'a, Result<Lease, AuthError>> {
            nope()
        }
        fn on_unauthorized<'a>(
            &'a self,
            _lease: &'a Lease,
        ) -> AuthFuture<'a, Result<Retry, AuthError>> {
            nope()
        }
        fn logout<'a>(
            &'a self,
            _acct: &'a AccountKey,
            _revoke: bool,
        ) -> AuthFuture<'a, Result<LogoutOutcome, AuthError>> {
            nope()
        }
        fn models<'a>(
            &'a self,
            _acct: &'a AccountKey,
        ) -> AuthFuture<'a, Result<Vec<RemoteModel>, AuthError>> {
            nope()
        }
        fn classify(&self, _status: u16, _body: &[u8]) -> Option<AuthError> {
            None
        }
    }

    /// 鉴权拆成 dock-auth 后，事件与卸载由这里的接线接回插件树：注册 / 卸下 provider
    /// 都要在树上发 `AUTH_CHANGED`（网关靠它推「订阅通道变了」），`Disposable` 要真的卸下。
    #[tokio::test]
    async fn registering_and_disposing_a_provider_emits_auth_changed() {
        let root = Context::new();
        root.plugin(auth_manager(), ())
            .unwrap()
            .wait()
            .await
            .unwrap();
        let seen: Arc<Mutex<Vec<String>>> = Arc::default();
        let _listener = root
            .on(AUTH_CHANGED, {
                let seen = seen.clone();
                move |provider: &String| seen.lock().unwrap().push(provider.clone())
            })
            .unwrap();

        let disposable = register_provider(&root, Arc::new(Fake(WirePolicy::default())))
            .expect("auth-manager 已挂载");
        let manager = root.get::<AuthManager>(AUTH).unwrap();
        assert!(manager.provider("fake").is_some());
        assert_eq!(*seen.lock().unwrap(), vec!["fake".to_string()]);

        disposable.dispose_sync();
        assert!(manager.provider("fake").is_none(), "卸载后 provider 要拿掉");
        assert_eq!(
            *seen.lock().unwrap(),
            vec!["fake".to_string(), "fake".to_string()]
        );
    }
}
