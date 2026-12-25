//! 桌面 GUI 设置页：改 `~/.dock/config.toml`、管 MCP / CUA / 插件 / 密钥 / 配对 / 设备。
//!
//! 这里的方法**只给受信连接**（`dock serve` 交给父进程的 ticket）：能改 MCP 启动命令
//! 就等于能在本机跑任意程序，配对来的网页和远程设备一律 `forbidden`（见
//! [`is_settings_method`] 与 `ws.rs`）。读写都只碰用户级配置。

use serde_json::{json, Value};

use dock_base::config::{self, edit};
use dock_base::cua::Perms;
use dock_spine::{
    AppSettings, Browser, BrowserState, Computer, ComputerState, CuaAction, DynamicRunner, Mcp,
    Memory, PersistScope, BROWSER, COMPUTER, DYNAMIC_CORDIS_RUNNER, MCP, MEMORY, SETTINGS,
};

use crate::devices;
use crate::handle::GatewayHandle;
use crate::protocol::{self, RpcError};

use cordis::{plugin, Inject, Plugin};

use crate::methods::{method, register_methods, GatewayMethods, MethodPolicy, GATEWAY_METHODS};

fn text<'a>(params: &'a Value, key: &str) -> Result<&'a str, RpcError> {
    params
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| RpcError::invalid_params(format!("缺少 {key}")))
}

fn flag(params: &Value, key: &str) -> Result<bool, RpcError> {
    params
        .get(key)
        .and_then(Value::as_bool)
        .ok_or_else(|| RpcError::invalid_params(format!("缺少 {key}（true / false）")))
}

fn write_failed(e: String) -> RpcError {
    RpcError::app("write_failed", e)
}

fn env_value(name: &str) -> Value {
    match std::env::var(name) {
        Ok(v) if !v.trim().is_empty() => Value::from(v),
        _ => Value::Null,
    }
}

// ---- 配置文件 ----

/// `config/status`：数据目录、配置文件在哪、能不能解析。
pub fn config_status() -> Result<Value, RpcError> {
    let path = edit::user_config_path();
    Ok(json!({
        "dockHome": config::dock_home().display().to_string(),
        "path": path.display().to_string(),
        "exists": path.exists(),
        "error": edit::parse_error()
    }))
}

/// `config/get`：白名单键在用户配置里的值 + 会盖掉它们的环境变量。
pub fn config_get(gateway: &GatewayHandle) -> Result<Value, RpcError> {
    let memory_forced = gateway
        .ctx()
        .get::<Memory>(MEMORY)
        .map(|m| m.config().force_disabled)
        .unwrap_or_else(|| config::load_memory_config().force_disabled);
    Ok(json!({
        "values": edit::read_settings(),
        "env": {
            "DOCK_MODEL": env_value("DOCK_MODEL"),
            "DOCK_MEMORY": env_value("DOCK_MEMORY"),
            "DOCK_BROWSER_HEADED": env_value("DOCK_BROWSER_HEADED"),
            "DOCK_CUA_DRIVER": env_value("DOCK_CUA_DRIVER")
        },
        "memoryForcedOff": memory_forced
    }))
}

/// `config/set { key, value }`：写一个白名单键（`value: null` = 删掉回默认）。
pub fn config_set(gateway: &GatewayHandle, params: Value) -> Result<Value, RpcError> {
    let key = text(&params, "key")?;
    let value = params.get("value").cloned().unwrap_or(Value::Null);
    edit::write_setting(key, &value).map_err(write_failed)?;
    // 记忆的开关要重挂工具；其余键都是用到时现读。
    if key.starts_with("memory.") {
        if let Some(memory) = gateway.ctx().get::<Memory>(MEMORY) {
            memory.reload();
        }
    }
    let browser_note = key == "browser.headed";
    Ok(json!({
        "ok": true,
        "values": edit::read_settings(),
        // 已开的 Chromium 不重启：下次拉起才按新设置。
        "appliesNextLaunch": browser_note
    }))
}

/// `config/env { names }`：这些环境变量在 Dock 进程里设了没有（只回有没有，不回值）。
/// 编辑模型时「变量名」旁边的「已检测到」用。
pub fn config_env(params: Value) -> Result<Value, RpcError> {
    let names = params
        .get("names")
        .and_then(Value::as_array)
        .ok_or_else(|| RpcError::invalid_params("缺少 names"))?;
    let mut out = serde_json::Map::new();
    for name in names.iter().filter_map(Value::as_str).take(32) {
        let set = std::env::var(name).is_ok_and(|v| !v.trim().is_empty());
        out.insert(name.to_string(), Value::Bool(set));
    }
    Ok(Value::Object(out))
}

// ---- 模型 ----

fn settings(gateway: &GatewayHandle) -> Result<std::sync::Arc<AppSettings>, RpcError> {
    gateway
        .ctx()
        .get::<AppSettings>(SETTINGS)
        .ok_or_else(|| RpcError::app("unavailable", "settings 服务没有挂载"))
}

/// 目录里除了 `except` 以外的 id（查重用）。
fn other_model_ids(except: Option<&str>) -> Vec<String> {
    config::load_catalog()
        .into_iter()
        .map(|m| m.id)
        .chain(edit::user_model_ids())
        .filter(|id| Some(id.as_str()) != except)
        .collect()
}

/// `model/get { id }`：用户配置里这条模型的全部字段（不含行内密钥本身）。
pub fn model_get(params: Value) -> Result<Value, RpcError> {
    let id = text(&params, "id")?;
    let entry = edit::read_model(id).ok_or_else(|| {
        RpcError::app(
            "not_editable",
            format!("模型 {id} 不在 ~/.dock/config.toml 里（可能写在项目配置里），这里改不了"),
        )
    })?;
    Ok(json!({ "model": entry }))
}

/// 新的默认模型也要让**之后新开的页**用上：新页从根页的设置抄一份。
/// `DOCK_MODEL` 设着时它说了算，不动。
fn apply_default(gateway: &GatewayHandle, id: &str) {
    if std::env::var("DOCK_MODEL").is_ok_and(|v| !v.trim().is_empty()) {
        return;
    }
    if let Ok(settings) = settings(gateway) {
        if settings.model() != id {
            settings.set_model(id);
        }
    }
}

/// `model/save { model, originalId?, makeDefault? }`：新建或保存。改名时带 `originalId`。
pub fn model_save(gateway: &GatewayHandle, params: Value) -> Result<Value, RpcError> {
    let entry: edit::ModelEntry = serde_json::from_value(
        params
            .get("model")
            .cloned()
            .ok_or_else(|| RpcError::invalid_params("缺少 model"))?,
    )
    .map_err(|e| RpcError::invalid_params(format!("model 字段不对：{e}")))?;
    let original = params
        .get("originalId")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty());
    let make_default = params
        .get("makeDefault")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let others = other_model_ids(original);
    edit::save_model(&entry, original, make_default, &others)
        .map_err(|e| RpcError::app("invalid_model", e))?;
    let id = entry.id.trim();
    let is_default = config::load_default_model().as_deref() == Some(id);
    if make_default || is_default {
        apply_default(gateway, id);
    }
    // 根页正在用改名前的那条：跟着改名，不然它指向一个已经不存在的 id。
    if let (Some(old), Ok(s)) = (original, settings(gateway)) {
        if old != id && s.model() == old {
            s.set_model(id);
        }
    }
    crate::handlers::connection::model_list(gateway)
}

/// `model/delete { id }`：删掉；删的是默认模型时默认改成目录里的下一条。
pub fn model_delete(gateway: &GatewayHandle, params: Value) -> Result<Value, RpcError> {
    let id = text(&params, "id")?;
    let next = config::load_catalog()
        .into_iter()
        .map(|m| m.id)
        .find(|m| m != id);
    edit::delete_model(id, next.as_deref()).map_err(write_failed)?;
    if let Some(default) = config::load_default_model() {
        apply_default(gateway, &default);
    }
    crate::handlers::connection::model_list(gateway)
}

