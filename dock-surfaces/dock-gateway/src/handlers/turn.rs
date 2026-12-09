use serde_json::{json, Value};

use dock_spine::{SessionRef, SESSION_PORT};
use dock_spine::{Sessions, UserImage, SESSIONS};

use crate::handle::GatewayHandle;
use crate::protocol::RpcError;
use crate::threads::{self, Page};

pub fn start(gateway: &GatewayHandle, params: Value) -> Result<Value, RpcError> {
    submit(gateway, params, true)
}

pub fn enqueue(gateway: &GatewayHandle, params: Value) -> Result<Value, RpcError> {
    submit(gateway, params, false)
}

/// 插话：一轮在跑就在下一个步骤边界并进这一轮（不打断采样和工具）；空闲时
/// 等同 `turn/start`。要「停掉这一轮马上发」用 `turn/start`。
pub fn steer(gateway: &GatewayHandle, params: Value) -> Result<Value, RpcError> {
    let thread_id = threads::thread_param(&params);
    let page = threads::resolve(gateway, &thread_id)?;
    let mut message = params
        .get("message")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    reject_removed_intent(&params)?;
    let images = resolve_turn_images(gateway, &page, &params)?;
    // 落盘 + 登记：等待送达的那段时间里客户端要按摘要取像素（`item/image`）。
    let images = publish_images(&page, images);
    if !images.is_empty() {
        message = with_image_chips(&message, images.len());
    }
    if message.trim().is_empty() {
        return Err(RpcError::invalid_params("message is required"));
    }
    apply_turn_intent(&page, &params, &message)?;
    let port = session_port(&page)?;
    let working = port.working();
    // 插话在投影里开一轮新的（上一轮报 steered 收尾）；空闲时就是马上开的那一轮。提交前取。
    let turn_id = gateway.next_turn_id(&page.identity, 0);
    port.steer(message, images);
    Ok(json!({
        "threadId": thread_id,
        "turnId": turn_id,
        "status": if working { "steering" } else { "running" }
    }))
}

/// 把一条排队的消息改成插话（`queueId` 省略 = 最早那条）。只对开着的页有意义。
pub fn queue_steer(gateway: &GatewayHandle, params: Value) -> Result<Value, RpcError> {
    let id = params
        .get("queueId")
        .and_then(Value::as_str)
        .map(|s| s.to_string());
    let thread_id = threads::thread_param(&params);
    let steered = match open_or_none(threads::resolve(gateway, &thread_id))? {
        Some(page) => {
            let port = session_port(&page)?;
            let known = port
                .queued_prompts()
                .iter()
                .any(|q| id.as_ref().is_none_or(|want| &q.id == want));
            if known {
                port.steer_queued(id.clone());
            }
            known
        }
        None => false,
    };
    Ok(json!({
        "threadId": thread_id,
        "queueId": id.unwrap_or_default(),
        "steered": steered
    }))
}

pub fn cancel(gateway: &GatewayHandle, params: Value) -> Result<Value, RpcError> {
    // 关着的页没有在跑的一轮：没什么可停的。
    let Some(page) = open_or_none(threads::resolve_param(gateway, &params))? else {
        return Ok(json!({ "cancelled": false }));
    };
    let port = session_port(&page)?;
    port.cancel();
    Ok(json!({ "cancelled": true }))
}

pub fn queue_list(gateway: &GatewayHandle, params: Value) -> Result<Value, RpcError> {
    let thread_id = threads::thread_param(&params);
    // 队列跟着页走，关着的页队列是空的。
    let Some(page) = open_or_none(threads::resolve(gateway, &thread_id))? else {
        return Ok(json!({ "active": Value::Null, "items": [] }));
    };
    let port = session_port(&page)?;
    // 先列等着送达的插话（它们会比任何排队的消息先进模型），再列排队的。
    let steers = page
        .ctx
        .get::<Sessions>(SESSIONS)
        .map(|s| s.pending_steers())
        .unwrap_or_default();
    let mut items: Vec<Value> = steers
        .into_iter()
        .map(|s| {
            json!({
                "id": s.id,
                "threadId": thread_id,
                "message": s.text,
                "kind": "steer",
                "status": "pending",
                "images": image_refs_json(&s.images),
                "createdAt": 0,
                "updatedAt": 0
            })
        })
        .collect();
    items.extend(port.queued_prompts().into_iter().map(|q| {
        json!({
            "id": q.id,
            "threadId": thread_id,
            "message": q.text,
            "kind": "queue",
            "status": "queued",
            "images": image_refs_json(&q.images),
            "createdAt": 0,
            "updatedAt": 0
        })
    }));
    let active = if port.working() {
        json!({
            "threadId": thread_id,
            "turnId": "live",
            "status": "running"
        })
    } else {
        Value::Null
    };
    Ok(json!({ "active": active, "items": items }))
}

