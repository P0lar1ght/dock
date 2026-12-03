//! `preset/list`：GUI 新对话页选预设用。预设在创建会话时选定（`thread/start
//! {presetId}`），之后不在会话中途换，所以不给切换方法。
//! `preset/create` / `preset/delete`：GUI 的自定义预设（写用户层 `~/.dock/presets`）。
//! `preset/get` / `preset/update` / `tool/catalog`：GUI 预设编辑器（同 TUI `/preset` 画布）。

use serde_json::{json, Value};

use cordis_spine::{
    is_shipped, shipped_roles, AgentPreset, AgentPresets, PresetEdit, PresetOrigin, SubagentDef,
    Tools, AGENT_PRESETS, TOOLS,
};

use crate::handle::GatewayHandle;
use crate::protocol::{self, RpcError};

use cordis::{plugin, Inject, Plugin};

use crate::methods::{method, register_methods, MethodPolicy, GATEWAY_METHODS};

/// 顺序和 TUI `/preset` 一样。`defaultId` 是不带 `presetId` 开新会话时用的那个。
/// 坏掉的预设也列出来（`available: false` + `error`），但 `thread/start` 会拒。
/// 每次现读盘（`resync`），所以别处写进用户层的预设下次列就在。
/// 给了 `cwd` 就列那个项目能选的（内置 + 用户层 + `cwd/.dock/presets`）；不给是进程
/// cwd 的项目层，GUI 下那是应用数据目录，不是用户的项目。
pub fn list(gateway: &GatewayHandle, params: Value) -> Result<Value, RpcError> {
    let presets = gateway
        .ctx()
        .get::<AgentPresets>(AGENT_PRESETS)
        .ok_or_else(|| RpcError::app("unavailable", "预设服务没有挂载"))?;
    let cwd = params
        .get("cwd")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    // 预设可能是会话里模型用 write_file 写的：每次列都现读一遍盘。
    presets.resync();
    let listed = match cwd {
        Some(cwd) => presets.list_at(std::path::Path::new(cwd)),
        None => presets.list(),
    };
    let items: Vec<Value> = listed.into_iter().map(summary).collect();
    Ok(json!({ "presets": items, "defaultId": presets.current_id() }))
}

/// `preset/create { preset }`：新建用户层预设，一次写下整份定义（字段同
/// `preset/update`，见 [`parse_edit`]）。先校验再写盘：校验不过回 `invalid_params`、
/// 盘上什么都不留。不切当前预设。回新预设（同 `preset/list` 的一项）。
///
/// 旧写法 `preset/create { name, icon?, description?, basedOn? }` 仍然认：先建一份
/// （`basedOn` 给了就照它复制人设、工具名单和子代理），客户端再 `preset/update`。
pub fn create(gateway: &GatewayHandle, params: Value) -> Result<Value, RpcError> {
    let presets = service(gateway)?;
    if let Some(body) = params.get("preset") {
        if !body.is_object() {
            return Err(RpcError::invalid_params("preset 是对象"));
        }
        let made = presets
            .create_from(parse_edit(body, None)?)
            .map_err(|e| RpcError::app("invalid_params", e))?;
        return Ok(json!({ "preset": summary(made) }));
    }
    let text = |key: &str| params.get(key).and_then(Value::as_str);
    let name = text("name").ok_or_else(|| RpcError::invalid_params("name is required"))?;
    let made = presets
        .create_custom(
            name,
            text("icon").filter(|s| !s.is_empty()).map(String::from),
            text("description").unwrap_or(""),
            text("basedOn").filter(|s| !s.is_empty()),
        )
        .map_err(|e| RpcError::app("invalid_params", e))?;
    Ok(json!({ "preset": summary(made) }))
}

/// `preset/delete { id }`：删用户 / 项目层预设；内置的删不掉。已经用它开过的会话不受
/// 影响（会话记着预设 id，列表里找不到时客户端自己归类）。
pub fn delete(gateway: &GatewayHandle, params: Value) -> Result<Value, RpcError> {
    let id = params
        .get("id")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| RpcError::invalid_params("id is required"))?;
    service(gateway)?
        .delete(id)
        .map_err(|e| RpcError::app("invalid_params", e))?;
    Ok(json!({ "ok": true, "id": id }))
}