/// `model/default { id }`：设成 `[models].default`，之后新开的对话用它。
pub fn model_default(gateway: &GatewayHandle, params: Value) -> Result<Value, RpcError> {
    let id = text(&params, "id")?;
    match config::load_catalog().into_iter().find(|m| m.id == id) {
        None => return Err(RpcError::invalid_params(format!("目录里没有模型 {id}"))),
        Some(m) if m.decision => {
            return Err(RpcError::invalid_params(format!(
                "{id} 是决策模型（SystemOne），只给智能授权用，不能当对话的默认模型"
            )))
        }
        Some(_) => {}
    }
    edit::set_default_model(id).map_err(write_failed)?;
    apply_default(gateway, id);
    crate::handlers::connection::model_list(gateway)
}

/// `model/test { model? , id? }`：发一次最小请求。`model` 是表单（可以没保存），
/// 只给 `id` 就测配置里那条。回 `{ ok, ms }` 或 `{ ok: false, error }`。
pub async fn model_test(params: Value) -> Result<Value, RpcError> {
    let choice = match params.get("model") {
        Some(raw) => {
            let entry: edit::ModelEntry = serde_json::from_value(raw.clone())
                .map_err(|e| RpcError::invalid_params(format!("model 字段不对：{e}")))?;
            let existing = params
                .get("originalId")
                .and_then(Value::as_str)
                .and_then(edit::inline_key);
            edit::choice_from_entry(&entry, existing)
                .map_err(|e| RpcError::app("invalid_model", e))?
        }
        None => {
            let id = text(&params, "id")?;
            config::lookup_model(id)
                .ok_or_else(|| RpcError::invalid_params(format!("目录里没有模型 {id}")))?
        }
    };
    let backend = if choice.decision {
        config::SYSTEMONE_BACKEND
    } else {
        choice.default_backend().name()
    };
    Ok(match dock_spine::probe_model(&choice).await {
        Ok(ms) => json!({ "ok": true, "ms": ms, "backend": backend }),
        Err(error) => json!({ "ok": false, "error": error, "backend": backend }),
    })
}

// ---- 供应商 ----

/// 密钥从哪来：`inline`（文件里行内写的）/ `env`（环境变量，盖过 secrets.json）/
/// `secret`（secrets.json）/ `missing`（写了名字但哪都没有）/ `none`（不要密钥，如本地 ollama）。
fn key_source(p: &edit::ProviderEntry) -> &'static str {
    if p.has_api_key {
        return "inline";
    }
    match p.env_key.as_deref() {
        None => "none",
        Some(name) if std::env::var(name).is_ok_and(|v| !v.trim().is_empty()) => "env",
        Some(name) if config::stored_secret(name).is_some() => "secret",
        Some(_) => "missing",
    }
}

/// `provider/list`：用户配置里的 `[provider.*]`，带密钥来源（不回密钥）。
pub fn provider_list() -> Result<Value, RpcError> {
    let providers: Vec<Value> = edit::read_providers()
        .into_iter()
        .map(|p| {
            let mut row = serde_json::to_value(&p).unwrap_or(Value::Null);
            row["keySource"] = Value::from(key_source(&p));
            row
        })
        .collect();
    Ok(json!({ "providers": providers }))
}

/// 没给密钥名时按供应商 id 起一个：`moonshot-cn` → `MOONSHOT_CN_API_KEY`。
fn default_key_name(id: &str) -> String {
    let upper: String = id
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_uppercase()
            } else {
                '_'
            }
        })
        .collect();
    format!("{upper}_API_KEY")
}

fn provider_param(params: &Value) -> Result<edit::ProviderEntry, RpcError> {
    serde_json::from_value(
        params
            .get("provider")
            .cloned()
            .ok_or_else(|| RpcError::invalid_params("缺少 provider"))?,
    )
    .map_err(|e| RpcError::invalid_params(format!("provider 字段不对：{e}")))
}

fn api_key_param(params: &Value) -> Option<String> {
    params
        .get("apiKey")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from)
}

/// `provider/save { provider, apiKey?, originalId? }`：写 `[provider.<id>]`。带了 `apiKey`
/// 就存进 secrets.json（名字 = `envKey`，没写就按 id 起一个），config 里只记名字。
pub fn provider_save(params: Value) -> Result<Value, RpcError> {
    let mut entry = provider_param(&params)?;
    let original = params
        .get("originalId")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty());
    let key = api_key_param(&params);
    if key.is_some() && entry.env_key.as_deref().is_none_or(|k| k.trim().is_empty()) {
        entry.env_key = Some(default_key_name(entry.id.trim()));
    }
    edit::save_provider(&entry, original).map_err(|e| RpcError::app("invalid_provider", e))?;
    if let (Some(key), Some(name)) = (key, entry.env_key.as_deref()) {
        dock_spine::set_secret(name.trim(), &key).map_err(write_failed)?;
    }
    provider_list()
}

/// `provider/delete { id }`：删供应商和挂在它下面的模型；没别人用的密钥一起从
/// secrets.json 删掉。删到默认模型时默认改成剩下的第一条。
pub fn provider_delete(gateway: &GatewayHandle, params: Value) -> Result<Value, RpcError> {
    let id = text(&params, "id")?;
    let key_name = edit::read_providers()
        .into_iter()
        .find(|p| p.id == id)
        .and_then(|p| p.env_key);
    let others: Vec<String> = config::load_catalog().into_iter().map(|m| m.id).collect();
    edit::delete_provider(id, &others).map_err(write_failed)?;
    if let Some(name) = key_name.filter(|n| !edit::key_name_in_use(n)) {
        if config::stored_secret(&name).is_some() {
            let _ = dock_spine::delete_secret(&name);
        }
    }
    if let Some(default) = config::load_default_model() {
        apply_default(gateway, &default);
    }
    provider_list()
}

/// `provider/models { id } | { provider, apiKey? }`：这个密钥在上游 `GET /models` 能列出
/// 哪些模型。表单（可以没保存）或配置里那个供应商。
pub async fn provider_models(params: Value) -> Result<Value, RpcError> {
    let choice = match params.get("provider") {
        Some(_) => edit::choice_from_provider(&provider_param(&params)?, api_key_param(&params)),
        None => {
            let id = text(&params, "id")?;
            let entry = edit::read_providers()
                .into_iter()
                .find(|p| p.id == id)
                .ok_or_else(|| RpcError::invalid_params(format!("没有供应商 {id}")))?;
            edit::choice_from_provider(&entry, None)
        }
    }
    .map_err(|e| RpcError::app("invalid_provider", e))?;
    Ok(match dock_spine::list_upstream_models(&choice).await {
        Ok(models) => json!({ "ok": true, "models": models }),
        Err(error) => json!({ "ok": false, "error": error }),
    })
}

/// `provider/catalog`：拉 models.dev 的供应商目录（精简过）。只在设置页点「更新」时调。
pub async fn provider_catalog() -> Result<Value, RpcError> {
    let catalog = dock_spine::fetch_models_dev()
        .await
        .map_err(|e| RpcError::app("fetch_failed", e))?;
    Ok(json!({ "catalog": catalog, "source": dock_spine::MODELS_DEV_URL }))
}

// ---- 个性化（~/.dock/AGENTS.md 与 ~/.dock/USER.md） ----

/// 单份上限：注入时还会按上下文窗口 5% 截断，这里只挡误贴的大文件。
const PROFILE_MAX_BYTES: usize = 64 * 1024;

/// `instructions` = 每个工作区都带的自定义指令（`AGENTS.md`），`about` = 关于用户（`USER.md`）。
fn profile_file(kind: &str) -> Result<&'static str, RpcError> {
    match kind {
        "instructions" => Ok(dock_spine::INSTRUCTIONS_FILE),
        "about" => Ok(dock_spine::USER_FILE),
        other => Err(RpcError::invalid_params(format!(
            "kind 只能是 instructions / about：{other}"
        ))),
    }
}

