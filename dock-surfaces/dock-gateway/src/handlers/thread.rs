use std::collections::HashMap;
use std::path::PathBuf;
use std::time::UNIX_EPOCH;

use base64::Engine;
use dock_spine::LogEvent;
use serde_json::{json, Value};

use dock_spine::{
    apply_restored_preset, session_cwd, session_space, AgentPresets, ApplyRestoredPreset,
    ArchivedSession, Roster, RosterEntry, Sessions, AGENT_PRESETS, ROSTER, SESSIONS,
};
use dock_spine::{
    Goal, SessionRef, Slash, Subagents, Tabs, GOAL, SESSION_PORT, SLASH, SUBAGENTS, TABS,
};

use crate::handle::GatewayHandle;
use crate::protocol::{self, RpcError, LIVE_THREAD_ID};
use crate::threads::{self, Page};
use crate::transcript::{compact_stream_deltas, Transcript};

/// 订阅：分页身份 → 客户端订阅时用的 `threadId`（第 1 页可以按 `live` 也可以按
/// 会话 id 订，推送时用它订的那个）。
pub type Subscriptions = HashMap<String, String>;

pub fn list(gateway: &GatewayHandle, params: Value) -> Result<Value, RpcError> {
    if params.get("scope").and_then(Value::as_str) == Some("all") {
        return list_all(gateway);
    }
    let sessions = live_sessions(gateway)?;
    let workspace_id = protocol::DEFAULT_WORKSPACE_ID;
    let mut threads = vec![live_summary(&sessions, workspace_id)];
    for item in sessions.archived() {
        threads.push(archived_summary(&item, workspace_id));
    }
    Ok(json!({ "threads": threads }))
}

/// `thread/search { query, cwd?, limit? }`：按标题和用户消息搜落盘会话（全部目录），
/// 每条带一小段命中处的纯文本片段（只命中标题时为 `null`）。还没落过盘的内容搜不到。
pub fn search(params: Value) -> Result<Value, RpcError> {
    let query = text(&params, "query")?;
    let cwd = params.get("cwd").and_then(Value::as_str);
    let limit = params
        .get("limit")
        .and_then(Value::as_u64)
        .unwrap_or(50)
        .clamp(1, 200) as usize;
    dock_spine::ensure_session_search();
    let hits: Vec<Value> = dock_spine::session_search::search(&query, cwd, limit)
        .into_iter()
        .map(|h| {
            json!({
                "threadId": h.session_id,
                "title": h.title,
                "cwd": h.cwd,
                "snippet": h.snippet,
                "updatedAt": h.updated_at_unix.max(0) as u64 * 1000
            })
        })
        .collect();
    Ok(json!({ "hits": hits }))
}

/// `thread/list { scope: "all" }`：所有开着的页 + 所有目录下的落盘会话，`id` 一律是
/// 会话 id（第 1 页另带 `alias: "live"`），带 `cwd` 与 `open`。GUI 左侧项目树用。
fn list_all(gateway: &GatewayHandle) -> Result<Value, RpcError> {
    let mut threads = Vec::new();
    let mut open_ids = std::collections::HashSet::new();
    let tabs = gateway.ctx().get::<Tabs>(TABS);
    for page in threads::open_pages(gateway) {
        let sessions = page.sessions()?;
        let id = page.session_id();
        // 侧边聊天不是会话列表里的一项（不落盘，跟着主会话走）。
        if tabs.as_ref().is_some_and(|t| t.is_aside(&id)) {
            continue;
        }
        open_ids.insert(id.clone());
        let mut item = live_summary(&sessions, protocol::DEFAULT_WORKSPACE_ID);
        item["id"] = json!(id);
        item["cwd"] = json!(session_cwd(&page.ctx).display().to_string());
        item["sandbox"] = json!(session_space(&page.ctx));
        item["open"] = json!(true);
        item["presetId"] = page_preset(&page);
        // 同 `open_summary`：从哪分出来的，根会话是 null。
        item["lineage"] = json!(sessions.lineage());
        stamp_chat(&mut item);
        if page.is_root() {
            item["alias"] = json!(LIVE_THREAD_ID);
        }
        let dir = sessions.existing_session_dir();
        crate::handlers::subagent::stamp_counts(gateway, &mut item, Some(&page), dir);
        threads.push(item);
    }
    for entry in roster_entries(gateway) {
        if open_ids.contains(&entry.id) {
            continue;
        }
        let mut item = roster_summary(&entry);
        let dir = dock_spine::sessions_cwd_dir(&entry.cwd).join(&entry.id);
        crate::handlers::subagent::stamp_counts(gateway, &mut item, None, Some(dir));
        threads.push(item);
    }
    Ok(json!({ "threads": threads }))
}