pub fn queue_remove(gateway: &GatewayHandle, params: Value) -> Result<Value, RpcError> {
    let id = params
        .get("queueId")
        .and_then(Value::as_str)
        .map(|s| s.to_string());
    let thread_id = threads::thread_param(&params);
    let removed = match open_or_none(threads::resolve(gateway, &thread_id))? {
        // 还没送达的插话也能撤（id 前缀 `steer-`）。
        Some(page) => {
            let steer = id.as_deref().and_then(|want| {
                page.ctx
                    .get::<Sessions>(SESSIONS)
                    .and_then(|s| s.take_steer(want))
            });
            steer.is_some() || session_port(&page)?.take_queued(id.clone()).is_some()
        }
        None => false,
    };
    Ok(json!({
        "threadId": thread_id,
        "queueId": id.unwrap_or_default(),
        "removed": removed
    }))
}

/// `thread_not_open` → `None`（停止、队列这类方法对关着的页回空结果，不开页）。
fn open_or_none(page: Result<Page, RpcError>) -> Result<Option<Page>, RpcError> {
    match page {
        Ok(page) => Ok(Some(page)),
        Err(e) if e.details_code == "thread_not_open" => Ok(None),
        Err(e) => Err(e),
    }
}

/// `send_now`：一轮在跑时停掉它、马上发这一条（`turn/start`）；否则排队。
fn submit(gateway: &GatewayHandle, params: Value, send_now: bool) -> Result<Value, RpcError> {
    let thread_id = threads::thread_param(&params);
    let page = threads::resolve(gateway, &thread_id)?;
    let mut message = params
        .get("message")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    reject_removed_intent(&params)?;
    let images = resolve_turn_images(gateway, &page, &params)?;
    // 落盘 + 登记：等待送达的那段时间里客户端要按摘要取像素（`item/image`）。
    let images = publish_images(&page, images);
    if !images.is_empty() {
        message = with_image_chips(&message, images.len());
    }
    if message.trim().is_empty() {
        return Err(RpcError::invalid_params("message is required"));
    }
    apply_turn_intent(&page, &params, &message)?;
    let port = session_port(&page)?;
    let working = port.working();
    let queued = working && !send_now;
    // 提交前取这一条会落在哪一轮：空闲 / 停止并发送是下一轮；排队要等在跑的这一轮和
    // 排在前面的都跑完。提交之后再取，这一轮可能已经开出来，就差一位了。
    let ahead = if queued {
        port.queued_prompts().len() as u64
    } else {
        0
    };
    let turn_id = gateway.next_turn_id(&page.identity, ahead);
    // 图绑在这条消息上：排队 / 插话 / 送达都不换主人（不再塞进会话的图片槽 ——
    // 那个槽只有一格，多条排队消息各自带图会互相顶掉）。
    port.submit_with_images(message, images, send_now);
    let status = if queued { "queued" } else { "running" };
    Ok(json!({
        "threadId": thread_id,
        "turnId": turn_id,
        "status": status
    }))
}

/// 入队 / 插话前把图落盘（内容寻址）并登记到会话的「未送达图」表。
///
/// 等待送达的那段时间里客户端要显示缩略图 —— 按摘要来取（`item/image`），
/// 所以像素这时就得在 blob 库里。落进历史后这张表就不用管了（走会话内那条路）。
fn publish_images(page: &Page, images: Vec<UserImage>) -> Vec<UserImage> {
    if images.is_empty() {
        return images;
    }
    let mut out = Vec::with_capacity(images.len());
    for image in images {
        let mut image = image;
        if image.digest.is_none() {
            image.digest = Some(dock_spine::digest_of(&image.data));
        }
        // 落盘（写不进去也不拦：这张图这一轮照样能用，只是等待期间取不到像素）。
        if let Some(reference) = dock_spine::store_user_image(&image) {
            image.digest = Some(reference.digest.clone());
            image.mime = reference.mime.clone();
            image.width = reference.width;
            image.height = reference.height;
        }
        out.push(image);
    }
    if let Some(sessions) = page.ctx.get::<Sessions>(SESSIONS) {
        sessions.publish_images(out.clone());
    }
    out
}

