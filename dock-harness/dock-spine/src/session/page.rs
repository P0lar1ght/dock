//! 一页（主会话 / 一个分页）的身份服务 `"page"`。
//!
//! 子代理把 `"sessions"` 隔离成自己的日志，但不隔离 `"page"`：画布、定时任务、MCP App、
//! 智能授权要的是「调用者所在那一页」的会话，经这里找回去。以前借按页挂的 `"planMode"`
//! 找，计划模式删掉之后单独留这一颗。

use std::sync::Arc;

use cordis::{plugin, Context, Inject, Plugin};

use crate::names::{PAGE, SESSIONS};
use crate::session::log::Sessions;

/// Named `"page"` service. Live-lookup; do not capture the Arc.
pub struct Page {
    ctx: Context,
}

impl Page {
    /// 这一页的会话日志（挂载这颗服务的那棵子树上的 `"sessions"`）。
    pub fn sessions(&self) -> Option<Arc<Sessions>> {
        self.ctx.get::<Sessions>(SESSIONS)
    }
}

/// 每一页挂一份：根会话在 `install_app` 里，分页在开页时（`"page"` 在
/// [`crate::host::tabs::PER_TAB_SERVICES`] 里，按页隔离）。
pub fn page_service() -> Plugin {
    plugin("page", Inject::new(), |ctx, _: &()| {
        ctx.provide(PAGE, Page { ctx: ctx.clone() })?;
        Ok(None)
    })
}

/// `exec` 所在那一页的会话；子代理拿到的是父页的。没挂 `"page"`（精简装配）时退回
/// `exec` 自己的 `"sessions"`。
pub fn page_sessions(exec: &Context) -> Option<Arc<Sessions>> {
    exec.get::<Page>(PAGE)
        .and_then(|p| p.sessions())
        .or_else(|| exec.get::<Sessions>(SESSIONS))
}