/// `thread/start`（不带 `cwd`）：老语义，第 1 页开新会话（嵌入页的「新会话」）。带 `cwd`
/// 的走 [`start_at`]。
///
/// 还在跑就先停、等它停下再归档（同 `thread/rewind`）：不然这一轮接着跑进新会话，收尾的
/// 事件也落进新会话的记录。归档、清空走 `"slash"` 表里的 `/new`——旧会话的子代理、目标
/// 一起收掉，和终端里敲 `/new` 一样；表里没有 `/new` 时退回只归档清空。
pub async fn start(gateway: &GatewayHandle, params: Value) -> Result<Value, RpcError> {
    let sessions = live_sessions(gateway)?;
    if let Some(port) = gateway.ctx().get::<SessionRef>(SESSION_PORT) {
        settle(&port, "再开新会话").await?;
    }
    let ran_new = match gateway.ctx().get::<Slash>(SLASH) {
        Some(slash) => slash.run(gateway.ctx(), "new", "").await.is_some(),
        None => false,
    };
    if !ran_new {
        sessions.archive_current();
        sessions.clear();
    }
    if let Some(title) = params.get("title").and_then(Value::as_str) {
        sessions.set_live_title(title);
    }
    gateway.reset_transcript();
    Ok(json!({
        "thread": live_summary(&sessions, protocol::DEFAULT_WORKSPACE_ID)
    }))
}

pub fn rename(gateway: &GatewayHandle, params: Value) -> Result<Value, RpcError> {
    let id = canonical(gateway, text(&params, "threadId")?);
    let title = text(&params, "title")?;
    if let Some(page) = open_other_page(gateway, &id) {
        page.sessions()?.set_live_title(&title);
        return Ok(json!({ "ok": true, "thread": open_summary(&page)? }));
    }
    let sessions = live_sessions(gateway)?;
    if id == LIVE_THREAD_ID {
        sessions.set_live_title(&title);
        return Ok(json!({
            "ok": true,
            "thread": live_summary(&sessions, protocol::DEFAULT_WORKSPACE_ID)
        }));
    }
    if let Some(item) = sessions.rename_archived(&id, &title) {
        return Ok(json!({
            "ok": true,
            "thread": archived_summary(&item, protocol::DEFAULT_WORKSPACE_ID)
        }));
    }
    // 不在第 1 页目录的历史里：按名册找（别的目录下的落盘会话）。
    let title = title.trim();
    if title.is_empty() {
        return Err(RpcError::invalid_params("title is required"));
    }
    let (roster, mut entry) = roster_entry(gateway, &id)?;
    roster
        .rename(&id, &entry.cwd, title)
        .map_err(|e| RpcError::app("rename_failed", e.to_string()))?;
    entry.title = title.to_string();
    Ok(json!({ "ok": true, "thread": roster_summary(&entry) }))
}

/// `thread/archive`。归档第 1 页（`live`）时还在跑就先停、等它停下（同 `thread/start`）；
/// 和 `/new` 一样把旧会话的子代理、目标、计划一起收掉。
pub async fn archive(gateway: &GatewayHandle, params: Value) -> Result<Value, RpcError> {
    let id = canonical(
        gateway,
        text(&params, "threadId").unwrap_or_else(|_| LIVE_THREAD_ID.into()),
    );
    reject_open_other_page(gateway, &id)?;
    let sessions = live_sessions(gateway)?;
    if id != LIVE_THREAD_ID {
        let item = sessions
            .archived()
            .into_iter()
            .find(|s| s.id == id)
            .ok_or_else(|| RpcError::app("not_found", format!("thread {id} not found")))?;
        return Ok(json!({ "thread": archived_summary(&item, protocol::DEFAULT_WORKSPACE_ID) }));
    }
    if let Some(port) = gateway.ctx().get::<SessionRef>(SESSION_PORT) {
        settle(&port, "再归档").await?;
    }
    match sessions.archive_current() {
        Some(item) => {
            // 只收这一页的子代理：`"subagents"` 是全局一份、按父会话分账。
            if let Some(sub) = gateway.ctx().get::<Subagents>(SUBAGENTS) {
                sub.cancel_session(sessions.identity());
                sub.open_admission_for(sessions.identity());
            }
            sessions.clear();
            if let Some(goal) = gateway.ctx().get::<Goal>(GOAL) {
                goal.clear();
            }
            gateway.reset_transcript();
            Ok(json!({
                "thread": archived_summary(&item, protocol::DEFAULT_WORKSPACE_ID)
            }))
        }
        None => Ok(json!({
            "thread": live_summary(&sessions, protocol::DEFAULT_WORKSPACE_ID)
        })),
    }
}

pub fn delete(gateway: &GatewayHandle, params: Value) -> Result<Value, RpcError> {
    let id = canonical(gateway, text(&params, "threadId")?);
    reject_open_other_page(gateway, &id)?;
    if id == LIVE_THREAD_ID {
        return Err(RpcError::app(
            "invalid_params",
            "cannot delete the live thread; archive it first",
        ));
    }
    let sessions = live_sessions(gateway)?;
    if let Some(item) = sessions.remove_archived(&id) {
        return Ok(json!({
            "ok": true,
            "thread": archived_summary(&item, protocol::DEFAULT_WORKSPACE_ID)
        }));
    }
    let (roster, entry) = roster_entry(gateway, &id)?;
    roster
        .remove(&id, &entry.cwd)
        .map_err(|e| RpcError::app("delete_failed", e.to_string()))?;
    // 删掉的是日常聊天：它的目录空着就一起收掉。
    super::chat::remove_if_empty(&entry.cwd);
    Ok(json!({ "ok": true, "thread": roster_summary(&entry) }))
}