/// `preset/get { id }`：一个预设的完整定义，给编辑器用。损坏的预设 `available: false`，
/// `error` 是解析错误，`path` 是它的文件（客户端可以让用户去外部编辑器改）。
/// `skills` / `mcpServers` / `plugins`：`null` = 全部，数组 = 名单；`hooks`：`null` = 默认
/// （跑），`false` = 不跑。
pub fn get(gateway: &GatewayHandle, params: Value) -> Result<Value, RpcError> {
    let id = id_param(&params)?;
    let presets = service(gateway)?;
    let p = presets
        .get(id)
        .ok_or_else(|| RpcError::app("not_found", format!("没有预设 {id}")))?;
    let path = presets.file_of(id).map(|p| p.display().to_string());
    let shipped_roles = shipped_roles(id);
    let agents: Vec<Value> = p
        .agents
        .iter()
        .map(|(role, def)| {
            json!({
                "id": role,
                "name": def.name,
                "description": def.description,
                "persona": def.persona,
                "tools": def.tools,
                "residentTools": def.resident_tools,
                "onDemandTools": def.on_demand_tools,
                "replacePrompt": def.replace_prompt,
                "listings": def.listings,
                "readOnly": def.read_only,
                "keepAlive": def.keep_alive.unwrap_or(false),
                "builtin": shipped_roles.iter().any(|r| r == role),
            })
        })
        .collect();
    let mut item = summary(p.clone());
    let obj = item.as_object_mut().expect("summary is an object");
    obj.insert("name".into(), json!(p.name));
    obj.insert("order".into(), json!(p.order));
    obj.insert("persona".into(), json!(p.persona));
    obj.insert("replacePrompt".into(), json!(p.replace_prompt));
    obj.insert("tools".into(), json!(p.tools));
    obj.insert("residentTools".into(), json!(p.resident_tools));
    obj.insert("onDemandTools".into(), json!(p.on_demand_tools));
    obj.insert("skills".into(), json!(p.skills));
    obj.insert("mcpServers".into(), json!(p.mcp_servers));
    obj.insert("plugins".into(), json!(p.plugins));
    obj.insert("hooks".into(), json!(p.hooks));
    obj.insert("agents".into(), json!(agents));
    obj.insert("path".into(), json!(path));
    Ok(json!({ "preset": item }))
}

/// `preset/update { id, preset }`：整份写下（`preset` 同 `preset/get` 的字段）。内置预设
/// 写成用户层覆盖；损坏的预设整份重写。回 `preset`（同 `preset/list` 的一项）。
/// 字段见 [`parse_edit`]。
pub fn update(gateway: &GatewayHandle, params: Value) -> Result<Value, RpcError> {
    let id = id_param(&params)?;
    let body = params
        .get("preset")
        .filter(|v| v.is_object())
        .ok_or_else(|| RpcError::invalid_params("preset is required"))?;
    let presets = service(gateway)?;
    let existing = presets.get(id);
    let edit = parse_edit(body, existing.as_ref())?;
    let saved = presets
        .update(id, edit)
        .map_err(|e| RpcError::app("invalid_params", e))?;
    Ok(json!({ "preset": summary(saved) }))
}

/// 名单字段：不传 = 保持原样（外层 `None`）；`null` = 不设名单（全部）；数组 = 名单。
fn opt_list(v: &Value, key: &str) -> Result<Option<Option<Vec<String>>>, RpcError> {
    match v.get(key) {
        None => Ok(None),
        Some(Value::Null) => Ok(Some(None)),
        Some(Value::Array(items)) => items
            .iter()
            .map(|t| {
                t.as_str()
                    .map(String::from)
                    .ok_or_else(|| RpcError::invalid_params(format!("{key} 只收字符串")))
            })
            .collect::<Result<_, _>>()
            .map(|list| Some(Some(list))),
        Some(_) => Err(RpcError::invalid_params(format!("{key} 是数组或 null"))),
    }
}