fn profile_get_in(home: &std::path::Path) -> Value {
    let read = |file: &str| {
        let path = home.join(file);
        json!({
            "path": path.display().to_string(),
            "text": std::fs::read_to_string(&path).unwrap_or_default()
        })
    };
    json!({
        "instructions": read(dock_spine::INSTRUCTIONS_FILE),
        "about": read(dock_spine::USER_FILE)
    })
}

fn profile_set_in(home: &std::path::Path, kind: &str, text: &str) -> Result<Value, RpcError> {
    let file = profile_file(kind)?;
    if text.len() > PROFILE_MAX_BYTES {
        return Err(RpcError::invalid_params(format!(
            "内容太长（{} KB），最多 {} KB",
            text.len() / 1024,
            PROFILE_MAX_BYTES / 1024
        )));
    }
    std::fs::create_dir_all(home).map_err(|e| write_failed(e.to_string()))?;
    // 清空也写空文件，不删：手写过的文件被清空，至少还留着位置。
    let body = if text.trim().is_empty() {
        String::new()
    } else {
        format!("{}\n", text.trim_end())
    };
    std::fs::write(home.join(file), body).map_err(|e| write_failed(e.to_string()))?;
    Ok(profile_get_in(home))
}

/// `profile/get`：两份文件的路径和全文。下一步起新会话 / 当前会话下一步按新内容注入。
pub fn profile_get() -> Result<Value, RpcError> {
    Ok(profile_get_in(&config::dock_home()))
}

/// `profile/set { kind, text }`：整份写回。
pub fn profile_set(params: Value) -> Result<Value, RpcError> {
    let kind = text(&params, "kind")?;
    let body = params
        .get("text")
        .and_then(Value::as_str)
        .ok_or_else(|| RpcError::invalid_params("缺少 text"))?;
    profile_set_in(&config::dock_home(), kind, body)
}

// ---- MCP ----

fn mcp(gateway: &GatewayHandle) -> Result<std::sync::Arc<Mcp>, RpcError> {
    gateway
        .ctx()
        .get::<Mcp>(MCP)
        .ok_or_else(|| RpcError::app("unavailable", "MCP 服务没有挂载"))
}

/// `mcp/get { name }`：用户配置里这台服务器的完整行（编辑表单用）。
pub fn mcp_get(params: Value) -> Result<Value, RpcError> {
    let name = text(&params, "name")?;
    let entry = edit::read_mcp(name).ok_or_else(|| {
        RpcError::app(
            "not_editable",
            format!("MCP 服务 {name} 不在 ~/.dock/config.toml 里，这里改不了"),
        )
    })?;
    Ok(json!({ "server": entry }))
}

/// 写完配置让 MCP 对一次账，回和 `mcp/list` 同形的列表 + 这次的摘要。
async fn reload_list(gateway: &GatewayHandle) -> Result<Value, RpcError> {
    let mcp = mcp(gateway)?;
    let summary = match mcp.reload().await {
        Ok(report) => report.summary(),
        Err(e) => e,
    };
    let mut list = crate::handlers::connection::mcp_list(gateway)?;
    list["summary"] = Value::from(summary);
    Ok(list)
}

/// `mcp/save { server, originalName? }`：新建或保存一台，然后重载。
pub async fn mcp_save(gateway: &GatewayHandle, params: Value) -> Result<Value, RpcError> {
    let entry: edit::McpEntry = serde_json::from_value(
        params
            .get("server")
            .cloned()
            .ok_or_else(|| RpcError::invalid_params("缺少 server"))?,
    )
    .map_err(|e| RpcError::invalid_params(format!("server 字段不对：{e}")))?;
    let original = params
        .get("originalName")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty());
    let others: Vec<String> = config::load_mcp_servers()
        .into_iter()
        .map(|s| s.name)
        .filter(|n| Some(n.as_str()) != original)
        .collect();
    edit::save_mcp(&entry, original, &others).map_err(|e| RpcError::app("invalid_server", e))?;
    reload_list(gateway).await
}

/// `mcp/delete { name }`：删掉用户配置里这一行（内置的删不了，只能停用）。
pub async fn mcp_delete(gateway: &GatewayHandle, params: Value) -> Result<Value, RpcError> {
    let name = text(&params, "name")?;
    if edit::is_builtin_mcp(name) && edit::read_mcp(name).is_none() {
        return Err(RpcError::app(
            "builtin",
            format!("{name} 是内置服务，只能停用"),
        ));
    }
    edit::delete_mcp(name).map_err(write_failed)?;
    reload_list(gateway).await
}

/// `mcp/enable { name, enabled }`：启用 / 停用（写配置并立刻连上 / 断开）。
pub async fn mcp_enable(gateway: &GatewayHandle, params: Value) -> Result<Value, RpcError> {
    let name = text(&params, "name")?;
    let enabled = flag(&params, "enabled")?;
    let result = mcp(gateway)?.set_server_enabled(name, enabled).await;
    let mut list = crate::handlers::connection::mcp_list(gateway)?;
    // 启用了但没连上不算这次调用失败：状态里有原因。原话放在 `error` 里给界面提示。
    if let Err(e) = result {
        list["error"] = Value::from(e);
    }
    Ok(list)
}

/// `mcp/tool/enable { server, tool, enabled }`：单个工具开关。
pub async fn mcp_tool_enable(gateway: &GatewayHandle, params: Value) -> Result<Value, RpcError> {
    let server = text(&params, "server")?;
    let tool = text(&params, "tool")?;
    let enabled = flag(&params, "enabled")?;
    mcp(gateway)?
        .set_tool_enabled(server, tool, enabled)
        .await
        .map_err(write_failed)?;
    crate::handlers::connection::mcp_list(gateway)
}

fn auth_manager(
    gateway: &GatewayHandle,
) -> Result<std::sync::Arc<dock_spine::AuthManager>, RpcError> {
    gateway
        .ctx()
        .get::<dock_spine::AuthManager>(dock_spine::AUTH)
        .ok_or_else(|| RpcError::app("unavailable", "鉴权服务没有挂载"))
}

fn auth_provider_param(params: &Value) -> String {
    params
        .get("provider")
        .and_then(|v| v.as_str())
        .unwrap_or("chatgpt")
        .to_string()
}

/// `auth/status {}`：订阅通道的 provider、账号表、最近一次登录的状态。
///
/// **只给受信连接**（账号邮箱不给配对来的网页看），也**不给任何 token**。
/// 账号表每次都由 provider 读盘：另一个 Dock 进程刚登录 / 登出也看得到。
pub fn auth_status(gateway: &GatewayHandle) -> Result<Value, RpcError> {
    let manager = auth_manager(gateway)?;
    let providers: Vec<Value> = manager
        .provider_ids()
        .into_iter()
        .filter_map(|id| {
            let provider = manager.provider(&id)?;
            let info = provider.info();
            let accounts: Vec<Value> = provider
                .accounts()
                .into_iter()
                .map(|a| {
                    serde_json::json!({
                        "clientId": a.account.client_id,
                        "email": a.email,
                        // 登出了但注册还在：界面显示「重新登录」，不是「登出」。
                        "signedIn": a.signed_in,
                        // 这份授权能不能拿套餐额度推理。
                        "planUsage": a.plan_usage,
                        "expiresAt": a.expires_at,
                        "active": a.active,
                        // 本机这份凭据读不了的原因（权限被改松了之类），带修法。
                        "problem": a.problem,
                    })
                })
                .collect();
            let login = manager.login_state(&id).map(|state| match state {
                dock_spine::LoginState::Pending { url } => {
                    serde_json::json!({ "state": "pending", "url": url })
                }
                dock_spine::LoginState::Failed { message } => {
                    serde_json::json!({ "state": "failed", "message": message })
                }
                dock_spine::LoginState::Succeeded { account } => {
                    serde_json::json!({ "state": "succeeded", "clientId": account.client_id })
                }
            });
            let cached = manager.cached_models(&id);
            Some(serde_json::json!({
                "id": id,
                "displayName": info.display_name,
                "usageUrl": info.usage_url,
                "activeClientId": provider.active_account().map(|a| a.client_id),
                "accounts": accounts,
                "login": login,
                // 自动发现、已并入模型目录的模型（活动账号的）。没拉过 / 用不了就是空的。
                "models": cached
                    .as_ref()
                    .map(|c| auth_models_json(&id, &c.models))
                    .unwrap_or_default(),
                "modelsFetchedAt": cached.map(|c| c.fetched_at),
            }))
        })
        .collect();
    Ok(serde_json::json!({ "providers": providers }))
}