/// `thread/restore`：把归档的会话换回第 1 页（当前的那份归档）。还在跑就先停、等它停下。
pub async fn restore(gateway: &GatewayHandle, params: Value) -> Result<Value, RpcError> {
    let id = text(&params, "threadId")?;
    if id == LIVE_THREAD_ID {
        let sessions = live_sessions(gateway)?;
        return Ok(json!({
            "thread": live_summary(&sessions, protocol::DEFAULT_WORKSPACE_ID)
        }));
    }
    let sessions = live_sessions(gateway)?;
    // 先认出要恢复的那份再停：认不出的 id 别白白停掉正在跑的一轮。
    if !sessions.archived().iter().any(|s| s.id == id) {
        return Err(RpcError::app("not_found", format!("thread {id} not found")));
    }
    if let Some(port) = gateway.ctx().get::<SessionRef>(SESSION_PORT) {
        settle(&port, "再恢复").await?;
    }
    let stamped = sessions.archived_preset_id(&id);
    sessions.archive_current();
    if !sessions.restore(&id) {
        return Err(RpcError::app("not_found", format!("thread {id} not found")));
    }
    if let Some(presets) = gateway.ctx().get::<AgentPresets>(AGENT_PRESETS) {
        if let ApplyRestoredPreset::Failed { id, error } =
            apply_restored_preset(&presets, stamped.as_deref())
        {
            eprintln!("dock: thread/restore preset `{id}` not applied: {error}");
        }
    }
    gateway.reset_transcript();
    Ok(json!({
        "thread": live_summary(&sessions, protocol::DEFAULT_WORKSPACE_ID)
    }))
}

