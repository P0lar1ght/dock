//! Live-looked-up permission gate. Tools call [`Permissions::request`]; the TUI
//! resolves the front of the queue. Do not capture this Arc in a long-lived closure.
//!
//! 队列本身在 `dock_guardrail::permissions`；这里把它按页接上：队列变了发
//! [`PERMISSION_EVENT`]，子代理档位改了发 [`SUBAGENT_CHANGED`]，档位现查这一页的
//! [`AppSettings`]，无人值守的运行现查 [`Sessions::run_approval`]。

use std::sync::Arc;

use cordis::{plugin, Context, Inject, Plugin};

pub use dock_guardrail::permissions::{
    Decision, GateHost, PermissionPrompt, Permissions, RunApproval,
};

use crate::host::settings::AppSettings;
use crate::names::{PERMISSIONS, PERMISSION_EVENT, SESSIONS, SETTINGS, SUBAGENT_CHANGED};
use crate::session::log::Sessions;
use crate::tools::task::SubagentChanged;

/// 挂在 `ctx` 这一页上的权限队列。
pub fn permissions_on(ctx: &Context) -> Permissions {
    let changed = ctx.clone();
    let agent = ctx.clone();
    let mode = ctx.clone();
    let run = ctx.clone();
    Permissions::new(GateHost {
        changed: Arc::new(move || changed.emit(PERMISSION_EVENT, ())),
        agent_changed: Arc::new(move |id: &str| {
            agent.emit(SUBAGENT_CHANGED, SubagentChanged { id: id.into() })
        }),
        page_mode: Arc::new(move || {
            mode.get::<AppSettings>(SETTINGS)
                .map(|s| s.permission_mode())
        }),
        run_approval: Arc::new(move || {
            run.get::<Sessions>(SESSIONS).and_then(|s| s.run_approval())
        }),
    })
}

pub fn permissions() -> Plugin {
    plugin("permissions", Inject::new(), |ctx, _: &()| {
        Ok(Some(ctx.provide(PERMISSIONS, permissions_on(ctx))?))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::settings::PermissionMode;
    use dock_base::acp::PermissionOptionKind;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Mutex;

    /// 接线：队列变了发 `PERMISSION_EVENT`（各端靠它刷新审批框），子代理档位改了发
    /// `SUBAGENT_CHANGED`，档位现查这一页的设置。
    #[tokio::test]
    async fn permissions_on_wires_events_and_the_page_mode() {
        let ctx = Context::new();
        let settings = AppSettings::new("x");
        settings.set_permission_mode(PermissionMode::Ask);
        let _s = ctx.provide(SETTINGS, settings).unwrap();
        let events = Arc::new(AtomicUsize::new(0));
        let _on_perm = ctx
            .on(PERMISSION_EVENT, {
                let events = events.clone();
                move |_: &()| {
                    events.fetch_add(1, Ordering::SeqCst);
                }
            })
            .unwrap();
        let changed = Arc::new(Mutex::new(Vec::<String>::new()));
        let _on_agent = ctx
            .on(SUBAGENT_CHANGED, {
                let changed = changed.clone();
                move |c: &SubagentChanged| changed.lock().unwrap().push(c.id.to_string())
            })
            .unwrap();
        let perms = Arc::new(permissions_on(&ctx));
        assert_eq!(perms.effective_mode(None), PermissionMode::Ask);

        let asked = tokio::spawn({
            let perms = perms.clone();
            async move { perms.request("bash", "$ touch x").await }
        });
        while perms.front().is_none() {
            tokio::task::yield_now().await;
        }
        assert_eq!(events.load(Ordering::SeqCst), 1, "入队要发事件");
        assert!(perms.resolve(PermissionOptionKind::AllowOnce));
        assert!(asked.await.unwrap());
        assert_eq!(events.load(Ordering::SeqCst), 2, "解掉要发事件");

        ctx.get::<AppSettings>(SETTINGS)
            .unwrap()
            .set_permission_mode(PermissionMode::Allow);
        assert_eq!(
            perms.effective_mode(None),
            PermissionMode::Allow,
            "档位现查"
        );

        perms.set_agent_mode("kid", Some(PermissionMode::Ask));
        assert_eq!(*changed.lock().unwrap(), vec!["kid".to_string()]);
    }
}