/// 自动发现的模型 → 界面要的样子（`id` 就是模型目录里的 id，可以直接设成默认）。
fn auth_models_json(provider: &str, models: &[dock_base::auth::RemoteModel]) -> Vec<Value> {
    models
        .iter()
        .map(|m| {
            serde_json::json!({
                "id": dock_base::config::auth_models::model_id(provider, &m.slug),
                "slug": m.slug,
                "label": m.display_name.clone().unwrap_or_else(|| m.slug.clone()),
                "description": m.description,
                "contextWindow": m.context_window,
                "reasoningEfforts": m.reasoning_efforts,
                "defaultReasoningEffort": m.default_reasoning_effort,
                "supportsImages": m.supports_images,
            })
        })
        .collect()
}

/// `auth/usage { provider? }`：活动账号的订阅额度（每次都问上游，不缓存）。
///
/// 回 `{ provider, usage }`；这一家没有额度接口（ChatGPT）时 `usage` 是 `null`。
/// 没登录、没资格、上游失败都是错误（`details.code` 是归一后的码）。
pub async fn auth_usage(gateway: &GatewayHandle, params: Value) -> Result<Value, RpcError> {
    let provider_id = auth_provider_param(&params);
    let manager = auth_manager(gateway)?;
    // 这份额度是哪个账号的：界面按它分开存，切了账号不会先画上一个账号的数。
    let account = manager.active_account(&provider_id).map(|a| a.client_id);
    let usage = manager
        .usage(&provider_id)
        .await
        .map_err(|e| RpcError::app(usage_error_code(&e), e.message()))?;
    Ok(serde_json::json!({ "provider": provider_id, "account": account, "usage": usage }))
}

/// `auth/usage` 失败时的码：没登录 / 没资格时界面要把旧的额度清掉，别的（网络、上游
/// 5xx）留着上次的数。
fn usage_error_code(e: &dock_base::auth::AuthError) -> &'static str {
    match e {
        dock_base::auth::AuthError::NeedsLogin { .. } => "needs_login",
        dock_base::auth::AuthError::NotEligible { .. } => "not_eligible",
        _ => "usage_failed",
    }
}

/// `auth/models { provider? }`：重拉活动账号能用的模型，写进模型目录，回这份列表。
///
/// 登出了 / 没开套餐额度：那一家的模型从目录里拿掉，回错误。
pub async fn auth_models(gateway: &GatewayHandle, params: Value) -> Result<Value, RpcError> {
    let provider_id = auth_provider_param(&params);
    let list = auth_manager(gateway)?
        .refresh_models(&provider_id)
        .await
        .map_err(|e| RpcError::app("models_failed", e.message()))?;
    Ok(serde_json::json!({
        "provider": provider_id,
        "models": auth_models_json(&provider_id, &list),
    }))
}

/// `auth/login { provider?, scope?, account? }`：订阅通道登录。
///
/// 登录在后台跑（`"auth"` 服务管着，同一家同时一个，TUI 的 `/auth` 也走这里），
/// **授权页地址立刻回给客户端**，客户端自己开浏览器。结果经 `auth/changed` 推送 +
/// `auth/status` 的 `login` 字段拿到——不再只打一行 stderr。
///
/// - `scope: "identity"` = 只要身份，不要套餐额度；
/// - `account: "new"` = 再加一个账号；`account: "<clientId>"` = 指定账号重新登录；
///   不给 = 活动账号（登出了也复用原来的注册）。
///
/// 授权页的回环回调在**跑 Dock 的那台机器**上（官方：127.0.0.1 回调打到开浏览器的
/// 那台机器）。远程 Dock 要按官方「Self-hosted VMs」那套：本机登录再 `/auth import`。
pub async fn auth_login(gateway: &GatewayHandle, params: Value) -> Result<Value, RpcError> {
    let provider_id = auth_provider_param(&params);
    let manager = auth_manager(gateway)?;
    let scope = match params.get("scope").and_then(|v| v.as_str()) {
        Some("identity") | Some("id") => dock_base::auth::ScopeMode::IdentityOnly,
        _ => dock_base::auth::ScopeMode::Default,
    };
    let target = match params.get("account").and_then(|v| v.as_str()) {
        None | Some("") => dock_base::auth::LoginTarget::Active,
        Some("new") => dock_base::auth::LoginTarget::New,
        Some(id) => dock_base::auth::LoginTarget::Account(id.to_string()),
    };
    let (tx, rx) = tokio::sync::oneshot::channel::<String>();
    let ui = std::sync::Arc::new(CaptureUrlUi {
        tx: std::sync::Mutex::new(Some(tx)),
    });
    manager
        .start_login(
            &provider_id,
            dock_base::auth::LoginRequest { scope, target },
            ui,
        )
        .map_err(|e| RpcError::app("not_found", e.message()))?;
    // 等授权页地址（起监听很快，通常不到一秒）。登录要是在那之前就失败了
    // （比如指定的账号不存在），发送端随任务一起掉，这里拿到 None。
    let url = tokio::time::timeout(std::time::Duration::from_secs(10), rx)
        .await
        .ok()
        .and_then(|r| r.ok());
    if url.is_none() {
        if let Some(dock_spine::LoginState::Failed { message }) = manager.login_state(&provider_id)
        {
            return Err(RpcError::app("login_failed", message));
        }
    }
    Ok(serde_json::json!({
        "pending": true,
        "url": url,
        "provider": provider_id,
    }))
}

/// 登录用的界面：把授权页地址截下来交给客户端；进度提示不管（结果走 `auth/status`）。
struct CaptureUrlUi {
    tx: std::sync::Mutex<Option<tokio::sync::oneshot::Sender<String>>>,
}

impl dock_base::auth::LoginUi for CaptureUrlUi {
    fn open_url(&self, url: &str) {
        if let Some(tx) = self.tx.lock().unwrap_or_else(|e| e.into_inner()).take() {
            let _ = tx.send(url.to_string());
        }
    }
    fn status(&self, _message: &str) {}
}

/// `auth/cancel { provider? }`：中断正在跑的登录。
///
/// 中断 = 掐掉那个任务：授权页还没点完就算了，凭据不会写盘（写盘在换码成功
/// 之后），不留半截状态。
pub async fn auth_cancel(gateway: &GatewayHandle, params: Value) -> Result<Value, RpcError> {
    let provider_id = auth_provider_param(&params);
    let cancelled = auth_manager(gateway)?.cancel_login(&provider_id);
    Ok(serde_json::json!({ "cancelled": cancelled, "provider": provider_id }))
}

/// `auth/logout { provider?, clientId? }`：撤销 refresh token、清本地 token（注册留着）。
/// 回最新的 `auth/status`；远端撤销没确认时多一个 `warning`。
pub async fn auth_logout(gateway: &GatewayHandle, params: Value) -> Result<Value, RpcError> {
    let provider_id = auth_provider_param(&params);
    let manager = auth_manager(gateway)?;
    let client_id = params.get("clientId").and_then(|v| v.as_str());
    let (_, outcome) = manager
        .logout(&provider_id, client_id, true)
        .await
        .map_err(|e| RpcError::app("logout_failed", e.message()))?;
    let mut status = auth_status(gateway)?;
    if let dock_base::auth::LogoutOutcome::LocalOnly { reason } = outcome {
        let name = manager
            .provider(&provider_id)
            .map(|p| p.info().display_name)
            .unwrap_or("这一家");
        status["warning"] = Value::String(format!(
            "本地 token 已清，但远端撤销没确认（{reason}）。可以到 {name} 的账号设置里手动断开 Dock。"
        ));
    }
    Ok(status)
}

