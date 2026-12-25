//! `status/*`：插件的状态项（`"status.items"`，含 `hud` 插槽）投给 GUI。
//!
//! - `status/list { threadId? }` → `{ items: [{ id, text, tone, tooltip, surface }] }`：
//!   文字是插件给的内容，只给受信连接（同 `surface/get`）。带 `threadId` 给那个会话看到的
//!   （它自己的优先，没有用共用的），`null` 只给共用的，不带给最近写的（老客户端）。
//! - 推送 `status/changed { id }`（连接级）：状态项增删改了，或 `hud` 插槽变了。

use serde_json::{json, Value};

use cordis::{plugin, Inject, Plugin};
use dock_spine::{
    StatusItems, TuiSlots, STATUS_CHANGED, STATUS_ITEMS, TUI_SLOTS, TUI_SLOTS_CHANGED,
};

use crate::handle::GatewayHandle;
use crate::methods::{method, register_methods, GatewayMethods, MethodPolicy, GATEWAY_METHODS};
use crate::protocol::{self, RpcError};
use crate::threads;

/// 状态项这一块：`status/list` 与推送 `status/changed`。
pub fn gateway_status() -> Plugin {
    plugin(
        "gateway.status",
        Inject::from([GATEWAY_METHODS]),
        |ctx, _: &()| {
            register_methods(
                ctx,
                vec![(
                    protocol::STATUS_LIST,
                    MethodPolicy {
                        trusted_only: true,
                        ..MethodPolicy::default()
                    },
                    method(|gw, params| async move { list(&gw, &params) }),
                )],
            )?;
            // 状态项本身变了推一条；插槽变了只在它是 `hud`（也在列表里）或刚被注销
            // （可能是 `hud`）时推，正文重画不推。
            let mut listeners = Vec::new();
            for event in [STATUS_CHANGED, TUI_SLOTS_CHANGED] {
                let live = ctx.clone();
                listeners.push(ctx.on(event, move |id: &String| {
                    if event == TUI_SLOTS_CHANGED {
                        let hud_or_gone = live
                            .get::<TuiSlots>(TUI_SLOTS)
                            .is_none_or(|slots| slots.get(id).is_none_or(|h| h.hud()));
                        if !hud_or_gone {
                            return;
                        }
                    }
                    if let Some(table) = live.get::<GatewayMethods>(GATEWAY_METHODS) {
                        table.notify(protocol::STATUS_CHANGED, json!({ "id": id }));
                    }
                })?);
            }
            ctx.effect("gateway.status.changed", |scope| {
                for l in listeners {
                    scope.own(l);
                }
                Ok(())
            })?;
            Ok(None)
        },
    )
}

/// 没挂状态项服务就是空表，不报错。
fn list(gateway: &GatewayHandle, params: &Value) -> Result<Value, RpcError> {
    let items: Vec<Value> = gateway
        .ctx()
        .get::<StatusItems>(STATUS_ITEMS)
        .map(|s| match params.get("threadId") {
            None => s.list(),
            Some(Value::Null) => s.list_for(None),
            Some(_) => {
                // 没开着的会话：线程 id 就是会话 id。
                let id = threads::thread_param(params);
                let id = threads::resolve(gateway, &id).map_or(id, |page| page.session_id());
                s.list_for(Some(&id))
            }
        })
        .unwrap_or_default()
        .into_iter()
        .map(|i| {
            json!({
                "id": i.id,
                "text": i.text,
                "tone": i.tone.as_str(),
                "tooltip": i.tooltip,
                "surface": i.surface,
            })
        })
        .collect();
    Ok(json!({ "items": items }))
}