/// `preset/update` / `preset/create` 的 `preset`：`name` `description` `icon` `order`
/// `persona` `replacePrompt` `tools` `residentTools` `onDemandTools` `skills`
/// `mcpServers` `plugins` `hooks` `starters` `agents[]`。
///
/// 后来加的字段**不传就保持原样**（`existing` 里的；新建时是默认），免得不认识它们的
/// 老客户端整份写回时把 yml 里配的清掉：`residentTools` / `onDemandTools`（预设和各
/// 子代理都是）、`skills` / `mcpServers` / `plugins` / `hooks` / `starters`、子代理的
/// `keepAlive`。名单字段传 `null` = 不设名单（全部；`onDemandTools` 是全部常驻、子代理
/// 继承预设的）；`hooks: null` = 默认（跑）。
fn parse_edit(body: &Value, existing: Option<&AgentPreset>) -> Result<PresetEdit, RpcError> {
    let text = |v: &Value, key: &str| v.get(key).and_then(Value::as_str).unwrap_or("").to_string();
    let flag = |v: &Value, key: &str| v.get(key).and_then(Value::as_bool).unwrap_or(false);
    // `tools`：不传和 `null` 一样，都是全部工具（这一项从一开始就在）。
    let tools = |v: &Value| -> Result<Option<Vec<String>>, RpcError> {
        Ok(opt_list(v, "tools")?.flatten())
    };
    let resident = |v: &Value| -> Result<Option<Vec<String>>, RpcError> {
        Ok(opt_list(v, "residentTools")?.flatten())
    };
    let existing_role = |role: &str| existing.and_then(|p| p.agents.get(role));
    let mut agents: Vec<(String, SubagentDef)> = Vec::new();
    for a in body
        .get("agents")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let role = text(a, "id");
        if agents.iter().any(|(r, _)| *r == role) {
            return Err(RpcError::app(
                "invalid_params",
                format!("子代理 id 重复：{role}"),
            ));
        }
        let old = existing_role(&role);
        let def = SubagentDef {
            name: text(a, "name"),
            description: text(a, "description"),
            persona: text(a, "persona"),
            tools: tools(a)?,
            resident_tools: resident(a)?
                .unwrap_or_else(|| old.map(|d| d.resident_tools.clone()).unwrap_or_default()),
            on_demand_tools: opt_list(a, "onDemandTools")?
                .unwrap_or_else(|| old.and_then(|d| d.on_demand_tools.clone())),
            replace_prompt: flag(a, "replacePrompt"),
            listings: flag(a, "listings"),
            read_only: flag(a, "readOnly"),
            // `keep_alive` 缺省**沿用已有的**：不带这个字段的请求（老客户端）老实传
            // `false` 会把内置 `warden` 的 `观` 的常驻标记抹掉。`None` = 没写这一项：
            // 叠加时沿用下层（内置角色的常驻标记）。
            keep_alive: a
                .get("keepAlive")
                .and_then(Value::as_bool)
                .or_else(|| old.and_then(|d| d.keep_alive)),
        };
        agents.push((role, def));
    }
    let hooks = match body.get("hooks") {
        None => None,
        Some(Value::Null) => Some(None),
        Some(Value::Bool(on)) => Some(Some(*on)),
        Some(_) => return Err(RpcError::invalid_params("hooks 是布尔或 null")),
    };
    let starters = match body.get("starters") {
        None => None,
        Some(Value::Null) => Some(Vec::new()),
        Some(Value::Array(items)) => Some(
            items
                .iter()
                .map(|t| {
                    t.as_str()
                        .map(String::from)
                        .ok_or_else(|| RpcError::invalid_params("starters 只收字符串"))
                })
                .collect::<Result<_, _>>()?,
        ),
        Some(_) => return Err(RpcError::invalid_params("starters 是数组或 null")),
    };
    Ok(PresetEdit {
        name: text(body, "name"),
        description: text(body, "description"),
        icon: body
            .get("icon")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(String::from),
        order: body.get("order").and_then(Value::as_i64),
        persona: text(body, "persona"),
        replace_prompt: flag(body, "replacePrompt"),
        tools: tools(body)?,
        resident_tools: resident(body)?,
        on_demand_tools: opt_list(body, "onDemandTools")?,
        skills: opt_list(body, "skills")?,
        mcp_servers: opt_list(body, "mcpServers")?,
        plugins: opt_list(body, "plugins")?,
        hooks,
        starters,
        agents,
    })
}