/// `mcp/login { name }`：HTTP 服务器的浏览器 OAuth。开系统浏览器，等用户授权完回来。
pub async fn mcp_login(gateway: &GatewayHandle, params: Value) -> Result<Value, RpcError> {
    let name = text(&params, "name")?;
    mcp(gateway)?
        .authenticate(name)
        .await
        .map_err(|e| RpcError::app("login_failed", e))?;
    crate::handlers::connection::mcp_list(gateway)
}

// ---- CUA ----

/// `cua/status`：cua-driver 状态机 + 授权 + 正在跑的安装 / 授权进度。
pub fn cua_status(gateway: &GatewayHandle) -> Result<Value, RpcError> {
    let computer = gateway
        .ctx()
        .get::<Computer>(COMPUTER)
        .ok_or_else(|| RpcError::app("unavailable", "computer 服务没有挂载"))?;
    let (state, detail) = match computer.state() {
        ComputerState::NotMounted => ("not_mounted", String::new()),
        ComputerState::Missing => ("missing", String::new()),
        ComputerState::NeedsPermission { .. } => ("needs_permission", String::new()),
        ComputerState::Disabled => ("disabled", String::new()),
        ComputerState::NeedsAuth { detail } => ("needs_auth", detail),
        ComputerState::Unreachable { detail } => ("unreachable", detail),
        ComputerState::Connected { detail, .. } => ("connected", detail),
    };
    let perms = match computer.perms() {
        Perms::Unknown => json!(null),
        Perms::NotRequired => json!({ "required": false }),
        Perms::Granted => {
            json!({ "required": true, "accessibility": true, "screenRecording": true })
        }
        Perms::Missing {
            accessibility,
            screen_recording,
        } => {
            json!({ "required": true, "accessibility": accessibility, "screenRecording": screen_recording })
        }
    };
    let job = computer.job_view().map(|job| {
        json!({
            "action": match job.action { CuaAction::Install => "install", CuaAction::Grant => "grant" },
            "lines": job.lines,
            "running": job.finished.is_none(),
            "ok": job.finished.as_ref().map(Result::is_ok),
            "message": job.finished.map(|r| r.unwrap_or_else(|e| e))
        })
    });
    Ok(json!({
        "state": state,
        "detail": detail,
        "driverPath": computer.driver_path().map(|p| p.display().to_string()),
        "driverEnv": env_value("DOCK_CUA_DRIVER"),
        "perms": perms,
        "job": job,
        "installSteps": dock_base::cua::install_plan_lines()
    }))
}

/// `cua/action { action: "install" | "grant" | "refresh" }`。安装 / 授权在后台跑，
/// 进度用 `cua/status` 轮询。
pub fn cua_action(gateway: &GatewayHandle, params: Value) -> Result<Value, RpcError> {
    let computer = gateway
        .ctx()
        .get::<Computer>(COMPUTER)
        .ok_or_else(|| RpcError::app("unavailable", "computer 服务没有挂载"))?;
    match text(&params, "action")? {
        "install" => computer.start(CuaAction::Install),
        "grant" => computer.start(CuaAction::Grant),
        "refresh" => {
            computer.clear_finished();
            computer.refresh();
            Ok(())
        }
        other => {
            return Err(RpcError::invalid_params(format!(
                "action 只能是 install / grant / refresh：{other}"
            )))
        }
    }
    .map_err(|e| RpcError::app("busy", e))?;
    cua_status(gateway)
}

/// `browser/status`：内置浏览器 MCP 的状态 + 有头设置。
pub fn browser_status(gateway: &GatewayHandle) -> Result<Value, RpcError> {
    let browser = gateway.ctx().get::<Browser>(BROWSER);
    let (state, detail) = match browser.as_ref().map(|b| b.state()) {
        None | Some(BrowserState::NotMounted) => ("not_mounted", String::new()),
        Some(BrowserState::Missing) => ("missing", String::new()),
        Some(BrowserState::Disabled) => ("disabled", String::new()),
        Some(BrowserState::Connected { tools }) => ("connected", format!("{tools} 个工具")),
        Some(BrowserState::Unreachable { detail }) => ("unreachable", detail),
    };
    Ok(json!({
        "state": state,
        "detail": detail,
        "headed": config::load_browser_headed(),
        "headedEnv": config::dock_browser_headed_env_override()
    }))
}

// ---- 插件 / 技能 / 密钥 ----

fn runner(gateway: &GatewayHandle) -> Result<std::sync::Arc<DynamicRunner>, RpcError> {
    gateway
        .ctx()
        .get::<DynamicRunner>(DYNAMIC_CORDIS_RUNNER)
        .ok_or_else(|| RpcError::app("unavailable", "插件运行器没有挂载"))
}

fn scope_name(scope: PersistScope) -> &'static str {
    match scope {
        PersistScope::User => "user",
        PersistScope::Project => "project",
    }
}

/// 已知的项目目录：开着的页 + 跨目录名册里的会话 + 进程 cwd（TUI 的启动目录）。
fn known_projects(gateway: &GatewayHandle) -> Vec<std::path::PathBuf> {
    let mut out: Vec<std::path::PathBuf> = Vec::new();
    let mut push = |p: std::path::PathBuf| {
        if !out.contains(&p) {
            out.push(p);
        }
    };
    for page in crate::threads::open_pages(gateway) {
        push(dock_spine::session_cwd(&page.ctx));
    }
    for entry in crate::handlers::thread::fresh_roster(gateway).list() {
        push(entry.cwd);
    }
    if let Ok(cwd) = std::env::current_dir() {
        push(cwd);
    }
    out
}

/// Dock 自带 + 用户级 + 每个已知项目的插件根。自带那层（`$DOCK_HOME/bundled/plugins`）是
/// harness 自己的策略插件（docs/HARNESS-POLICY.md）：能看、能启停、能复制到用户级去改，不能删。
fn plugin_roots_all(gateway: &GatewayHandle) -> Vec<(PersistScope, std::path::PathBuf)> {
    let mut roots = vec![
        (PersistScope::User, dock_spine::bundled_root()),
        (
            PersistScope::User,
            dock_spine::persist_root(PersistScope::User),
        ),
    ];
    for project in known_projects(gateway) {
        roots.push((PersistScope::Project, dock_spine::project_root(&project)));
    }
    roots
}

/// 界面传来的插件目录：规范化后必须是某个已知插件根的直接子目录，否则拒
/// （删除走 `remove_dir_all`，不能让它删到别处去）。canonicalize 把 symlink
/// 解开、把 `..` 压平——连最后一个分量的符号链接一起解，否则 `<根>/link -> ~`
/// 这种能删到根外；不存在的路径直接拒。
fn plugin_dir(gateway: &GatewayHandle, params: &Value) -> Result<std::path::PathBuf, RpcError> {
    let canon = std::path::PathBuf::from(text(params, "path")?)
        .canonicalize()
        .map_err(|_| RpcError::invalid_params("不是插件目录"))?;
    let parent = canon.parent().unwrap_or(std::path::Path::new(""));
    let ok = plugin_roots_all(gateway).iter().any(|(_, root)| {
        root.canonicalize()
            .map(|root| root.as_path() == parent)
            .unwrap_or(false)
    });
    if !ok {
        return Err(RpcError::invalid_params("不是插件目录"));
    }
    // 用规范化后的全路径，后面不再依赖界面传来的文本形式。
    Ok(canon)
}