/// `thread/start { cwd, title?, presetId? }`：在 `cwd` 另开一页（不动第 1 页、不切
/// 终端里正在看的页），回它的会话 id。预设在创建时定下：给了 `presetId` 就只在这一
/// 页切过去并记进这份会话的 `meta.json`（不改全局默认）；不给就沿用新页继承来的。
/// `{ chat: true }` 不给 `cwd`：日常聊天，目录由网关新建（见 [`super::chat`]）。
pub async fn start_at(gateway: &GatewayHandle, params: Value) -> Result<Value, RpcError> {
    let chat = params.get("chat").and_then(Value::as_bool) == Some(true);
    if chat && params.get("cwd").is_some() {
        return Err(RpcError::invalid_params("chat 和 cwd 只能给一个"));
    }
    // 预设先验（下面），通过了才建日常聊天目录：校验失败不留空目录。
    let mut cwd = if chat {
        super::chat::chats_dir()
    } else {
        PathBuf::from(text(&params, "cwd")?)
    };
    let requested = params
        .get("presetId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    // 先验再开页：点名的预设不存在就报错，别留下一个空页。
    if let Some(id) = requested {
        let presets = gateway
            .ctx()
            .get::<AgentPresets>(AGENT_PRESETS)
            .ok_or_else(|| RpcError::app("unavailable", "预设服务没有挂载"))?;
        // 按这一页的项目找（现读盘）：项目层的预设只在它自己的项目里有，
        // 根上那份看不到；新页 fork 时同样会读到它。
        if presets.get_at(&cwd, id).is_none() {
            return Err(RpcError::invalid_params(format!("没有预设 {id}")));
        }
    }
    // Master 和目录绑定（dock_spine::bound_preset）：日常聊天一律 Master——客户端点名了别的
    // 也照 Master 开（老客户端会传当时选的预设）；项目里点名 Master 报错。
    let bound = if chat {
        Some(dock_spine::MASTER_PRESET_ID.to_string())
    } else {
        dock_spine::bound_preset(&cwd, requested).map_err(RpcError::invalid_params)?
    };
    let preset = bound.as_deref();
    if chat {
        cwd = super::chat::new_chat_dir()?;
    }
    let page = open_page(gateway, &cwd, None).await?;
    if let Some(id) = preset {
        if let Err(e) = apply_page_preset(&page, id) {
            // 开出来了但切不过去（预设坏了）：把这页关掉，不留半成品。
            if let Ok(tabs) = tabs(gateway) {
                let _ = tabs.close_session(&page.session_id()).await;
            }
            gateway.drop_page(&page.identity);
            return Err(RpcError::invalid_params(e));
        }
    }
    if let Some(title) = params.get("title").and_then(Value::as_str) {
        page.sessions()?.set_live_title(title);
    }
    // 一直不说话、又没人订阅的话由网关兜底关掉（见 `GatewayHandle::reap_drafts`）。
    gateway.mark_draft(&page.identity);
    Ok(json!({ "thread": open_summary(&page)? }))
}

/// `thread/open { threadId }`：把一份落盘会话开成一页（在它自己的 cwd 下），已经
/// 开着就回那一页。之后 `turn/start` 等都用这个 `threadId`。预设跟着会话走：
/// 这一页切回它 `meta.json` 记的那个（老会话没记就沿用新页继承的）。
pub async fn open(gateway: &GatewayHandle, params: Value) -> Result<Value, RpcError> {
    let id = text(&params, "threadId")?;
    let page = open_thread(gateway, &id).await?;
    Ok(json!({ "thread": open_summary(&page)? }))
}

/// `thread/fork { threadId, turnId?, title? }`：把会话分叉成一份新会话——新开一页（在来源
/// 的 cwd 下、不切终端里正在看的页），历史是来源截到 `turnId` 那一轮结束（下一条用户消息
/// 之前），不给 `turnId` 就是整份。模型、权限模式、预设从来源页继承；来源不动。回
/// `{ thread }`（新会话的摘要，`open: true`），之后 `turn/start` 用它的 `id` 接着聊。
///
/// 来源正在跑时只能从已经结束的轮次分叉：整份（或截到正在跑的那一轮）会带上半截的
/// 回复和没有结果的工具调用，回 `busy`。关着的会话先按需开页（同 `thread/open`）。
/// 侧边聊天不能分叉。新会话的标题是来源标题加「（分叉）」，给了 `title` 就用它。
pub async fn fork(gateway: &GatewayHandle, params: Value) -> Result<Value, RpcError> {
    let source_id = threads::thread_param(&params);
    let source = threads::resolve(gateway, &source_id)?;
    let sessions = source.sessions()?;
    let through = match params.get("turnId").and_then(Value::as_str) {
        Some(turn_id) => Some(
            gateway
                .user_ordinal(&source.identity, turn_id)
                .ok_or_else(|| RpcError::app("not_found", format!("没有用户消息 {turn_id}")))?,
        ),
        None => None,
    };
    // 快照前后各看一眼「在不在跑」：只在之后看的话，来源恰好在两步之间跑完当前轮，快照里
    // 是半截的回复，却不会回 `busy`。宁可多拒一次（用户再点一下），不带半截的轮次。
    let working = || {
        source
            .ctx
            .get::<SessionRef>(SESSION_PORT)
            .is_some_and(|port| port.working())
    };
    let was_working = working();
    let snapshot = sessions
        .fork_snapshot(through)
        .ok_or_else(|| RpcError::app("invalid_params", "这个会话还没有对话，先说点什么再分叉"))?;
    if (was_working || working()) && snapshot.whole {
        return Err(RpcError::app(
            "busy",
            "这一轮还在跑，等它停下再分叉，或者从更早的一轮分叉",
        ));
    }
    let title = params
        .get("title")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .map(str::to_string)
        .or_else(|| {
            snapshot
                .title
                .clone()
                .or_else(|| dock_spine::first_user_title(&snapshot.events))
                .map(|t| format!("{t}（分叉）"))
        });
    let cwd = session_cwd(&source.ctx);
    let tabs = tabs(gateway)?;
    let ctx = tabs
        .fork_session(&source.session_id(), &cwd, snapshot)
        .await
        .map_err(|e| RpcError::app("fork_failed", e))?;
    let page = adopt_page(gateway, ctx, &cwd);
    if let Some(title) = title {
        page.sessions()?.set_live_title(title);
    }
    Ok(json!({ "thread": open_summary(&page)? }))
}

/// 线程级方法按需开页：`threadId` 是关着的落盘会话就先照 `thread/open` 开成一页，
/// 客户端不用自己先 open。已开着（含 `live`）什么也不做；认不得的 id 回 `not_found`。
pub async fn open_on_demand(gateway: &GatewayHandle, params: &Value) -> Result<(), RpcError> {
    let id = threads::thread_param(params);
    if threads::resolve(gateway, &id).is_err() {
        open_thread(gateway, &id).await?;
    }
    Ok(())
}

/// 把落盘会话开成一页（在它自己的 cwd 下，预设切回会话记的那个）；已开着就回那一页。
async fn open_thread(gateway: &GatewayHandle, id: &str) -> Result<Page, RpcError> {
    let _opening = gateway.lock_opening().await;
    if let Ok(page) = threads::resolve(gateway, id) {
        return Ok(page);
    }
    let entry = roster_entries(gateway)
        .into_iter()
        .find(|e| e.id == id)
        .ok_or_else(|| RpcError::app("not_found", format!("thread {id} not found")))?;
    let page = open_page(gateway, &entry.cwd, Some(id)).await?;
    if let Some(preset) = entry.preset_id.as_deref() {
        // fail-open，和 `/resume` 一样：预设没了 / 坏了就用继承来的，只记一笔。
        if let Err(e) = apply_page_preset(&page, preset) {
            eprintln!("dock: thread/open preset `{preset}` not applied: {e}");
        }
    }
    Ok(page)
}

/// `thread/close { threadId }`：关掉那一页（会话留在磁盘上，随时能再 open）。
/// 第 1 页关不掉。
pub async fn close(gateway: &GatewayHandle, params: Value) -> Result<Value, RpcError> {
    let id = text(&params, "threadId")?;
    let page = threads::resolve(gateway, &id)?;
    close_page(gateway, page).await?;
    Ok(json!({ "ok": true, "threadId": id }))
}

/// 关掉一页（`thread/close`、没人要的空页兜底共用）：连它的侧边聊天、投影一起；
/// 没落盘的日常聊天连空目录一起收。第 1 页关不掉。
pub(crate) async fn close_page(gateway: &GatewayHandle, page: Page) -> Result<(), RpcError> {
    if page.is_root() {
        return Err(RpcError::app("invalid_params", "第 1 页（live）关不掉"));
    }
    let tabs = tabs(gateway)?;
    let before: Vec<String> = threads::open_pages(gateway)
        .into_iter()
        .map(|p| p.identity)
        .collect();
    let session_id = page.session_id();
    let home = session_space(&page.ctx).home;
    // 它的侧边聊天由 `Tabs::close` 一起关；这里把关掉的每一页的投影都丢掉。
    tabs.close_session(&session_id)
        .await
        .map_err(|e| RpcError::app("close_failed", e))?;
    // 没落盘的日常聊天（一句没说就关）：目录也收掉。落了盘的还要能再打开，留着。
    if !roster_entries(gateway).iter().any(|e| e.id == session_id) {
        super::chat::remove_if_empty(&home);
    }
    let after: std::collections::HashSet<String> = threads::open_pages(gateway)
        .into_iter()
        .map(|p| p.identity)
        .collect();
    for identity in before.iter().filter(|i| !after.contains(*i)) {
        gateway.drop_page(identity);
    }
    Ok(())
}

fn apply_page_preset(page: &Page, id: &str) -> Result<(), String> {
    let presets = page
        .ctx
        .get::<AgentPresets>(AGENT_PRESETS)
        .ok_or_else(|| "预设服务没有挂载".to_string())?;
    let applied = presets.pin(id)?;
    if let Ok(sessions) = page.sessions() {
        sessions.set_preset_id(Some(applied.id));
    }
    Ok(())
}

async fn open_page(
    gateway: &GatewayHandle,
    cwd: &std::path::Path,
    archived: Option<&str>,
) -> Result<Page, RpcError> {
    let tabs = tabs(gateway)?;
    let ctx = tabs
        .open_at(cwd, archived)
        .await
        .map_err(|e| RpcError::app("open_failed", e))?;
    Ok(adopt_page(gateway, ctx, cwd))
}

/// 刚开出来的一页纳入网关：按它的历史重建投影，装上项目的永久插件。
fn adopt_page(gateway: &GatewayHandle, ctx: cordis::Context, cwd: &std::path::Path) -> Page {
    let identity = ctx
        .get::<Sessions>(SESSIONS)
        .map(|s| s.identity().to_string())
        .unwrap_or_default();
    let page = Page { ctx, identity };
    // 从历史开的页带着整段对话：投影按它重建，订阅时才回放得出来。
    gateway.reset_page(&page);
    // 这个项目的永久插件（`<项目>/.dock/plugins`）跟着装上，和 TUI 从这里启动一样；
    // 没确认过的在这一页上问。
    crate::handlers::settings::boot_project_plugins(gateway, page.ctx.clone(), cwd.to_path_buf());
    page
}

fn tabs(gateway: &GatewayHandle) -> Result<std::sync::Arc<Tabs>, RpcError> {
    gateway
        .ctx()
        .get::<Tabs>(TABS)
        .ok_or_else(|| RpcError::app("unavailable", "分页服务没有挂载，开不了新线程"))
}

pub fn history(gateway: &GatewayHandle, params: Value) -> Result<Value, RpcError> {
    let id = threads::thread_param(&params);
    if let Ok(page) = threads::resolve(gateway, &id) {
        let sessions = page.sessions()?;
        // 开着的页投影里是一个 token 一条增量：并起来再给（见 `compact_stream_deltas`）。
        let events: Vec<Value> = compact_stream_deltas(gateway.history_since(&page.identity, 0))
            .into_iter()
            .map(|e| e.as_history_item_as(&id))
            .collect();
        let mut thread = live_summary(&sessions, protocol::DEFAULT_WORKSPACE_ID);
        thread["id"] = json!(id);
        return Ok(json!({
            "thread": thread,
            "messages": live_messages(&sessions, &id),
            "events": events
        }));
    }
    let sessions = live_sessions(gateway)?;
    if let Some(item) = sessions.archived().into_iter().find(|s| s.id == id) {
        return Ok(json!({
            "thread": archived_summary(&item, protocol::DEFAULT_WORKSPACE_ID),
            "messages": archived_messages(&item),
            "events": replayed_events(&id, &item)
        }));
    }
    // 别的目录下的会话：从跨目录名册读。
    let entry = roster_entries(gateway)
        .into_iter()
        .find(|e| e.id == id)
        .ok_or_else(|| RpcError::app("not_found", format!("thread {id} not found")))?;
    let archived = fresh_roster(gateway).session(&entry.id, &entry.cwd);
    let (messages, events) = match &archived {
        Some(item) => (messages_of(&item.events, &id), replayed_events(&id, item)),
        None => (Vec::new(), Vec::new()),
    };
    Ok(json!({
        "thread": roster_summary(&entry),
        "messages": messages,
        "events": events
    }))
}

/// 撤回 / 开新会话时等那一轮停下来的上限。取消是发信号，进程收尾、采样断流要一点时间。
const SETTLE: std::time::Duration = std::time::Duration::from_secs(5);

/// 停下正在跑的一轮、等它停住（`thread/rewind`、`thread/start` 共用）。`then` 是报错里
/// 「先……」之后要做的事（「再撤回」「再开新会话」）。
///
/// 还有排队的消息时拒绝：停下之后排队的会接着发出去，接着跑的东西就对不上了。
async fn settle(port: &SessionRef, then: &str) -> Result<(), RpcError> {
    let queued = || RpcError::app("queued", format!("还有排队的消息，先发出或删掉它们{then}"));
    if port.has_queued() {
        return Err(queued());
    }
    if !port.working() {
        return Ok(());
    }
    port.cancel();
    let deadline = tokio::time::Instant::now() + SETTLE;
    while port.working() {
        if tokio::time::Instant::now() >= deadline {
            return Err(RpcError::app(
                "busy",
                format!("这一轮还没停下来，稍后{then}"),
            ));
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    // 等的这几秒不占连接锁：别的连接可能又排进一条、或者开了新的一轮。
    if port.has_queued() {
        return Err(queued());
    }
    if port.working() {
        return Err(RpcError::app(
            "busy",
            format!("又开始了新的一轮，稍后{then}"),
        ));
    }
    Ok(())
}

/// `thread/rewind { threadId, turnId }`：撤回 `turnId` 那条用户消息——它和之后的对话全部
/// 删掉（含落盘），正文和图片还回来，客户端放回输入框改了再发。
///
/// 正在跑就先停、等它停下。还有排队的消息时拒绝：停下之后排队的会接着发出去，撤回点
/// 就对不上了。工具已经做过的事（写过的文件、跑过的命令）不会撤销。
pub async fn rewind(gateway: &GatewayHandle, params: Value) -> Result<Value, RpcError> {
    open_on_demand(gateway, &params).await?;
    let thread_id = threads::thread_param(&params);
    let turn_id = text(&params, "turnId")?;
    let page = threads::resolve(gateway, &thread_id)?;
    let sessions = page
        .ctx
        .get::<Sessions>(SESSIONS)
        .ok_or_else(|| RpcError::app("unavailable", "sessions is not mounted"))?;
    let ordinal = gateway
        .user_ordinal(&page.identity, &turn_id)
        .ok_or_else(|| RpcError::app("not_found", format!("没有用户消息 {turn_id}")))?;
    if let Some(port) = page.ctx.get::<SessionRef>(SESSION_PORT) {
        settle(&port, "再撤回").await?;
    }
    let (message, images) = sessions
        .rewind_to_user(ordinal)
        .ok_or_else(|| RpcError::app("not_found", format!("没有用户消息 {turn_id}")))?;
    gateway.reset_page(&page);
    let images: Vec<Value> = images
        .iter()
        .map(|img| {
            json!({
                "mimeType": img.mime,
                "width": img.width,
                "height": img.height,
                "dataBase64": base64::engine::general_purpose::STANDARD.encode(&img.data[..]),
            })
        })
        .collect();
    Ok(json!({
        "threadId": thread_id,
        "message": strip_image_chips(&message, images.len()),
        "images": images,
    }))
}

/// 发送时在正文前面补的 `[Image #1] [Image #2]`（`turn::with_image_chips`）：图片会单独还回去，
/// 正文里去掉，免得放回输入框后再发一遍又多一组。
///
/// 用户自己的正文就以 `[Image #1]` 开头时（那时 `with_image_chips` 不再补），这段字面文本
/// 也会被去掉；重发时会被补回同样的 chip，所以只是输入框里少了几个字。
fn strip_image_chips(message: &str, count: usize) -> String {
    let mut rest = message;
    for i in 1..=count {
        let chip = format!("[Image #{i}]");
        match rest.strip_prefix(&chip) {
            Some(after) => rest = after.trim_start_matches(' '),
            None => break,
        }
    }
    rest.to_string()
}

/// `item/image { threadId, itemId, index? }`：一条工具结果里第 `index` 张图的像素
/// （base64）。开着的页读内存，关着的读落盘（和 `thread/history` 同一套查找）。
pub fn item_image(gateway: &GatewayHandle, params: Value) -> Result<Value, RpcError> {
    let id = threads::thread_param(&params);
    // 用户消息里的图：按内容摘要取。客户端没有本地预览时（刷新、重开、换机器）
    // 就靠这个把像素拿回来。
    if let Some(digest) = params.get("digest").and_then(Value::as_str) {
        return user_image(gateway, &id, digest);
    }
    let item = text(&params, "itemId")?;
    let index = params.get("index").and_then(Value::as_u64).unwrap_or(0) as usize;
    let events = match threads::resolve(gateway, &id) {
        Ok(page) => page.sessions()?.events(),
        Err(_) => closed_events(gateway, &id)?,
    };
    let image = events
        .iter()
        .find_map(|e| match e {
            LogEvent::ToolExecute { id, images, .. } if *id == item => images.get(index).cloned(),
            _ => None,
        })
        .filter(|img| !img.data.is_empty())
        .ok_or_else(|| RpcError::app("not_found", format!("没有这张图：{item} #{index}")))?;
    Ok(json!({
        "itemId": item,
        "index": index,
        "mimeType": image.mime,
        "width": image.width,
        "height": image.height,
        "data": base64::engine::general_purpose::STANDARD.encode(&image.data),
    }))
}

/// 用户消息里的图：按内容摘要取。
///
/// 摘要是**会话级凭据**：只有这个会话引用过的图才给 —— 已经落进历史的（图在
/// 事件里），或者还没送达的（排队中 / 插话等待，这段时间客户端也要显示缩略图）。
/// 别的会话拿同一个摘要来要 —— 不给。
fn user_image(gateway: &GatewayHandle, thread_id: &str, digest: &str) -> Result<Value, RpcError> {
    let (events, waiting) = match threads::resolve(gateway, thread_id) {
        Ok(page) => {
            let sessions = page.sessions()?;
            let waiting = sessions.unpublished_image(digest);
            (sessions.events(), waiting)
        }
        Err(_) => (closed_events(gateway, thread_id)?, None),
    };
    let image = events
        .iter()
        .find_map(|e| match e {
            LogEvent::User(msg) => msg
                .images
                .iter()
                .find(|img| img.digest.as_deref() == Some(digest))
                .cloned(),
            _ => None,
        })
        .or(waiting)
        // 关着的会话里是懒加载的引用：这时才按摘要读像素。
        .and_then(|img| dock_spine::hydrate_user_image(&img))
        .filter(|img| !img.data.is_empty())
        .ok_or_else(|| RpcError::app("not_found", format!("这张图不属于这个会话：{digest}")))?;
    Ok(json!({
        "digest": digest,
        "mimeType": image.mime,
        "width": image.width,
        "height": image.height,
        "data": base64::engine::general_purpose::STANDARD.encode(&image.data),
    }))
}

/// 关着的会话的落盘事件：本目录的归档，或跨目录名册里的。
fn closed_events(gateway: &GatewayHandle, id: &str) -> Result<Vec<LogEvent>, RpcError> {
    let sessions = live_sessions(gateway)?;
    if let Some(item) = sessions.archived().into_iter().find(|s| s.id == id) {
        return Ok(item.events);
    }
    let entry = roster_entries(gateway)
        .into_iter()
        .find(|e| e.id == id)
        .ok_or_else(|| RpcError::app("not_found", format!("thread {id} not found")))?;
    Ok(fresh_roster(gateway)
        .session(&entry.id, &entry.cwd)
        .map(|item| item.events)
        .unwrap_or_default())
}

/// 关着的会话：落盘事件按真实时间回放成和开着的页同一种 `events`，客户端只要
/// 一条路径。用一份临时投影（自带 broadcast），不碰任何页、不推给订阅者。
fn replayed_events(id: &str, item: &ArchivedSession) -> Vec<Value> {
    let mut t = Transcript::new();
    t.set_thread_id(id);
    t.replay(&item.events, &item.times);
    t.history_since(0)
        .into_iter()
        .map(|e| e.as_history_item_as(id))
        .collect()
}

pub fn subscribe(
    gateway: &GatewayHandle,
    params: Value,
    subscribed: &mut Subscriptions,
) -> Result<Value, RpcError> {
    let id = threads::thread_param(&params);
    let since = params.get("sinceSeq").and_then(Value::as_u64).unwrap_or(0);
    let page = threads::resolve(gateway, &id)?;
    if subscribed
        .insert(page.identity.clone(), id.clone())
        .is_none()
    {
        gateway.watch(&page.identity);
    }
    Ok(json!({
        "ok": true,
        "threadId": id,
        "replayed": gateway.history_since(&page.identity, since).len(),
        "latestSeq": gateway.latest_seq(&page.identity)
    }))
}

pub fn unsubscribe(
    gateway: &GatewayHandle,
    params: Value,
    subscribed: &mut Subscriptions,
) -> Result<Value, RpcError> {
    let id = threads::thread_param(&params);
    subscribed.retain(|identity, alias| {
        let keep = *alias != id;
        if !keep {
            gateway.unwatch(identity);
        }
        keep
    });
    Ok(json!({ "ok": true }))
}

/// 第 1 页也能按它的会话 id 称呼；老逻辑只认 `live`，这里先归一。
fn canonical(gateway: &GatewayHandle, id: String) -> String {
    match threads::resolve(gateway, &id) {
        Ok(page) if page.is_root() => LIVE_THREAD_ID.into(),
        _ => id,
    }
}

/// `id` 是一张开着的、不是第 1 页的页。
fn open_other_page(gateway: &GatewayHandle, id: &str) -> Option<Page> {
    threads::resolve(gateway, id)
        .ok()
        .filter(|page| !page.is_root())
}

/// 归档 / 删除作用在第 1 页或磁盘上的会话；别的页开着时先关页。
fn reject_open_other_page(gateway: &GatewayHandle, id: &str) -> Result<(), RpcError> {
    if open_other_page(gateway, id).is_some() {
        return Err(RpcError::app(
            "thread_open",
            format!("线程 {id} 还开着，先 thread/close"),
        ));
    }
    Ok(())
}

/// 跨目录名册，**不用备忘**：名册的 2 秒备忘是给 TUI 每帧重绘挡重扫的，网关的
/// 请求是一次次的用户操作——刚关掉的页、刚写进去的话都得看得见。
/// 名册里的一个落盘会话（任意目录），找不到就是 `not_found`。
fn roster_entry(
    gateway: &GatewayHandle,
    id: &str,
) -> Result<(std::sync::Arc<Roster>, RosterEntry), RpcError> {
    let roster = fresh_roster(gateway);
    let entry = roster
        .list()
        .into_iter()
        .find(|e| e.id == id)
        .ok_or_else(|| RpcError::app("not_found", format!("thread {id} not found")))?;
    Ok((roster, entry))
}

pub(crate) fn roster_entries(gateway: &GatewayHandle) -> Vec<RosterEntry> {
    fresh_roster(gateway).list()
}

/// 线程的会话目录（模型那次 MCP App 调用的原始结果存在这里）。开着的页用它正在写的会话，
/// 还没落过盘的是 `None`（不替它新建目录）；关着的会话从名册找目录。
pub(crate) fn session_dir(
    gateway: &GatewayHandle,
    params: &Value,
) -> Result<Option<PathBuf>, RpcError> {
    let id = threads::thread_param(params);
    if let Ok(page) = threads::resolve(gateway, &id) {
        let sessions = page.sessions()?;
        if sessions.live_session_id().is_empty() {
            return Ok(None);
        }
        return Ok(sessions.disk_session_dir());
    }
    let entry = fresh_roster(gateway)
        .list()
        .into_iter()
        .find(|e| e.id == id)
        .ok_or_else(|| RpcError::app("not_found", format!("thread {id} not found")))?;
    Ok(Some(
        dock_spine::sessions_cwd_dir(&entry.cwd).join(&entry.id),
    ))
}

/// 名册服务（先丢掉备忘）；没挂载（精简装配）就临时扫一遍磁盘——名册只是读
/// `$DOCK_HOME/sessions`，没挂服务不等于没有会话。
pub(crate) fn fresh_roster(gateway: &GatewayHandle) -> std::sync::Arc<Roster> {
    match gateway.ctx().get::<Roster>(ROSTER) {
        Some(roster) => {
            roster.invalidate();
            roster
        }
        None => std::sync::Arc::new(Roster::new()),
    }
}

fn roster_summary(entry: &RosterEntry) -> Value {
    let updated = entry
        .updated
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    let mut item = json!({
        "id": entry.id,
        "title": entry.title,
        "workspaceId": protocol::DEFAULT_WORKSPACE_ID,
        "cwd": entry.cwd.display().to_string(),
        "presetId": entry.preset_id,
        "lineage": entry.lineage,
        "open": false,
        "createdAt": 0,
        "updatedAt": updated,
        "archivedAt": 1
    });
    stamp_chat(&mut item);
    item
}

/// 日常聊天（cwd 是 `chats/` 下它自己的目录）的摘要带 `chat: true`。按项目目录判：
/// 换进工作树的页 `cwd` 是工作树，项目还是 `sandbox.home`。
fn stamp_chat(item: &mut Value) {
    let home = item
        .pointer("/sandbox/home")
        .and_then(Value::as_str)
        .or_else(|| item.get("cwd").and_then(Value::as_str));
    if home.is_some_and(|h| super::chat::is_chat_dir(std::path::Path::new(h))) {
        item["chat"] = json!(true);
    }
}

pub(crate) fn open_summary(page: &Page) -> Result<Value, RpcError> {
    let sessions = page.sessions()?;
    let mut item = live_summary(&sessions, protocol::DEFAULT_WORKSPACE_ID);
    item["id"] = json!(page.thread_id());
    item["cwd"] = json!(session_cwd(&page.ctx).display().to_string());
    item["sandbox"] = json!(session_space(&page.ctx));
    item["open"] = json!(true);
    item["presetId"] = page_preset(page);
    // 从哪分出来的（docs/SUBAGENT-FORK.md 第 4 节）；根会话是 null。
    item["lineage"] = json!(sessions.lineage());
    stamp_chat(&mut item);
    Ok(item)
}

/// 开着的页当前用的预设（预设按页，见 `AgentPresets::fork`）。没挂预设服务是 `null`。
fn page_preset(page: &Page) -> Value {
    page.ctx
        .get::<AgentPresets>(AGENT_PRESETS)
        .map(|p| json!(p.current_id()))
        .unwrap_or(Value::Null)
}

fn live_sessions(gateway: &GatewayHandle) -> Result<std::sync::Arc<Sessions>, RpcError> {
    gateway
        .ctx()
        .get::<Sessions>(SESSIONS)
        .ok_or_else(|| RpcError::app("unavailable", "sessions service is not mounted"))
}

fn live_summary(sessions: &Sessions, workspace_id: &str) -> Value {
    let title = sessions.live_title().unwrap_or_else(|| {
        dock_spine::first_user_title(&sessions.events()).unwrap_or_else(|| "当前会话".into())
    });
    json!({
        "id": LIVE_THREAD_ID,
        "title": title,
        "workspaceId": workspace_id,
        "createdAt": 0,
        "updatedAt": 0
    })
}

fn archived_summary(item: &ArchivedSession, workspace_id: &str) -> Value {
    json!({
        "id": item.id,
        "title": item.title,
        "lineage": item.lineage,
        "workspaceId": workspace_id,
        "createdAt": 0,
        "updatedAt": 0,
        "archivedAt": 1
    })
}

fn live_messages(sessions: &Sessions, thread_id: &str) -> Vec<Value> {
    messages_of(&sessions.events(), thread_id)
}

fn messages_of(events: &[dock_spine::LogEvent], thread_id: &str) -> Vec<Value> {
    events
        .iter()
        .enumerate()
        .filter_map(|(i, e)| match e {
            dock_spine::LogEvent::User(content) => Some(json!({
                "id": format!("u{i}"),
                "threadId": thread_id,
                "role": "user",
                "content": content.text,
                "createdAt": 0
            })),
            dock_spine::LogEvent::LlmStream(out) if !out.text.is_empty() => Some(json!({
                "id": format!("a{i}"),
                "threadId": thread_id,
                "role": "assistant",
                "content": out.text,
                "createdAt": 0
            })),
            _ => None,
        })
        .collect()
}

fn archived_messages(item: &ArchivedSession) -> Vec<Value> {
    messages_of(&item.events, &item.id)
}

fn text(params: &Value, key: &str) -> Result<String, RpcError> {
    params
        .get(key)
        .and_then(Value::as_str)
        .map(|s| s.to_string())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| RpcError::invalid_params(format!("{key} is required")))
}