/// `tool/catalog { includeMcp? }`：预设能选的工具（同 TUI `/preset` 画布左栏：已注册的
/// 工具，默认不含 MCP）。`summary` 是描述的第一句；`kind`：`resident` 常驻 / `deferred`
/// 按需 / `dynamic` 运行中的动态包（不受允许名单限制）/ `mcp`（只在 `includeMcp: true`
/// 时出现，另带 `server`；给「常驻工具」选，MCP 不受允许名单限制）。
/// 每项另带 `description`（发给模型的完整描述）和 `parameters`（参数的 JSON Schema，解析
/// 不了是 `null`）：配置预设时逐个看清工具干什么、收什么参数。
pub fn tool_catalog(gateway: &GatewayHandle, params: Value) -> Result<Value, RpcError> {
    let include_mcp = params
        .get("includeMcp")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let tools = gateway
        .ctx()
        .get::<Tools>(TOOLS)
        .ok_or_else(|| RpcError::app("unavailable", "工具表没有挂载"))?;
    let items: Vec<Value> = tools
        .specs()
        .into_iter()
        .filter(|s| include_mcp || !tools.is_mcp(&s.name))
        .map(|s| {
            let parameters =
                serde_json::from_str::<Value>(&s.parameters_json).unwrap_or(Value::Null);
            if tools.is_mcp(&s.name) {
                let server = cordis_spine::split_mcp_public_name(&s.name).map(|(server, _)| server);
                return json!({
                    "name": s.name,
                    "summary": first_sentence(&s.description),
                    "description": s.description,
                    "parameters": parameters,
                    "kind": "mcp",
                    "server": server,
                });
            }
            // 按需看的是这一页当前预设（`on_demand_tools`）与登记方式两边。
            let kind = if tools.is_dynamic(&s.name) {
                "dynamic"
            } else if tools.hidden_on(gateway.ctx(), &s.name) {
                "deferred"
            } else {
                "resident"
            };
            json!({
                "name": s.name,
                "summary": first_sentence(&s.description),
                "description": s.description,
                "parameters": parameters,
                "kind": kind,
            })
        })
        .collect();
    Ok(json!({ "tools": items }))
}

/// 描述的第一句（到第一个句号 / 换行），最多 80 个字符。
fn first_sentence(description: &str) -> String {
    let line = description.trim().lines().next().unwrap_or("").trim();
    let mut end = line.len();
    for pat in ["。", ". ", "；"] {
        if let Some(i) = line.find(pat) {
            end = end.min(i + if pat == ". " { 1 } else { pat.len() });
        }
    }
    let cut = &line[..end];
    if cut.chars().count() > 80 {
        let mut s: String = cut.chars().take(79).collect();
        s.push('…');
        s
    } else {
        cut.to_string()
    }
}

fn id_param(params: &Value) -> Result<&str, RpcError> {
    params
        .get("id")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| RpcError::invalid_params("id is required"))
}

fn service(gateway: &GatewayHandle) -> Result<std::sync::Arc<AgentPresets>, RpcError> {
    gateway
        .ctx()
        .get::<AgentPresets>(AGENT_PRESETS)
        .ok_or_else(|| RpcError::app("unavailable", "预设服务没有挂载"))
}

fn summary(p: AgentPreset) -> Value {
    json!({
        "id": p.id,
        "label": if p.name.trim().is_empty() { p.id.clone() } else { p.name },
        "description": p.description,
        "icon": p.icon,
        // 内置预设的 id（`origin` 可能是 user / project：用户改过的覆盖层）。删它 = 丢掉
        // 改动、恢复内置版本，客户端要照这个说清楚。
        "builtin": is_shipped(&p.id),
        "origin": match p.origin {
            PresetOrigin::Shipped => "shipped",
            PresetOrigin::User => "user",
            PresetOrigin::Project => "project",
        },
        "available": p.broken.is_none(),
        "error": p.broken,
        // 新对话页选中它时给的示例提问。
        "starters": p.starters,
    })
}

/// 预设编辑器这一块：`preset/*` 与 `tool/catalog`。
pub fn gateway_presets() -> Plugin {
    plugin(
        "gateway.presets",
        Inject::from([GATEWAY_METHODS]),
        |ctx, _: &()| {
            register_methods(
                ctx,
                vec![
                    (
                        protocol::PRESET_LIST,
                        MethodPolicy::default(),
                        method(|gw, params| async move { list(&gw, params) }),
                    ),
                    (
                        protocol::PRESET_CREATE,
                        MethodPolicy::default(),
                        method(|gw, params| async move { create(&gw, params) }),
                    ),
                    (
                        protocol::PRESET_DELETE,
                        MethodPolicy::default(),
                        method(|gw, params| async move { delete(&gw, params) }),
                    ),
                    (
                        protocol::PRESET_GET,
                        MethodPolicy::default(),
                        method(|gw, params| async move { get(&gw, params) }),
                    ),
                    (
                        protocol::PRESET_UPDATE,
                        MethodPolicy::default(),
                        method(|gw, params| async move { update(&gw, params) }),
                    ),
                    (
                        protocol::TOOL_CATALOG,
                        MethodPolicy::default(),
                        method(|gw, params| async move { tool_catalog(&gw, params) }),
                    ),
                ],
            )?;
            Ok(None)
        },
    )
}