/// `plugin/list`：插件目录（Dock 自带 + 用户级 + 每个已知项目，按根分组、按目录认）。
/// `scope` 是 `bundled` / `user` / `project`；`policy` = 这个 id 是 Dock 自带的策略（不论现在
/// 这份是自带的还是盖住它的同名插件）：预设的 `plugins` 名单管不住它。
pub fn plugin_list(gateway: &GatewayHandle) -> Result<Value, RpcError> {
    let runner = runner(gateway)?;
    let projects = known_projects(gateway);
    let roots = plugin_roots_all(gateway);
    let disk: Vec<Value> = runner
        .disk_plugins_in(&roots)
        .into_iter()
        .map(|p| {
            let scope = if dock_spine::is_bundled_dir(&p.path) {
                "bundled"
            } else {
                scope_name(p.scope)
            };
            let project = p
                .root
                .parent()
                .and_then(std::path::Path::parent)
                .filter(|_| p.scope == PersistScope::Project)
                .map(|d| d.display().to_string());
            json!({
                "policy": dock_spine::is_bundled_id(&p.id),
                "id": p.id,
                "name": p.name,
                "purpose": p.purpose,
                "scope": scope,
                "project": project,
                "root": p.root.display().to_string(),
                "path": p.path.display().to_string(),
                "enabled": p.enabled,
                "loaded": p.loaded,
                "running": p.running,
                "shadowedBy": p.shadowed_by.map(|d| d.display().to_string()),
                "error": p.error,
                "fault": p.fault.map(|f| json!({
                    "hook": f.hook,
                    "message": f.message,
                    "count": f.count,
                    "guard": f.guard
                })),
                "untrusted": p.untrusted
            })
        })
        .collect();
    Ok(json!({
        "disk": disk,
        "userRoot": dock_spine::persist_root(PersistScope::User).display().to_string(),
        "bundledRoot": dock_spine::bundled_root().display().to_string(),
        "projects": projects.iter().map(|p| p.display().to_string()).collect::<Vec<_>>()
    }))
}

/// `plugin/enable { path, enabled }`：按目录启停一个永久插件（立刻装上跑 / 停掉）。
pub async fn plugin_enable(gateway: &GatewayHandle, params: Value) -> Result<Value, RpcError> {
    let dir = plugin_dir(gateway, &params)?;
    let enabled = flag(&params, "enabled")?;
    runner(gateway)?
        .set_disk_enabled_at(&dir, enabled)
        .await
        .map_err(|e| RpcError::app("plugin_failed", e))?;
    plugin_list(gateway)
}

/// `plugin/customize { path }`：把 Dock 自带的插件复制一份到用户级并换上它（自带的源码随
/// Dock 更新、启动时重写，要改就改这份）。用户级已经有同名的、或复制的那份跑不起来都报错
/// （跑不起来时已经换回自带的）。
pub async fn plugin_customize(gateway: &GatewayHandle, params: Value) -> Result<Value, RpcError> {
    let dir = plugin_dir(gateway, &params)?;
    let copied = runner(gateway)?
        .customize_bundled(&dir)
        .await
        .map_err(|e| RpcError::app("plugin_failed", e))?;
    let mut listing = plugin_list(gateway)?;
    listing["path"] = json!(copied.display().to_string());
    Ok(listing)
}

/// `plugin/delete { path }`：停掉并删这个插件目录。自带的不能删；删的是盖住自带策略的那份
/// 时，自带的会装回来。
pub async fn plugin_delete(gateway: &GatewayHandle, params: Value) -> Result<Value, RpcError> {
    let dir = plugin_dir(gateway, &params)?;
    runner(gateway)?
        .delete_disk_at(&dir)
        .await
        .map_err(|e| RpcError::app("plugin_failed", e))?;
    plugin_list(gateway)
}

/// 开了某个项目的会话：装上这个项目的永久插件（后台跑，不挡开页）。没确认过的项目插件
/// 在打开它的这一页 `page` 上问；项目自带的 config.toml、lsp.json 没确认过的也在这里问。
pub fn boot_project_plugins(
    gateway: &GatewayHandle,
    page: cordis::Context,
    project: std::path::PathBuf,
) {
    let Some(runner) = gateway.ctx().get::<DynamicRunner>(DYNAMIC_CORDIS_RUNNER) else {
        return;
    };
    tokio::spawn(async move {
        // 各问各的，谁也不等谁。
        tokio::join!(
            dock_spine::confirm_project(&page, &project),
            runner.boot_project(&page, &project),
        );
    });
}

/// `skill/list`：跟项目无关的（内置、共享 `~/.agents/skills`、用户级）列一次；每个已知项目
/// 自己那几层（`skills/`、`.agents/skills/`、`.dock/skills/`）按项目列。关掉的也列
/// （`enabled: false`），被同名盖住的标出来。
pub fn skill_list(gateway: &GatewayHandle) -> Result<Value, RpcError> {
    use dock_spine::{LayeredSkill, SkillScope};
    // 打开设置页时顺便把会话里用的那份对齐：页上看得到的，会话里就用得了。
    if let Ok(skills) = skills(gateway) {
        skills.refresh_all();
    }
    let row = |s: &LayeredSkill, project: Option<&str>, shadowed: bool, shadowed_in: &[String]| {
        json!({
            "name": s.skill.name,
            "description": s.skill.description,
            "scope": s.skill.scope.label(),
            "path": s.skill.path.display().to_string(),
            "userInvocable": s.skill.user_invocable,
            "enabled": s.enabled,
            "builtin": s.skill.scope == SkillScope::Builtin,
            // 别的 agent 工具也在用的那个目录。
            "shared": s.skill.scope == SkillScope::Shared,
            "project": project,
            "shadowed": shadowed,
            // 跟项目无关的：在这些项目里被项目自己的同名技能盖住。
            "shadowedIn": shadowed_in
        })
    };
    // 跟项目无关的一份：被同样跟项目无关的盖住了没有，以及在哪些项目里被项目自己的盖住。
    let mut globals: Vec<(LayeredSkill, bool, Vec<String>)> = Vec::new();
    let mut rows: Vec<Value> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let projects = known_projects(gateway);
    for (project, skills) in projects.iter().zip(dock_spine::scan_projects(&projects)) {
        let shown = project.display().to_string();
        for skill in skills {
            if !skill.skill.scope.is_global() {
                if seen.insert(skill.skill.path.clone()) {
                    rows.push(row(&skill, Some(&shown), skill.shadowed_by.is_some(), &[]));
                }
                continue;
            }
            let at = match globals
                .iter()
                .position(|(s, ..)| s.skill.path == skill.skill.path)
            {
                Some(at) => at,
                None => {
                    globals.push((skill.clone(), false, Vec::new()));
                    globals.len() - 1
                }
            };
            match skill.shadowed_by {
                Some(by) if by.is_global() => globals[at].1 = true,
                Some(_) => globals[at].2.push(shown.clone()),
                None => {}
            }
        }
    }
    let mut skills: Vec<Value> = globals
        .iter()
        .map(|(s, shadowed, by)| row(s, None, *shadowed, by))
        .collect();
    skills.extend(rows);
    Ok(json!({ "skills": skills }))
}

fn skills(gateway: &GatewayHandle) -> Result<std::sync::Arc<dock_spine::Skills>, RpcError> {
    gateway
        .ctx()
        .get::<dock_spine::Skills>(dock_spine::SKILLS)
        .ok_or_else(|| RpcError::app("unavailable", "技能服务没有挂载"))
}

/// `skill/enable { path, enabled }`：开关一份技能（`path` 是它的 SKILL.md，得是 `skill/list`
/// 列得出的）。记在用户配置 `[skills] disabled`，所有会话立刻跟着变。
pub fn skill_enable(gateway: &GatewayHandle, params: Value) -> Result<Value, RpcError> {
    let path = std::path::PathBuf::from(text(&params, "path")?);
    let enabled = flag(&params, "enabled")?;
    skills(gateway)?
        .set_enabled(&known_projects(gateway), &path, enabled)
        .map_err(|e| RpcError::app("skill_failed", e))?;
    skill_list(gateway)
}