/// 队列项 / 插话项里的图摘要（客户端按它取像素）。
fn image_refs_json(images: &[UserImage]) -> Vec<Value> {
    images
        .iter()
        .filter_map(|img| {
            let digest = img.digest.clone()?;
            Some(json!({
                "digest": digest,
                "mimeType": img.mime,
                "width": img.width,
                "height": img.height,
            }))
        })
        .collect()
}

fn resolve_turn_images(
    gateway: &GatewayHandle,
    page: &Page,
    params: &Value,
) -> Result<Vec<UserImage>, RpcError> {
    let Some(list) = params.get("imageInputs").and_then(Value::as_array) else {
        return Ok(Vec::new());
    };
    if list.len() > 4 {
        return Err(RpcError::app(
            "image_input_invalid",
            "A Turn accepts 1-4 images",
        ));
    }
    let mut out = Vec::with_capacity(list.len());
    for item in list {
        if let Some(reuse) = item.get("reuseTurnId").and_then(Value::as_str) {
            out.extend(reuse_turn_images(page, reuse)?);
            continue;
        }
        let id = item
            .get("id")
            .and_then(Value::as_str)
            .ok_or_else(|| RpcError::invalid_params("imageInputs.id is required"))?;
        let digest = item
            .get("digest")
            .and_then(Value::as_str)
            .ok_or_else(|| RpcError::invalid_params("imageInputs.digest is required"))?;
        out.push(gateway.take_image(id, digest)?.into());
    }
    Ok(out)
}

fn reuse_turn_images(page: &Page, turn_id: &str) -> Result<Vec<UserImage>, RpcError> {
    let Some(sessions) = page.ctx.get::<Sessions>(SESSIONS) else {
        return Err(RpcError::app("unavailable", "sessions is not mounted"));
    };
    let index = turn_id
        .strip_prefix('t')
        .and_then(|n| n.parse::<usize>().ok())
        .and_then(|n| n.checked_sub(1));
    let Some(index) = index else {
        return Err(RpcError::invalid_params("reuseTurnId is invalid"));
    };
    let rows = sessions.user_images();
    rows.get(index)
        .cloned()
        .filter(|row| !row.is_empty())
        .ok_or_else(|| {
            RpcError::app(
                "image_input_invalid",
                "No reusable screenshot Turn is available",
            )
        })
}

fn with_image_chips(message: &str, count: usize) -> String {
    let mut chips = String::new();
    for i in 1..=count {
        let chip = format!("[Image #{i}]");
        if message.contains(&chip) {
            continue;
        }
        if !chips.is_empty() {
            chips.push(' ');
        }
        chips.push_str(&chip);
    }
    if chips.is_empty() {
        return message.to_string();
    }
    if message.trim().is_empty() {
        chips
    } else {
        format!("{chips} {message}")
    }
}

/// `intent.mode: "plan"` 是旧客户端的「先出方案、别动手」：以前这一轮进计划门，写入被挡到
/// 用户批准。计划模式删了，静默照常跑会让旧客户端以为写入还被挡着，在「始终允许」或智能
/// 授权下真的改了东西。所以明确拒掉，图片落盘、开轮之前就拒。
fn reject_removed_intent(params: &Value) -> Result<(), RpcError> {
    let mode = params
        .get("intent")
        .and_then(|v| v.get("mode"))
        .and_then(Value::as_str)
        .unwrap_or("default");
    if mode == "plan" {
        return Err(RpcError::app(
            "unsupported",
            "计划模式已删除：想先看方案就直接说「先给方案，别改」，或者派只读的 plan 子代理",
        ));
    }
    Ok(())
}

fn apply_turn_intent(page: &Page, params: &Value, message: &str) -> Result<(), RpcError> {
    let intent = params.get("intent");
    let goal_intent = intent.and_then(|v| v.get("goal"));
    let op = goal_intent
        .and_then(|g| g.get("operation"))
        .and_then(Value::as_str)
        .unwrap_or("");
    if op.is_empty() {
        return Ok(());
    }
    let Some(goal) = page.ctx.get::<dock_spine::Goal>(dock_spine::GOAL) else {
        return Ok(());
    };
    match op {
        "start" => {
            let objective = goal_intent
                .and_then(|g| g.get("objective"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(message.trim());
            goal.start(objective)
                .map_err(|e| RpcError::app("goal_conflict", e))?;
        }
        "resume" => {
            let _ = goal.resume();
        }
        _ => {}
    }
    Ok(())
}

fn session_port(page: &Page) -> Result<std::sync::Arc<SessionRef>, RpcError> {
    page.ctx
        .get::<SessionRef>(SESSION_PORT)
        .ok_or_else(|| RpcError::app("unavailable", "session.port is not mounted"))
}