/// `skill/delete { path }`：卸载一份技能——整个目录移到系统废纸篓。自带的、目录里还套着别的
/// 技能的不行。
pub fn skill_delete(gateway: &GatewayHandle, params: Value) -> Result<Value, RpcError> {
    let path = std::path::PathBuf::from(text(&params, "path")?);
    skills(gateway)?
        .uninstall(&known_projects(gateway), &path)
        .map_err(|e| RpcError::app("skill_failed", e))?;
    skill_list(gateway)
}

/// `secret/list`：插件密钥的名字（不回值）。
pub fn secret_list() -> Result<Value, RpcError> {
    let names = dock_spine::secret_names().map_err(|e| RpcError::app("read_failed", e))?;
    Ok(
        json!({ "names": names, "path": config::dock_home().join("secrets.json").display().to_string() }),
    )
}

/// `secret/set { name, value }`。
pub fn secret_set(params: Value) -> Result<Value, RpcError> {
    let name = text(&params, "name")?;
    let value = params
        .get("value")
        .and_then(Value::as_str)
        .ok_or_else(|| RpcError::invalid_params("缺少 value"))?;
    dock_spine::set_secret(name, value).map_err(write_failed)?;
    secret_list()
}

/// `secret/delete { name }`。
pub fn secret_delete(params: Value) -> Result<Value, RpcError> {
    let name = text(&params, "name")?;
    dock_spine::delete_secret(name).map_err(write_failed)?;
    secret_list()
}

// ---- 配对与设备 ----

fn unix_ms(t: std::time::SystemTime) -> u64 {
    t.duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// `pairing/list`：待批的网页、已配对的来源、要不要接新的配对请求。
pub fn pairing_list(gateway: &GatewayHandle) -> Result<Value, RpcError> {
    let inner = gateway.inner();
    let mut store = inner.pairing.lock().unwrap();
    let pending: Vec<Value> = store
        .pending()
        .into_iter()
        .map(|p| {
            json!({
                "id": p.id,
                "application": p.application,
                "origin": p.origin,
                "createdAt": unix_ms(p.created_at),
                "expiresAt": unix_ms(p.expires_at)
            })
        })
        .collect();
    let bindings: Vec<Value> = store
        .bindings()
        .into_iter()
        .map(|b| json!({ "application": b.application, "origin": b.origin, "boundAt": unix_ms(b.bound_at) }))
        .collect();
    Ok(json!({
        "accepting": store.accepting(),
        "listen": gateway.listen_addr().to_string(),
        "remote": gateway.is_remote(),
        "pending": pending,
        "bindings": bindings
    }))
}

/// `pairing/resolve { id, approve }`：批准 / 拒绝一个配对请求。
pub fn pairing_resolve(gateway: &GatewayHandle, params: Value) -> Result<Value, RpcError> {
    let id = text(&params, "id")?;
    let approve = flag(&params, "approve")?;
    {
        let inner = gateway.inner();
        let mut store = inner.pairing.lock().unwrap();
        if approve {
            store.confirm(id)
        } else {
            store.deny(id)
        }
        .map_err(|e| RpcError::app(e.code, e.message))?;
    }
    pairing_list(gateway)
}

/// `pairing/revoke { origin }`：撤销一个已配对的来源（它手里的 ticket 一起作废）。
pub fn pairing_revoke(gateway: &GatewayHandle, params: Value) -> Result<Value, RpcError> {
    let origin = text(&params, "origin")?;
    gateway
        .inner()
        .pairing
        .lock()
        .unwrap()
        .revoke(origin)
        .map_err(|e| RpcError::app(e.code, e.message))?;
    pairing_list(gateway)
}

/// `pairing/accept { accepting }`：要不要接新的网页配对请求（已配对的不受影响）。
/// 只在本进程里生效，GUI 每次连上按自己存的偏好再设一次。
pub fn pairing_accept(gateway: &GatewayHandle, params: Value) -> Result<Value, RpcError> {
    let accepting = flag(&params, "accepting")?;
    gateway
        .inner()
        .pairing
        .lock()
        .unwrap()
        .set_accepting(accepting);
    pairing_list(gateway)
}

/// `device/list`：远程设备（`dock device`）。
pub fn device_list() -> Result<Value, RpcError> {
    let list = devices::list().map_err(|e| RpcError::app("read_failed", e))?;
    let devices: Vec<Value> = list
        .into_iter()
        .map(|d| json!({ "id": d.id, "name": d.name, "createdAt": d.created_ms, "lastUsedAt": d.last_used_ms }))
        .collect();
    Ok(json!({ "devices": devices }))
}

/// `device/add { name }`：签一枚令牌。令牌**只在这次回包里出现**。
pub fn device_add(params: Value) -> Result<Value, RpcError> {
    let name = text(&params, "name")?;
    let (device, token) = devices::add(name).map_err(|e| RpcError::app("invalid_device", e))?;
    let mut list = device_list()?;
    list["device"] = json!({ "id": device.id, "name": device.name });
    list["token"] = Value::from(token);
    Ok(list)
}

/// `device/revoke { id }`（名字也认）：撤销后连着的这台几秒内被断开。
pub fn device_revoke(params: Value) -> Result<Value, RpcError> {
    let which = text(&params, "id")?;
    devices::revoke(which).map_err(|e| RpcError::app("not_found", e))?;
    device_list()
}

/// 设置页这一块：读写用户级配置、MCP、插件、密钥、配对、设备的方法。全部
/// `trusted_only`——能写 MCP 启动命令就等于能在本机跑程序，只认受信连接（`dock serve`
/// 交给桌面 GUI 的 ticket、设备令牌）。连服务器 / 跑插件 / 等浏览器登录的几条放到连接锁外跑。
pub fn gateway_settings() -> Plugin {
    plugin(
        "gateway.settings",
        Inject::from([GATEWAY_METHODS]),
        |ctx, _: &()| {
            const TRUSTED: MethodPolicy = MethodPolicy {
                detached: false,
                trusted_only: true,
                opens_thread: false,
            };
            const TRUSTED_DETACHED: MethodPolicy = MethodPolicy {
                detached: true,
                ..TRUSTED
            };
            register_methods(
                ctx,
                vec![
                    (
                        protocol::CONFIG_STATUS,
                        TRUSTED,
                        method(|_, _| async move { config_status() }),
                    ),
                    (
                        protocol::CONFIG_GET,
                        TRUSTED,
                        method(|gw, _| async move { config_get(&gw) }),
                    ),
                    (
                        protocol::CONFIG_SET,
                        TRUSTED,
                        method(|gw, params| async move { config_set(&gw, params) }),
                    ),
                    (
                        protocol::CONFIG_ENV,
                        TRUSTED,
                        method(|_, params| async move { config_env(params) }),
                    ),
                    (
                        protocol::MODEL_GET,
                        TRUSTED,
                        method(|_, params| async move { model_get(params) }),
                    ),
                    (
                        protocol::MODEL_SAVE,
                        TRUSTED,
                        method(|gw, params| async move { model_save(&gw, params) }),
                    ),
                    (
                        protocol::MODEL_DELETE,
                        TRUSTED,
                        method(|gw, params| async move { model_delete(&gw, params) }),
                    ),
                    (
                        protocol::MODEL_DEFAULT,
                        TRUSTED,
                        method(|gw, params| async move { model_default(&gw, params) }),
                    ),
                    (
                        protocol::MCP_GET,
                        TRUSTED,
                        method(|_, params| async move { mcp_get(params) }),
                    ),
                    (
                        protocol::MCP_TOOL_ENABLE,
                        TRUSTED,
                        method(|gw, params| async move { mcp_tool_enable(&gw, params).await }),
                    ),
                    (
                        protocol::CUA_STATUS,
                        TRUSTED,
                        method(|gw, _| async move { cua_status(&gw) }),
                    ),
                    (
                        protocol::CUA_ACTION,
                        TRUSTED,
                        method(|gw, params| async move { cua_action(&gw, params) }),
                    ),
                    (
                        protocol::BROWSER_STATUS,
                        TRUSTED,
                        method(|gw, _| async move { browser_status(&gw) }),
                    ),
                    (
                        protocol::PLUGIN_LIST,
                        TRUSTED,
                        method(|gw, _| async move { plugin_list(&gw) }),
                    ),
                    (
                        protocol::PLUGIN_DELETE,
                        TRUSTED,
                        method(|gw, params| async move { plugin_delete(&gw, params).await }),
                    ),
                    (
                        protocol::SKILL_LIST,
                        TRUSTED,
                        method(|gw, _| async move { skill_list(&gw) }),
                    ),
                    (
                        protocol::SKILL_ENABLE,
                        TRUSTED,
                        method(|gw, params| async move { skill_enable(&gw, params) }),
                    ),
                    (
                        protocol::SKILL_DELETE,
                        TRUSTED,
                        method(|gw, params| async move { skill_delete(&gw, params) }),
                    ),
                    (
                        protocol::SECRET_LIST,
                        TRUSTED,
                        method(|_, _| async move { secret_list() }),
                    ),
                    (
                        protocol::SECRET_SET,
                        TRUSTED,
                        method(|_, params| async move { secret_set(params) }),
                    ),
                    (
                        protocol::SECRET_DELETE,
                        TRUSTED,
                        method(|_, params| async move { secret_delete(params) }),
                    ),
                    (
                        protocol::PAIRING_LIST,
                        TRUSTED,
                        method(|gw, _| async move { pairing_list(&gw) }),
                    ),
                    (
                        protocol::PAIRING_RESOLVE,
                        TRUSTED,
                        method(|gw, params| async move { pairing_resolve(&gw, params) }),
                    ),
                    (
                        protocol::PAIRING_REVOKE,
                        TRUSTED,
                        method(|gw, params| async move { pairing_revoke(&gw, params) }),
                    ),
                    (
                        protocol::PAIRING_ACCEPT,
                        TRUSTED,
                        method(|gw, params| async move { pairing_accept(&gw, params) }),
                    ),
                    (
                        protocol::DEVICE_LIST,
                        TRUSTED,
                        method(|_, _| async move { device_list() }),
                    ),
                    (
                        protocol::DEVICE_ADD,
                        TRUSTED,
                        method(|_, params| async move { device_add(params) }),
                    ),
                    (
                        protocol::DEVICE_REVOKE,
                        TRUSTED,
                        method(|_, params| async move { device_revoke(params) }),
                    ),
                    (
                        protocol::MODEL_TEST,
                        TRUSTED_DETACHED,
                        method(|_, params| async move { model_test(params).await }),
                    ),
                    (
                        protocol::PROFILE_GET,
                        TRUSTED,
                        method(|_, _| async move { profile_get() }),
                    ),
                    (
                        protocol::PROFILE_SET,
                        TRUSTED,
                        method(|_, params| async move { profile_set(params) }),
                    ),
                    (
                        protocol::PROVIDER_LIST,
                        TRUSTED,
                        method(|_, _| async move { provider_list() }),
                    ),
                    (
                        protocol::PROVIDER_SAVE,
                        TRUSTED,
                        method(|_, params| async move { provider_save(params) }),
                    ),
                    (
                        protocol::PROVIDER_DELETE,
                        TRUSTED,
                        method(|gw, params| async move { provider_delete(&gw, params) }),
                    ),
                    (
                        protocol::PROVIDER_MODELS,
                        TRUSTED_DETACHED,
                        method(|_, params| async move { provider_models(params).await }),
                    ),
                    (
                        protocol::PROVIDER_CATALOG,
                        TRUSTED_DETACHED,
                        method(|_, _| async move { provider_catalog().await }),
                    ),
                    (
                        protocol::MCP_SAVE,
                        TRUSTED_DETACHED,
                        method(|gw, params| async move { mcp_save(&gw, params).await }),
                    ),
                    (
                        protocol::MCP_DELETE,
                        TRUSTED_DETACHED,
                        method(|gw, params| async move { mcp_delete(&gw, params).await }),
                    ),
                    (
                        protocol::MCP_ENABLE,
                        TRUSTED_DETACHED,
                        method(|gw, params| async move { mcp_enable(&gw, params).await }),
                    ),
                    (
                        protocol::MCP_LOGIN,
                        TRUSTED_DETACHED,
                        method(|gw, params| async move { mcp_login(&gw, params).await }),
                    ),
                    (
                        protocol::AUTH_STATUS,
                        TRUSTED,
                        method(|gw, _| async move { auth_status(&gw) }),
                    ),
                    (
                        protocol::AUTH_LOGIN,
                        TRUSTED_DETACHED,
                        method(|gw, params| async move { auth_login(&gw, params).await }),
                    ),
                    (
                        protocol::AUTH_LOGOUT,
                        TRUSTED_DETACHED,
                        method(|gw, params| async move { auth_logout(&gw, params).await }),
                    ),
                    (
                        protocol::AUTH_CANCEL,
                        TRUSTED_DETACHED,
                        method(|gw, params| async move { auth_cancel(&gw, params).await }),
                    ),
                    (
                        protocol::AUTH_MODELS,
                        TRUSTED_DETACHED,
                        method(|gw, params| async move { auth_models(&gw, params).await }),
                    ),
                    (
                        protocol::AUTH_USAGE,
                        TRUSTED_DETACHED,
                        method(|gw, params| async move { auth_usage(&gw, params).await }),
                    ),
                    (
                        protocol::PLUGIN_ENABLE,
                        TRUSTED_DETACHED,
                        method(|gw, params| async move { plugin_enable(&gw, params).await }),
                    ),
                    (
                        protocol::PLUGIN_CUSTOMIZE,
                        TRUSTED_DETACHED,
                        method(|gw, params| async move { plugin_customize(&gw, params).await }),
                    ),
                ],
            )?;
            // 订阅通道的账号 / 登录状态变了：推给受信连接（载荷只有 provider id）。
            let live = ctx.clone();
            let listener = ctx.on(dock_spine::AUTH_CHANGED, move |provider: &String| {
                if let Some(table) = live.get::<GatewayMethods>(GATEWAY_METHODS) {
                    table.notify_trusted(
                        protocol::AUTH_CHANGED,
                        serde_json::json!({ "provider": provider }),
                    );
                }
            })?;
            ctx.effect("gateway.settings.authChanged", |scope| {
                scope.own(listener);
                Ok(())
            })?;
            Ok(None)
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 没登录 / 没资格要让界面清掉旧额度，别的失败留着上次的数。
    #[test]
    fn usage_errors_say_whether_to_drop_the_old_numbers() {
        use dock_base::auth::AuthError;
        assert_eq!(
            usage_error_code(&AuthError::NeedsLogin { reason: "x".into() }),
            "needs_login"
        );
        assert_eq!(
            usage_error_code(&AuthError::NotEligible { code: "x".into() }),
            "not_eligible"
        );
        assert_eq!(
            usage_error_code(&AuthError::Transport("x".into())),
            "usage_failed"
        );
    }

    #[test]
    fn profile_round_trips_both_files_and_rejects_unknown_kinds() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("dock-home");
        let empty = profile_get_in(&home);
        assert_eq!(empty["about"]["text"], "");
        let saved = profile_set_in(&home, "about", "我是后端工程师。\n\n\n").unwrap();
        assert_eq!(saved["about"]["text"], "我是后端工程师。\n");
        assert_eq!(
            std::fs::read_to_string(home.join("USER.md")).unwrap(),
            "我是后端工程师。\n"
        );
        profile_set_in(&home, "instructions", "回答用中文").unwrap();
        assert_eq!(
            std::fs::read_to_string(home.join("AGENTS.md")).unwrap(),
            "回答用中文\n"
        );
        // 清空 = 空文件（注入时整层跳过）。
        profile_set_in(&home, "about", "  \n").unwrap();
        assert_eq!(std::fs::read_to_string(home.join("USER.md")).unwrap(), "");
        assert!(profile_set_in(&home, "nope", "x").is_err());
        let huge = "x".repeat(PROFILE_MAX_BYTES + 1);
        assert!(profile_set_in(&home, "about", &huge).is_err());
    }
}
