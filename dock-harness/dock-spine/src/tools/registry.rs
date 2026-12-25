//! DSH `ctx.tools`: one registry. Capability plugins call [`Tools::register`].

use std::sync::{Arc, Mutex};

use cordis::{plugin, Context, Disposable, Inject, Plugin};
use indexmap::IndexMap;

use crate::agent::capability::CapabilityMode;
use crate::agent::presets::{blocked_tool_message, AgentPresets, MINIMAL_PRESET_ID};
use crate::agent::runtime::BoxFuture;
use crate::agent::turn::TurnControl;
use crate::host::approval;
use crate::host::permissions::{Decision, Permissions};
use crate::host::sandbox::Gate as SandboxGate;
use crate::host::settings::PermissionMode;
use crate::names::{
    AGENT_PRESETS, CAPABILITY, CRON, JOBS, PERMISSIONS, SESSIONS, TOOLS, TOOLS_EXECUTE,
    TOOLS_PRE_EXECUTE, TOOLS_START, TURN,
};
use crate::session::log::Sessions;
use crate::tools::cron::Cron;
use crate::tools::workspace;
use dock_base::acp;
use dock_base::types::ApprovalBy;
use dock_base::types::{PreExecute, ToolCall, ToolResult, ToolSpec};

tokio::task_local! {
    static EXEC_CTX: Context;
    static CALL_ARGUMENTS: String;
    static CALL_ID: String;
}

/// [`crate::TOOLS_START`] 的载荷：这次调用真要跑了。名字和参数是改写、改道之后的。
#[derive(Clone, Debug)]
pub struct ToolStart {
    pub call_id: String,
    pub name: String,
    pub arguments: String,
    /// 还在跑吗。停止时等不及它收尾就扔下的调用不会有 `tools/execute`，这里断了就是没了。
    pub alive: std::sync::Weak<()>,
}

/// 正在跑的工具体属于哪一次调用（`ToolCall::id`）。工具体里起的东西（后台命令、出网）要
/// 追到是哪次调用发起的就靠它（审计）。不在工具体里是 `None`。
pub fn current_call_id() -> Option<String> {
    CALL_ID.try_with(|id| id.clone()).ok()
}

/// 这颗工具被本会话的能力档位挡住了吗？
///
/// 没挂 `"capability"` 的会话（主会话、以及没指定档位的子代理）一律放行——档位
/// 是**收窄**，不是新的准入条件。
fn capability_denies(exec: &Context, name: &str) -> bool {
    match exec.get::<CapabilityMode>(CAPABILITY) {
        Some(mode) => !mode.allows(name),
        None => false,
    }
}

/// Context of the agent currently running (child isolate when nested) — set
/// around tool execution and around the `agent/step-start` waterfall.
///
/// waterfall 的 handler 只拿得到载荷，拿不到调用方 ctx（[`crate::StepStart`] 的
/// `identity` 就是为此才挂在载荷上的）。需要**子代理自己那份**会话 / 设置的
/// handler 走这里。
pub fn exec_ctx() -> Option<Context> {
    EXEC_CTX.try_with(|c| c.clone()).ok()
}

/// 在 `f` 执行期间挂上「当前正在跑的 agent 的 ctx」。同步版的
/// [`EXEC_CTX`] scope，给循环里那几个同步 waterfall 用。
/// [`simulate_pre_execute`] 的结论：这次调用过了 `tools/pre-execute` 会怎样。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PreExecuteVerdict {
    /// 照原样放行（之后还要过权限门）。
    Allowed,
    /// 有钩子要用户点头（自动批准也不算）。
    Ask(String),
    /// 有钩子拒了，理由是给模型看的工具结果。
    Denied(String),
    /// 被改写：改道成别的工具或换了参数。
    Rewritten { name: String, arguments: String },
    /// 拦截钩子自己出错了，没给出裁决：真调用时会改东西的要问用户，只读的照常。
    Broken(String),
}

/// 只跑一次 `tools/pre-execute` waterfall，**不执行工具**：看挂在 `ctx` 上的钩子会怎么
/// 处理一次 `name(arguments)` 的调用。`dock check plugin --pre-execute` 用它离线验证钩子
/// 插件（拦 `rm -rf` 的插件不用真跑 `rm -rf` 来试）。
pub fn simulate_pre_execute(ctx: &Context, name: &str, arguments: &str) -> PreExecuteVerdict {
    let seed = PreExecute::new(name, arguments, dock_base::types::ROOT_IDENTITY);
    let fallback = seed.clone();
    let pre = with_exec_ctx(ctx, || {
        CALL_ID.sync_scope("dock-check".to_string(), || {
            ctx.waterfall(TOOLS_PRE_EXECUTE, seed, move || fallback)
        })
    });
    if let Some(reason) = pre.denial() {
        return PreExecuteVerdict::Denied(reason.to_string());
    }
    if let Some(reason) = pre.broken_guard() {
        return PreExecuteVerdict::Broken(reason.to_string());
    }
    if let Some(reason) = pre.ask_reason() {
        return PreExecuteVerdict::Ask(reason.to_string());
    }
    if pre.redirected() || pre.arguments() != arguments {
        return PreExecuteVerdict::Rewritten {
            name: pre.name().to_string(),
            arguments: pre.arguments().to_string(),
        };
    }
    PreExecuteVerdict::Allowed
}

/// 测试用：在 `exec` 这一页上、以 `call_id` 跑一次 `tools/pre-execute`（和真调用同样的
/// task-local），不跑工具体。和 [`finish_for_test`] 配着用，拼出两页交错的调用。
#[cfg(test)]
pub(crate) fn pre_execute_for_test(
    exec: &Context,
    call_id: &str,
    name: &str,
    arguments: &str,
) -> PreExecute {
    let seed = PreExecute::new(name, arguments, dock_base::types::ROOT_IDENTITY);
    let fallback = seed.clone();
    with_exec_ctx(exec, || {
        CALL_ID.sync_scope(call_id.to_string(), || {
            exec.waterfall(TOOLS_PRE_EXECUTE, seed, move || fallback)
        })
    })
}

/// 测试用：在 `exec` 这一页上把 `result` 走一遍 `tools/execute`（同 [`finish`]）。
#[cfg(test)]
pub(crate) fn finish_for_test(exec: &Context, arguments: &str, result: ToolResult) -> ToolResult {
    finish(exec, arguments, result)
}

/// 插件脚本经 `host.call_tool` 发起的调用（结果给代码解析，不是给模型看）。
const SCRIPT_CALL: &str = "rhai-";

pub(crate) fn script_call_id(plugin_id: &str) -> String {
    format!("{SCRIPT_CALL}{plugin_id}")
}

pub(crate) fn from_script(call_id: &str) -> bool {
    call_id.starts_with(SCRIPT_CALL)
}

pub(crate) fn with_exec_ctx<R>(ctx: &Context, f: impl FnOnce() -> R) -> R {
    EXEC_CTX.sync_scope(ctx.clone(), f)
}

/// 异步版 [`with_exec_ctx`]。工具体本身跑在 `Tools::execute_on` 的 scope 里；
/// 整轮（[`crate::LoopHandle`]）也挂一层，让系统提示、压缩这些轮内逻辑能拿到
/// 当前这页。传输层测试要复现「两页各调一次」时也走这里。
pub(crate) async fn with_exec_ctx_async<T>(
    ctx: Context,
    fut: impl std::future::Future<Output = T>,
) -> T {
    EXEC_CTX.scope(ctx, fut).await
}

/// Body stored by [`Tools::register`]. Owns what it needs; do not capture `Tools`.
pub type ToolBody = Arc<dyn Fn(ToolCall) -> BoxFuture<'static, ToolResult> + Send + Sync>;

/// 工具自己定权限请求：`(调用方那一页, 参数 JSON) -> Some((键, 摘要))`。「始终允许 / 始终拒绝」
/// 按键记；摘要给用户看。回 `None` = 这次调用只读、不用过门（比如只列出状态）；沙箱要问、
/// 插件要求确认时照样问，键退回工具名。不给这个函数就按工具名记（[`permission_request`]）。
pub type PermissionFn = Arc<dyn Fn(&Context, &str) -> Option<(String, String)> + Send + Sync>;

struct Entry {
    spec: ToolSpec,
    body: ToolBody,
    kind: ExtraKind,
    /// 登记它的行为插件（`.dock/plugins/<id>/` 的 id）：预设的 `plugins` 名单外的
    /// 插件，它的工具在那一页叫不动。只有插件目录装的动态包带这一项。
    owner: Option<String>,
    /// 这颗工具自己定的权限键 / 摘要（[`Tools::register_with_permission`]）。
    permission: Option<PermissionFn>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ExtraKind {
    Regular,
    /// Running dynamic Cordis package — hidden from the sampler, discovered
    /// via `search_tool` / `use_tool`, bypasses Agent preset allowlist.
    Dynamic,
    /// Live MCP tool — bypasses Agent preset allowlist while the server/tool is on.
    Mcp,
    /// Infrequent local tool — hidden from the sampler, discovered via
    /// `search_tool` and called with `use_tool`. Allowlist still applies.
    Deferred,
}

/// Named `tools` service. Echo backend for tests; workspace backend for the app.
/// Extra capabilities register here (DSH `ctx.tools.register`), they do not
/// provide a second `tools.*` dispatcher.
#[derive(Clone)]
pub struct Tools {
    ctx: Context,
    workspace: bool,
    extra: Arc<Mutex<IndexMap<String, Entry>>>,
}

impl Tools {
    pub fn echo(ctx: Context) -> Self {
        Self {
            ctx,
            workspace: false,
            extra: Arc::new(Mutex::new(IndexMap::new())),
        }
    }

    pub fn workspace(ctx: Context) -> Self {
        Self {
            ctx,
            workspace: true,
            extra: Arc::new(Mutex::new(IndexMap::new())),
        }
    }

    /// Register a model-facing tool. Duplicate names in this layer throw.
    /// Workspace builtins cannot be shadowed. Disposed with the calling fiber
    /// when the returned handle is owned (via `ctx.effect` / apply return).
    pub fn register(&self, spec: ToolSpec, body: ToolBody) -> cordis::Result<Disposable> {
        self.register_inner(spec, body, ExtraKind::Regular)
    }

    /// Register a tool from a dynamic Cordis package. Hidden from the sampler
    /// (discovered via `search_tool` and called with `use_tool`), but bypasses
    /// Agent preset allowlist so dynamic tools remain callable while active.
    pub fn register_dynamic(&self, spec: ToolSpec, body: ToolBody) -> cordis::Result<Disposable> {
        self.register_inner(spec, body, ExtraKind::Dynamic)
    }

    /// [`Self::register_dynamic`]，记下是哪颗行为插件登记的：预设没绑这颗插件的页上，
    /// 它的工具不进工具表、搜不到、调了也挡（[`AgentPresets::allows_plugin`]）。
    pub fn register_plugin_tool(
        &self,
        spec: ToolSpec,
        body: ToolBody,
        plugin_id: &str,
    ) -> cordis::Result<Disposable> {
        let name = spec.name.clone();
        let d = self.register_inner(spec, body, ExtraKind::Dynamic)?;
        if let Some(entry) = self.extra.lock().unwrap().get_mut(&name) {
            entry.owner = Some(plugin_id.to_string());
        }
        Ok(d)
    }

    /// [`Self::register`]，权限请求的键和摘要由这颗工具自己定（比如按它作用的项目记，
    /// 对一个项目点的「始终允许」不覆盖别的项目）。
    pub fn register_with_permission(
        &self,
        spec: ToolSpec,
        body: ToolBody,
        permission: PermissionFn,
    ) -> cordis::Result<Disposable> {
        let name = spec.name.clone();
        let d = self.register_inner(spec, body, ExtraKind::Regular)?;
        if let Some(entry) = self.extra.lock().unwrap().get_mut(&name) {
            entry.permission = Some(permission);
        }
        Ok(d)
    }

    /// 这次调用的权限键和摘要：工具自己定了就用它的（`None` = 这次不用过门），否则按
    /// [`permission_request`]。
    fn permission_for(
        &self,
        exec: &Context,
        name: &str,
        arguments: &str,
    ) -> Option<(String, String)> {
        let own = self
            .extra
            .lock()
            .unwrap()
            .get(name)
            .and_then(|e| e.permission.clone());
        match own {
            Some(describe) => describe(exec, arguments),
            None => Some(permission_request(exec, name, arguments)),
        }
    }

    /// 这次调用平常要不要过权限门（不看权限模式）：只读的不用。
    fn asks_first(&self, exec: &Context, name: &str, arguments: &str) -> bool {
        // 只读 bash（`ls`、`rg`、`git status`…）不问：同 Claude Code。
        let quiet_bash = name == "bash" && crate::tools::read_only::quiet_bash(arguments);
        acp::needs_permission(name)
            && !quiet_bash
            // 工具自己定的权限请求：回 `None` 的是只读的那几种调用，不问。
            && self.permission_for(exec, name, arguments).is_some()
    }

    /// Infrequent local tools: registered for `search_tool` / `use_tool`,
    /// omitted from the sampler tools array and occupancy. Execute still
    /// applies Agent preset allowlists (unlike MCP extras).
    pub fn register_deferred(&self, spec: ToolSpec, body: ToolBody) -> cordis::Result<Disposable> {
        self.register_inner(spec, body, ExtraKind::Deferred)
    }

    /// MCP extras: registered for `use_tool` dispatch, omitted from the
    /// sampler tools array and occupancy. Execute still bypasses the Agent
    /// preset allowlist so `mcp_{server}__{tool}` can run after discovery.
    pub fn register_mcp(&self, spec: ToolSpec, body: ToolBody) -> cordis::Result<Disposable> {
        self.register_inner(spec, body, ExtraKind::Mcp)
    }

    fn register_inner(
        &self,
        spec: ToolSpec,
        body: ToolBody,
        kind: ExtraKind,
    ) -> cordis::Result<Disposable> {
        let name = spec.name.clone();
        if self.workspace && workspace::handles(&name) {
            return Err(cordis::Error::plugin(format!(
                "cannot shadow workspace tool {name}"
            )));
        }
        {
            let mut extra = self.extra.lock().unwrap();
            if extra.contains_key(&name) {
                return Err(cordis::Error::plugin(format!("duplicate tool {name}")));
            }
            extra.insert(
                name.clone(),
                Entry {
                    spec,
                    body,
                    kind,
                    owner: None,
                    permission: None,
                },
            );
        }
        Ok(self.disposable_for(&name))
    }

    /// Replace an existing MCP tool in place so `specs()` order (and the
    /// sampler tools prefix) does not move. Returns a new unregister handle;
    /// drop the previous handle without disposing.
    pub fn patch_mcp(&self, spec: ToolSpec, body: ToolBody) -> Option<Disposable> {
        let name = spec.name.clone();
        {
            let mut extra = self.extra.lock().unwrap();
            let entry = extra.get_mut(&name)?;
            if entry.kind != ExtraKind::Mcp {
                return None;
            }
            entry.spec = spec;
            entry.body = body;
        }
        Some(self.disposable_for(&name))
    }

    fn disposable_for(&self, name: &str) -> Disposable {
        let extra = self.extra.clone();
        let name = name.to_string();
        Disposable::from_fn(move || {
            extra.lock().unwrap().shift_remove(&name);
        })
    }

    pub fn is_dynamic(&self, name: &str) -> bool {
        self.extra
            .lock()
            .unwrap()
            .get(name)
            .is_some_and(|e| e.kind == ExtraKind::Dynamic)
    }

    pub fn is_mcp(&self, name: &str) -> bool {
        self.extra
            .lock()
            .unwrap()
            .get(name)
            .is_some_and(|e| e.kind == ExtraKind::Mcp)
    }

    pub fn is_deferred(&self, name: &str) -> bool {
        self.extra
            .lock()
            .unwrap()
            .get(name)
            .is_some_and(|e| e.kind == ExtraKind::Deferred)
    }

    /// Hidden by registration kind, whatever the preset says: MCP extras,
    /// dynamic packages, and tools registered with [`Self::register_deferred`].
    /// Built-in local tools are hidden per page by the preset's on-demand
    /// list instead — ask [`Self::hidden_on`].
    pub fn is_hidden(&self, name: &str) -> bool {
        self.is_mcp(name) || self.is_deferred(name) || self.is_dynamic(name)
    }

    /// 这一页的模型要经 `search_tool` / `use_tool` 才找得到 `name` 吗。
    ///
    /// MCP、动态包、显式 `register_deferred` 的按登记方式藏；本地工具按当前预设的
    /// 按需名单（预设 YAML 的 `on_demand_tools`，[`AgentPresets::is_on_demand`]）。预设的
    /// `resident_tools` 两类都能拉回工具表。这一页的工具表上没有 `use_tool` 时按需
    /// 名单不生效：只读子代理、`minimal` 拿不到派发口，藏起来就等于拿走。
    pub fn hidden_on(&self, exec: &Context, name: &str) -> bool {
        let presets = exec.get::<AgentPresets>(AGENT_PRESETS);
        self.hidden_with(exec, presets.as_deref(), None, name)
    }

    /// [`Self::hidden_on`] 的本体。`dispatch` 是调用方已经算好的「`use_tool` 在不在
    /// 这一页的工具表上」，整张表一起判断时只算一次。
    fn hidden_with(
        &self,
        exec: &Context,
        presets: Option<&AgentPresets>,
        dispatch: Option<bool>,
        name: &str,
    ) -> bool {
        if presets.is_some_and(|p| p.is_resident(name)) {
            return false;
        }
        if self.is_hidden(name) {
            return true;
        }
        presets.is_some_and(|p| p.is_on_demand(name))
            && dispatch.unwrap_or_else(|| self.dispatch_on_sampler(exec))
    }

    /// `use_tool` 在这一页的工具表上吗。与 [`Self::specs_for_model_on`] 对它的取舍
    /// 一致，但不经那条路——那边要反过来问 [`Self::hidden_on`]。
    fn dispatch_on_sampler(&self, exec: &Context) -> bool {
        let name = crate::tools::mcp::USE_TOOL_NAME;
        if !self.extra.lock().unwrap().contains_key(name) || capability_denies(exec, name) {
            return false;
        }
        match exec.get::<AgentPresets>(AGENT_PRESETS) {
            Some(presets) => self.mcp_meta_visible(exec, name) || presets.allows(name),
            None => true,
        }
    }

    fn bypasses_allowlist(&self, name: &str) -> bool {
        self.is_dynamic(name) || self.is_mcp(name)
    }

    /// 绕过允许名单的那两类（MCP、动态包）也有边界：预设的 `mcp_servers` 名单外的
    /// 服务、`plugins` 名单外的插件，它们的工具在这一页一律当不存在。MCP App 的界面
    /// 工具是动态包，但名字是 MCP 公名，按服务算。
    fn outside_scope(&self, presets: &AgentPresets, name: &str) -> bool {
        let owner = {
            let extra = self.extra.lock().unwrap();
            match extra.get(name) {
                Some(e) if matches!(e.kind, ExtraKind::Mcp | ExtraKind::Dynamic) => e.owner.clone(),
                _ => return false,
            }
        };
        if let Some((server, _)) = crate::tools::mcp::split_mcp_public_name(name) {
            if !presets.allows_mcp_server(server) {
                return true;
            }
        }
        owner.is_some_and(|id| !presets.allows_plugin(&id))
    }

    /// `search_tool` / `use_tool` stay on the sampler like Grok builtins.
    /// Overlay YAML that predates them must not hide the discovery surface.
    /// `minimal` stays workspace-only.
    fn mcp_meta_visible(&self, exec: &Context, name: &str) -> bool {
        if !is_mcp_meta_tool(name) {
            return false;
        }
        match exec.get::<AgentPresets>(AGENT_PRESETS) {
            Some(presets) => presets.current_id() != MINIMAL_PRESET_ID,
            None => true,
        }
    }

    /// 这颗工具在当前预设的工具集之外吗？
    ///
    /// 预设的工具集是**边界**，不是「模型能叫什么」的过滤器，所以 `execute_on` 查
    /// 两次：入站查一次，挡住模型自己越界；`tools/pre-execute` 改道之后再查一次，
    /// 挡住插件替它越界。少了后一次，一颗只读子代理的 `read_file` 就能被任意
    /// handler 改写成 `bash` 跑出去——权限门跟着改写后的名字走，补不上这个洞，
    /// 何况子代理那边常常压根没人应答询问。
    pub(crate) fn outside_allowlist(&self, exec: &Context, name: &str) -> bool {
        // 能力档位排在最前，**不吃 `bypasses_allowlist` 的豁免**：MCP 与动态包
        // 工具绕过预设允许名单是有意的（服务端上线就该能调），但绕不过"这次
        // 委派只准读"——否则一颗只读子代理换颗 MCP 工具就能写盘。
        if capability_denies(exec, name) {
            return true;
        }
        let Some(presets) = exec.get::<AgentPresets>(AGENT_PRESETS) else {
            return false;
        };
        if self.outside_scope(&presets, name) {
            return true;
        }
        !self.bypasses_allowlist(name)
            && !self.mcp_meta_visible(exec, name)
            && !presets.allows(name)
    }

    pub fn specs(&self) -> Vec<ToolSpec> {
        let mut specs = Vec::new();
        if self.workspace {
            specs.extend(workspace::specs());
        }
        let extra = self.extra.lock().unwrap();
        let mut regular: Vec<ToolSpec> = extra
            .values()
            .filter(|e| {
                !matches!(
                    e.kind,
                    ExtraKind::Mcp | ExtraKind::Deferred | ExtraKind::Dynamic
                )
            })
            .map(|e| e.spec.clone())
            .collect();
        regular.sort_by(|a, b| a.name.cmp(&b.name));
        specs.extend(regular);
        // Hidden from the sampler (`specs_for_model`); still registered for
        // `use_tool` dispatch. Occupancy does not count these schemas.
        for entry in extra.values() {
            if matches!(
                entry.kind,
                ExtraKind::Mcp | ExtraKind::Deferred | ExtraKind::Dynamic
            ) {
                specs.push(entry.spec.clone());
            }
        }
        specs
    }

    /// Specs the sampler should see: live `"tools"` minus hidden extras
    /// (MCP + dynamic packages + infrequent local; Grok
    /// `tool_definitions_builtins_only` plus Dock's deferred locals), then the
    /// current agent preset allowlist.
    /// Hidden tools stay registered for `use_tool` dispatch.
    /// Inspect / the TUI catalog still use [`Tools::specs`]. Occupancy
    /// counts [`Self::specs_for_model`] only.
    pub fn specs_for_model(&self) -> Vec<ToolSpec> {
        self.specs_for_model_on(&self.ctx)
    }

    pub fn specs_for_model_on(&self, exec: &Context) -> Vec<ToolSpec> {
        let presets = exec.get::<AgentPresets>(AGENT_PRESETS);
        let dispatch = self.dispatch_on_sampler(exec);
        // 藏着的（MCP、动态包、按需名单里的）不进表，预设的 `resident_tools` 拉回来。
        let hidden = |name: &str| self.hidden_with(exec, presets.as_deref(), Some(dispatch), name);
        let all = self.specs();
        // 模型只需要知道按需工具的名字：列在 `search_tool` 描述末尾，按这一页实际
        // 藏起来、又叫得动的本地工具生成（MCP / 动态包靠搜，不列）。
        let on_demand: Vec<String> = {
            let mut names: Vec<String> = all
                .iter()
                .map(|s| s.name.clone())
                .filter(|n| {
                    !self.is_mcp(n)
                        && !self.is_dynamic(n)
                        && hidden(n)
                        && !capability_denies(exec, n)
                        && presets.as_ref().is_none_or(|p| p.allows(n))
                })
                .collect();
            names.sort();
            names
        };
        let specs: Vec<ToolSpec> = all
            .into_iter()
            .filter(|s| !hidden(&s.name) && !capability_denies(exec, &s.name))
            .map(|mut s| {
                if s.name == crate::tools::mcp::SEARCH_TOOL_NAME {
                    s.description
                        .push_str(&crate::tools::mcp::on_demand_line(&on_demand));
                }
                s
            })
            .collect();
        match presets {
            Some(presets) => {
                let mut out: Vec<ToolSpec> = specs
                    .into_iter()
                    // MCP / 动态包本来就绕过允许名单：常驻了就上表。按需本地工具仍要在名单里。
                    .filter(|s| {
                        !self.outside_scope(&presets, &s.name)
                            && (self.mcp_meta_visible(exec, &s.name)
                                || presets.allows(&s.name)
                                || (self.bypasses_allowlist(&s.name)
                                    && presets.is_resident(&s.name)))
                    })
                    .map(|mut spec| {
                        presets.bind_spawn_schema(&mut spec);
                        spec
                    })
                    .collect();
                // 到处都允许的排前面，会被某个角色过滤掉的排后面。排序键只看整份
                // 名册、与当前预设无关，所以**子代理那张表是主会话那张表的真前缀**：
                // 工具表排在整份 prompt 的最前面，以前从第一个被过滤掉的工具起就
                // 分叉，子代理每次冷启动都要把公共头重付一遍。稳定排序，组内顺序
                // 不变（内置工具仍在最前，其余仍按名字）。
                let universal = presets.universal_tools();
                out.sort_by_key(|s| !universal.allows_everywhere(&s.name));
                out
            }
            None => specs,
        }
    }

    /// 这一页的模型叫得到 `name` 吗：在它的工具表上，或者是藏起来的工具、允许
    /// 名单放行、而且这一页的工具表上有 `use_tool` 能派发过去。
    pub(crate) fn reachable_on(&self, exec: &Context, name: &str) -> bool {
        let sampler = self.specs_for_model_on(exec);
        let on_sampler = |n: &str| sampler.iter().any(|s| s.name == n);
        on_sampler(name)
            || (self.hidden_on(exec, name)
                && self.extra.lock().unwrap().contains_key(name)
                && !self.outside_allowlist(exec, name)
                && on_sampler(crate::tools::mcp::USE_TOOL_NAME))
    }

    pub async fn execute(&self, call: ToolCall) -> ToolResult {
        self.execute_on(&self.ctx, call).await
    }

    pub async fn execute_on(&self, exec: &Context, call: ToolCall) -> ToolResult {
        if self.outside_allowlist(exec, &call.name) {
            let arguments = call.arguments.clone();
            return finish(
                exec,
                &arguments,
                ToolResult {
                    call_id: call.id,
                    name: call.name,
                    content: blocked_tool_message().into(),
                    is_error: true,
                    ..Default::default()
                },
            );
        }
        // 改写 / 改道 / 拒绝的位点。**夹在允许名单的两次检查中间**：入站那次挡模型
        // 越界，改道之后那次挡插件替它越界（见 `outside_allowlist`）。**在
        // 权限门之前**：改道必须换一套门——`bash` 改成 `read_file` 之后就该走
        // read-only 路径、不弹权限；在门之后改，它已经按 `bash` 弹过一次询问了，
        // 那毫无意义。
        let identity = exec
            .get::<crate::session::log::Sessions>(SESSIONS)
            .map(|s| s.identity().to_string())
            .unwrap_or_else(|| dock_base::types::ROOT_IDENTITY.to_string());
        // 监听器拿不到调用方 ctx：在 `exec` 的 scope 里跑，按页判断的（插件绑定、hooks
        // 开关、hook 的项目目录）认的才是发起调用的那一页，不在一轮里调也一样。
        let pre = {
            let seed = PreExecute::new(&call.name, &call.arguments, identity);
            let fallback = seed.clone();
            with_exec_ctx(exec, || {
                CALL_ID.sync_scope(call.id.clone(), || {
                    exec.waterfall(TOOLS_PRE_EXECUTE, seed, move || fallback)
                })
            })
        };
        // `ToolResult.name` 一律报**实际（将要）跑的那颗**，改道后就是新名字。回喂
        // 模型的 tool 消息只带 `tool_call_id`（见 `llm/http`），名字是给 UI 和日志
        // 看的——那里要看见的正是「真跑的是什么」。
        // 之后每个出口都按「实际要跑的」参数交给 `tools/execute`（改道 / 改参之后的）。
        let hook_args = pre.arguments().to_string();
        if let Some(reason) = pre.denial() {
            return finish(
                exec,
                &hook_args,
                ToolResult {
                    call_id: call.id,
                    name: pre.name().to_string(),
                    content: reason.to_string(),
                    is_error: true,
                    ..Default::default()
                },
            );
        }
        if pre.redirected() && self.outside_allowlist(exec, pre.name()) {
            return finish(
                exec,
                &hook_args,
                ToolResult {
                    call_id: call.id,
                    name: pre.name().to_string(),
                    content: blocked_tool_message().into(),
                    is_error: true,
                    ..Default::default()
                },
            );
        }
        // 拦截插件自己出错了，没说行不行：会改东西的调用当作「要问」，只读的照常放行
        // （不然一个只判断 `args.command` 的插件会让每次读文件都弹框）。
        let broken = pre
            .broken_guard()
            .filter(|_| self.asks_first(exec, pre.name(), pre.arguments()))
            .map(|reason| format!("拦截插件出错，没法判断这次调用：{reason}"));
        // 插件要人点头（`tools/pre-execute` 返回 ask）：自动批准、「始终允许」都不算数，
        // 和只读场景里的 bash 一样走严格确认。问过了就不再走下面的普通权限门——同一次
        // 调用不问两遍；没有权限服务（没人能点头）就当拒绝。
        let asked = pre
            .ask_reason()
            .map(|reason| format!("插件要求确认：{reason}"));
        let plugin_cleared = match asked.or(broken) {
            None => false,
            Some(reason) => {
                let decision = match exec.get::<Permissions>(PERMISSIONS) {
                    Some(perms) => {
                        // 插件要求确认就一定问：工具说这次不用过门也一样，键退回工具名。
                        let (key, summary) = self
                            .permission_for(exec, pre.name(), pre.arguments())
                            .unwrap_or_else(|| {
                                permission_request(exec, pre.name(), pre.arguments())
                            });
                        let summary = format!("{reason}\n{summary}");
                        perms.decide_strict(&key, &summary, subagent_of(exec)).await
                    }
                    None => Decision::Denied,
                };
                let refused = match decision {
                    Decision::Allowed => None,
                    Decision::Denied => Some(format!(
                        "{}（{reason}）",
                        dock_base::types::PERMISSION_DENIED_TOOL_RESULT
                    )),
                    Decision::TimedOut(waited) => Some(approval_timed_out(exec, &call.id, waited)),
                };
                if let Some(content) = refused {
                    return finish(
                        exec,
                        &hook_args,
                        ToolResult {
                            call_id: call.id,
                            name: pre.name().to_string(),
                            content,
                            is_error: true,
                            ..Default::default()
                        },
                    );
                }
                true
            }
        };
        // `call_id` 不动：模型按它配对 tool_call 与结果，改了这一轮就对不上。
        let call = ToolCall {
            id: call.id,
            name: pre.name().to_string(),
            arguments: pre.arguments().to_string(),
        };

        // 这一页开了沙箱时它对这次调用的意见（见 `host::sandbox`）。判成「沙箱里跑」的，
        // 下面的只读关卡、权限门都不再拦，执行时经 `with_access` 交给工具体，
        // 工具体一定在沙箱里跑它。
        let sandbox_gate = if self.workspace {
            crate::host::sandbox::gate(exec, &call.name, &call.arguments)
        } else {
            SandboxGate::Default
        };
        let sandbox_access = match sandbox_gate {
            SandboxGate::Sandboxed(access) => Some(access),
            _ => None,
        };

        if self.workspace {
            // 只读场景里的 bash 自己把关（见 `tools::read_only`）：只读命令直接跑，别的
            // 一律问用户、自动批准也不算。过了这一关就不再走下面的普通权限门。
            // 沙箱判「沙箱里跑」时（只读场景的命令改在只读沙箱里跑），不用这道关。
            let bash_cleared = if sandbox_access.is_some() {
                true
            } else if call.name == "bash" && crate::tools::read_only::in_read_only_scene(exec) {
                let command = crate::tools::read_only::bash_command(&call.arguments);
                let decision = if plugin_cleared
                    || dock_base::read_only_shell::is_read_only_command(&command)
                {
                    Decision::Allowed
                } else {
                    match exec.get::<Permissions>(PERMISSIONS) {
                        Some(perms) => {
                            let summary = permission_summary(&call.name, &call.arguments);
                            perms
                                .decide_strict(&call.name, &summary, subagent_of(exec))
                                .await
                        }
                        None => Decision::Denied,
                    }
                };
                let refused = match decision {
                    Decision::Allowed => None,
                    Decision::Denied => Some(crate::tools::read_only::DENIED.to_string()),
                    Decision::TimedOut(waited) => Some(approval_timed_out(exec, &call.id, waited)),
                };
                if let Some(content) = refused {
                    return finish(
                        exec,
                        &hook_args,
                        ToolResult {
                            call_id: call.id,
                            name: call.name,
                            content,
                            is_error: true,
                            ..Default::default()
                        },
                    );
                }
                true
            } else {
                false
            };
            let own = self.permission_for(exec, &call.name, &call.arguments);
            let needs_permission = self.asks_first(exec, &call.name, &call.arguments)
                || sandbox_gate == SandboxGate::Ask;
            if needs_permission
                && !bash_cleared
                && !plugin_cleared
                && sandbox_gate != SandboxGate::SkipPrompt
            {
                if let Some(perms) = exec.get::<Permissions>(PERMISSIONS) {
                    let (key, summary) = own
                        .unwrap_or_else(|| permission_request(exec, &call.name, &call.arguments));
                    let refused = match gate(exec, &perms, &call, &key, &summary).await {
                        Decision::Allowed => None,
                        Decision::Denied => {
                            Some(dock_base::types::PERMISSION_DENIED_TOOL_RESULT.to_string())
                        }
                        Decision::TimedOut(waited) => {
                            Some(approval_timed_out(exec, &call.id, waited))
                        }
                    };
                    if let Some(content) = refused {
                        return finish(
                            exec,
                            &hook_args,
                            ToolResult {
                                call_id: call.id,
                                name: call.name,
                                content,
                                is_error: true,
                                ..Default::default()
                            },
                        );
                    }
                }
            }
        }

        let alive = Arc::new(());
        with_exec_ctx(exec, || {
            CALL_ID.sync_scope(call.id.clone(), || {
                exec.emit(
                    TOOLS_START,
                    ToolStart {
                        call_id: call.id.clone(),
                        name: call.name.clone(),
                        arguments: call.arguments.clone(),
                        alive: Arc::downgrade(&alive),
                    },
                )
            })
        });
        let body = self
            .extra
            .lock()
            .unwrap()
            .get(&call.name)
            .map(|e| e.body.clone());
        // Keep `EXEC_CTX` alive across `tools/execute`. That waterfall has no
        // identity of its own, and every tab's listener still runs.
        if let Some(body) = body {
            let exec = exec.clone();
            let id = call.id.clone();
            return EXEC_CTX
                .scope(
                    exec.clone(),
                    CALL_ID.scope(
                        id,
                        crate::host::sandbox::with_access(sandbox_access, async move {
                            let result = body(call).await;
                            finish(&exec, &hook_args, result)
                        }),
                    ),
                )
                .await;
        }
        let result = if looks_like_mcp_name(&call.name) {
            ToolResult {
                call_id: call.id,
                name: call.name,
                content: "MCP 工具未启用或已关闭".into(),
                is_error: true,
                ..Default::default()
            }
        } else {
            crate::host::sandbox::with_access(sandbox_access, self.dispatch_local(exec, call)).await
        };
        finish(exec, &hook_args, result)
    }

    async fn dispatch_local(&self, exec: &Context, call: ToolCall) -> ToolResult {
        if self.workspace && workspace::handles(&call.name) {
            let jobs = exec.get::<crate::tools::jobs::Jobs>(JOBS);
            let id = call.id.clone();
            // 挂上调用页：后台任务记下是哪一页起的（跑完通知送回那一页），相对路径和
            // bash 的起始目录按那一页的 cwd 算。循环里本来就挂着同一个 ctx；不在循环里
            // 直接 `execute_on`（插件经 host 调、测试）时，不挂这一层就退回进程级的默认。
            return EXEC_CTX
                .scope(
                    exec.clone(),
                    CALL_ID.scope(
                        id,
                        workspace::execute_with(
                            call,
                            || {
                                exec.get::<TurnControl>(TURN)
                                    .is_some_and(|t| t.is_cancelled())
                            },
                            || {
                                exec.get::<TurnControl>(TURN)
                                    .is_some_and(|t| t.yield_requested())
                            },
                            jobs.as_deref(),
                        ),
                    ),
                )
                .await;
        }
        ToolResult {
            call_id: call.id,
            name: call.name,
            content: call.arguments,
            ..Default::default()
        }
    }
}

/// 所有结果的出口。工具没表态失败时按 [`tool_output_looks_failed`] 补一次（唯一
/// 的兜底点，客户端不再各自猜）；放在 `tools/execute` 之前，插件看得到这个标记。
///
/// `tools/execute` 的载荷是 [`ToolResult`]（wire 类型，不带参数）。这次调用的参数
/// 经 [`call_arguments`] 交给同步跑的监听器——插件要判断「刚跑完的是哪条命令」
/// 就靠它，不必在 `tools/pre-execute` 里自己记一份再按名字对。
fn finish(ctx: &Context, arguments: &str, mut result: ToolResult) -> ToolResult {
    if !result.is_error {
        result.is_error = dock_base::types::tool_output_looks_failed(&result.content);
    }
    // 和 `tools/pre-execute` 一样在发起调用那一页的 scope 里跑：监听器拿不到调用方 ctx，
    // 不在一轮里调（直接 `Tools::execute`）时也要认得出是哪一页。
    with_exec_ctx(ctx, || {
        CALL_ARGUMENTS.sync_scope(arguments.to_string(), || {
            ctx.waterfall(TOOLS_EXECUTE, result.clone(), move || result)
        })
    })
}

/// 正在跑 `tools/execute` 的这次调用的参数（JSON 文本）；不在那条链里是 `None`。
pub(crate) fn call_arguments() -> Option<String> {
    CALL_ARGUMENTS.try_with(|a| a.clone()).ok()
}

/// Human-readable permission prompt body.
///
/// Default path truncates raw args to 120 chars (loses CUA target / role+label).
/// MCP tools — especially `mcp_cua-driver__*` — get a structured summary that
/// highlights action + role/label and hides long tokens.
/// 调用方是子代理时它的 agent id（子代理的会话身份就是它的 id），主会话（第 1 页、分页）是 `None`。
fn subagent_of(exec: &Context) -> Option<String> {
    exec.get::<crate::session::log::Sessions>(SESSIONS)
        .filter(|s| !s.is_main())
        .map(|s| s.identity().to_string())
}

/// 普通权限门：按这次调用实际的档位走。智能授权档先过规则和判断模型（「始终允许 /
/// 始终拒绝」过的照旧直接算数，只是无人值守的一轮里硬清单不吃「始终允许」），放行了
/// 不弹框、把判断模型的理由挂到工具卡上；要问人时在审批框末尾写明为什么问。
async fn gate(
    exec: &Context,
    perms: &Permissions,
    call: &ToolCall,
    key: &str,
    summary: &str,
) -> Decision {
    let agent = subagent_of(exec);
    let mode = perms.effective_mode(agent.as_deref());
    if mode == PermissionMode::Allow || perms.is_never(key) {
        return perms.decide(key, summary, agent).await;
    }
    if perms.is_always(key) {
        // 点过「始终允许」：交互时照算。无人值守的一轮（定时任务）里硬清单不吃它——
        // 用户当时是看着点的，没人看着时 sudo、rm -rf 这几样还是要人点头（等不到就按
        // 超时拒绝）；别的照旧直接跑，不去问判断模型。
        if perms.run_approval().is_some() {
            if let approval::Rule::Hard(why) =
                approval::classify_on(exec, &call.name, key, &call.arguments)
            {
                let summary = format!("{summary}\n智能授权：高风险（{why}），没人看着时需要你确认");
                return perms.decide_strict(key, &summary, agent).await;
            }
        }
        return Decision::Allowed;
    }
    if mode != PermissionMode::Smart {
        return perms.decide(key, summary, agent).await;
    }
    match approval::smart_verdict(exec, &call.name, key, &call.arguments).await {
        approval::Smart::Allow { note } => {
            if let Some(reason) = note {
                note_approval(exec, &call.id, ApprovalBy::Judge, &reason);
            }
            Decision::Allowed
        }
        approval::Smart::Ask(why) => {
            let summary = format!("{summary}\n智能授权：{why}，需要你确认");
            perms.decide(key, &summary, agent).await
        }
    }
}

/// 智能授权替用户做的决定挂到这次调用上（只给人看，跟着会话落盘）。
fn note_approval(exec: &Context, call_id: &str, by: ApprovalBy, reason: &str) {
    if let Some(sessions) = exec.get::<Sessions>(SESSIONS) {
        sessions.append(dock_base::types::approval_notice(call_id, by, reason));
    }
}

/// 无人值守的一轮里等审批超时：挂说明、记进那个定时任务的运行记录，回给模型的结果。
fn approval_timed_out(exec: &Context, call_id: &str, waited: std::time::Duration) -> String {
    let minutes = waited.as_secs().div_ceil(60).max(1);
    note_approval(
        exec,
        call_id,
        ApprovalBy::Timeout,
        &format!("等了 {minutes} 分钟没人批准，这次没执行"),
    );
    let run = exec
        .get::<Permissions>(PERMISSIONS)
        .and_then(|p| p.run_approval());
    if let (Some(run), Some(cron)) = (run, exec.get::<Cron>(CRON)) {
        let session = crate::session::page::page_sessions(exec)
            .map(|s| s.live_session_id())
            .filter(|id| !id.is_empty());
        cron.note_approval_timeout(&run.task_id, session.as_deref());
    }
    dock_base::types::approval_timed_out_tool_result(waited)
}

/// 权限请求的键（「始终允许 / 始终拒绝」按它记）和给用户看的摘要。大多数工具
/// 按工具名记；`cordis_plugin` 按插件记——迭代同一个插件不用每次点，换一个插件
/// 还会再问，摘要里列着它挂的钩子和声明的 HTTP host。
fn permission_request(exec: &Context, name: &str, arguments: &str) -> (String, String) {
    if name == crate::tools::tool_cordis::PLUGIN {
        return crate::tools::tool_cordis::permission_request(exec, arguments);
    }
    if name == "scheduler_create" {
        if let Some(asked) =
            scheduler_watch_request(arguments).or_else(|| scheduler_files_request(exec, arguments))
        {
            return asked;
        }
    }
    (name.to_string(), permission_summary(name, arguments))
}

/// 带条件命令（`watch`）的 `scheduler_create`：等于以后无人看着时反复跑这条 shell，
/// 所以单独一个权限键，摘要首行是完整命令（同 bash）。对 `scheduler_create` 的「始终允许」
/// 不覆盖它——不然点过一次「允许建定时任务」，模型就能借它绕开 bash 的门跑任意命令。
fn scheduler_watch_request(arguments: &str) -> Option<(String, String)> {
    let v: serde_json::Value = serde_json::from_str(arguments).ok()?;
    let command = v.get("watch")?.as_str()?.trim();
    if command.is_empty() {
        return None;
    }
    let every = v
        .get("watch_every")
        .and_then(|e| e.as_str())
        .unwrap_or("5m");
    let mut summary = format!(
        "$ {}\n定时任务：每 {every} 在这个项目里跑一次这条命令，满足条件就发提问",
        command.replace('\n', " ")
    );
    push_prompt(&mut summary, &v);
    summary.push_str("\n选「始终允许」= 以后建任何条件命令任务都不再问（不只这一条命令）");
    Some(("scheduler_create:watch".to_string(), summary))
}

/// 监听项目目录外的文件变化（`files`）：改动的路径会写进发给模型的提问，所以和
/// 条件命令一样单独一个权限键，摘要列出项目外的路径。都在项目里的照常按工具名问。
/// 太宽的根（`/`、家目录）这里照样问，点了允许工具也会拒（`Cron::create` 里挡）。
fn scheduler_files_request(exec: &Context, arguments: &str) -> Option<(String, String)> {
    let v: serde_json::Value = serde_json::from_str(arguments).ok()?;
    let paths: Vec<String> = v
        .get("files")?
        .as_array()?
        .iter()
        .filter_map(|p| p.as_str())
        .map(|p| p.trim().to_string())
        .filter(|p| !p.is_empty())
        .collect();
    let cwd = crate::session::cwd::session_cwd(exec);
    let outside = crate::tools::cron::outside_project(&paths, &cwd);
    if outside.is_empty() {
        return None;
    }
    let mut summary = format!(
        "监听项目外的文件：{}\n定时任务：这些文件有改动就发提问（改了哪些会写进提问）",
        outside.join("、")
    );
    push_prompt(&mut summary, &v);
    summary.push_str("\n选「始终允许」= 以后监听项目外的任何文件都不再问");
    Some(("scheduler_create:files".to_string(), summary))
}

fn push_prompt(summary: &mut String, v: &serde_json::Value) {
    if let Some(prompt) = v.get("prompt").and_then(|p| p.as_str()) {
        summary.push_str(&format!(
            "：{}",
            prompt.split_whitespace().collect::<Vec<_>>().join(" ")
        ));
    }
}

fn permission_summary(name: &str, arguments: &str) -> String {
    if looks_like_mcp_name(name) {
        return format!("{name} {}", summarize_mcp_args(name, arguments));
    }
    if let Some(summary) = command_summary(arguments) {
        return summary;
    }
    format!("{name} {}", arguments.chars().take(120).collect::<String>())
}

/// 跑命令的工具（`bash`、`monitor`）：首行 `$ 完整命令`，有 `description` 再起一行。
///
/// 命令必须完整、排第一：放行的是命令本身，描述是模型自己写的，不能拿它替代命令。
/// 原先是原始 JSON 截 120 字，长命令后半截（往往是要紧的部分）看不到。
/// 弹窗按「首行是命令、后面是说明」排版（TUI permission_view、GUI Pending）。
fn command_summary(arguments: &str) -> Option<String> {
    let v: serde_json::Value = serde_json::from_str(arguments).ok()?;
    let command = v.get("command")?.as_str()?.trim();
    if command.is_empty() {
        return None;
    }
    let mut out = format!("$ {}", command.replace('\n', " "));
    if let Some(desc) = v
        .get("description")
        .and_then(|d| d.as_str())
        .map(|d| d.split_whitespace().collect::<Vec<_>>().join(" "))
        .filter(|d| !d.is_empty())
    {
        out.push('\n');
        out.push_str(&desc);
    }
    // 模型要它出沙箱跑：批准的是「不受沙箱约束地跑这条」，弹窗里要说清楚。
    if crate::host::sandbox::escapes(&v) {
        out.push_str("\n（不进沙箱运行）");
    }
    Some(out)
}

fn summarize_mcp_args(name: &str, arguments: &str) -> String {
    let Ok(v) = serde_json::from_str::<serde_json::Value>(arguments) else {
        return redact_long_tokens(arguments).chars().take(120).collect();
    };
    let obj = v.as_object();
    let mut parts: Vec<String> = Vec::new();
    let cua = name.starts_with("mcp_cua-driver__");

    let action = obj
        .and_then(|o| {
            o.get("action")
                .or_else(|| o.get("type"))
                .or_else(|| o.get("method"))
                .and_then(|x| x.as_str())
        })
        .map(str::to_string)
        .or_else(|| name.rsplit("__").next().map(str::to_string));
    if let Some(action) = action {
        parts.push(action);
    }

    if let Some(obj) = obj {
        for key in [
            "role", "label", "name", "title", "app", "window", "text", "value",
        ] {
            if let Some(val) = obj
                .get(key)
                .and_then(|x| x.as_str())
                .filter(|s| !s.is_empty())
            {
                let short = if val.chars().count() > 40 {
                    format!("{}…", val.chars().take(40).collect::<String>())
                } else {
                    val.to_string()
                };
                parts.push(format!("{key}={short}"));
            }
        }
        // 要发出去的本机文件（browser_file_upload）：弹窗里得看得到是哪些。`paths` 是数组，
        // 单文件也可以写 `path`（字符串）。
        let files: Vec<&str> = match obj.get("paths").and_then(|x| x.as_array()) {
            Some(paths) => paths.iter().filter_map(|p| p.as_str()).collect(),
            None => obj
                .get("path")
                .and_then(|x| x.as_str())
                .into_iter()
                .collect(),
        };
        if !files.is_empty() {
            let shown: Vec<&str> = files.iter().take(3).copied().collect();
            let more = files.len().saturating_sub(shown.len());
            let tail = if more > 0 {
                format!(" 等 {} 个", files.len())
            } else {
                String::new()
            };
            parts.push(format!("paths={}{tail}", shown.join(", ")));
        }
        if cua {
            if let Some(tok) = obj.get("element_token").and_then(|x| x.as_str()) {
                let head: String = tok.chars().take(12).collect();
                parts.push(format!("element_token={head}…"));
            }
            if let (Some(x), Some(y)) = (
                obj.get("x").and_then(|v| v.as_i64()),
                obj.get("y").and_then(|v| v.as_i64()),
            ) {
                parts.push(format!("@({x},{y})"));
            }
        }
    }

    if parts.is_empty() {
        return redact_long_tokens(arguments).chars().take(120).collect();
    }
    parts.join(" ")
}

fn redact_long_tokens(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '"' {
            out.push(c);
            continue;
        }
        out.push(c);
        let mut lit = String::new();
        while let Some(&n) = chars.peek() {
            chars.next();
            lit.push(n);
            if n == '"' {
                break;
            }
            if n == '\\' {
                if let Some(&esc) = chars.peek() {
                    chars.next();
                    lit.push(esc);
                }
            }
        }
        let inner = lit.trim_end_matches('"');
        if inner.len() > 48
            && inner
                .chars()
                .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | ':' | '.'))
        {
            let head: String = inner.chars().take(12).collect();
            out.push_str(&head);
            out.push('…');
            out.push('"');
        } else {
            out.push_str(&lit);
        }
    }
    out
}

fn looks_like_mcp_name(name: &str) -> bool {
    name.starts_with("mcp_") && name.contains("__")
}

fn is_mcp_meta_tool(name: &str) -> bool {
    name == "search_tool" || name == "use_tool"
}

/// Own registrations on the calling fiber (DSH register-dispose).
pub fn own_registered(ctx: &Context, disposers: Vec<Disposable>) -> cordis::Result<()> {
    ctx.effect("tools.register", |scope| {
        for d in disposers {
            scope.own(d);
        }
        Ok(())
    })?;
    Ok(())
}

pub fn tool_result(call: ToolCall, content: impl Into<String>) -> ToolResult {
    ToolResult {
        call_id: call.id,
        name: call.name,
        content: content.into(),
        ..Default::default()
    }
}

pub fn tools() -> Plugin {
    plugin("tools", Inject::new(), |ctx, _: &()| {
        Ok(Some(ctx.provide(TOOLS, Tools::echo(ctx.clone()))?))
    })
}

pub fn workspace_tools() -> Plugin {
    plugin("tools", Inject::new(), |ctx, _: &()| {
        Ok(Some(ctx.provide(TOOLS, Tools::workspace(ctx.clone()))?))
    })
}

#[cfg(test)]
mod tests {
    /// 带条件命令的 `scheduler_create` 单独一个权限键、摘要首行是命令：对
    /// `scheduler_create` 点过「始终允许」也挡得住它（它等于以后反复跑这条 shell）。
    #[test]
    fn a_scheduler_watch_asks_under_its_own_key_with_the_command_first() {
        let exec = cordis::Context::new();
        let (key, summary) = permission_request(
            &exec,
            "scheduler_create",
            r#"{"watch":"gh pr checks 12","watch_every":"2m","prompt":"CI 挂了就看看"}"#,
        );
        assert_eq!(key, "scheduler_create:watch");
        assert!(summary.starts_with("$ gh pr checks 12\n"), "{summary}");
        assert!(summary.contains("每 2m"), "{summary}");
        assert!(
            summary.contains("「始终允许」= 以后建任何条件命令任务都不再问"),
            "点一次始终允许放行的是以后所有条件命令，要写明：{summary}"
        );
        let (plain, _) = permission_request(
            &exec,
            "scheduler_create",
            r#"{"interval":"5m","prompt":"x"}"#,
        );
        assert_eq!(plain, "scheduler_create");
    }

    /// 文件变化监听到项目外（`~/notes`、绝对路径）也单独一个权限键：改了哪些文件会写进
    /// 发给模型的提问，对 `scheduler_create` 的「始终允许」不该顺带放行（#310 审阅）。
    /// 都在项目里的照常按工具名问。
    #[test]
    fn a_scheduler_files_watch_outside_the_project_asks_under_its_own_key() {
        let exec = cordis::Context::new();
        let (key, summary) = permission_request(
            &exec,
            "scheduler_create",
            r#"{"files":["docs","~/notes"],"prompt":"整理笔记"}"#,
        );
        assert_eq!(key, "scheduler_create:files");
        assert!(
            summary.starts_with("监听项目外的文件：~/notes\n"),
            "只列项目外的：{summary}"
        );
        assert!(summary.contains("整理笔记"), "{summary}");
        assert!(summary.contains("始终允许"), "{summary}");
        let (inside, _) = permission_request(
            &exec,
            "scheduler_create",
            r#"{"files":["docs/**/*.md","./src"],"prompt":"x"}"#,
        );
        assert_eq!(inside, "scheduler_create");
    }

    use super::*;

    fn stub_body() -> ToolBody {
        Arc::new(|call| Box::pin(async move { tool_result(call, "ok") }))
    }

    /// 上传本机文件要过权限门，弹窗得写清传哪些文件——以前只剩工具名，`paths` 是数组被跳过了；
    /// 单文件写法 `path`（字符串）也一样（#218 审阅）。多于三个时写「等 N 个」。
    #[test]
    fn upload_permission_summary_lists_the_files() {
        let summary = permission_summary(
            "mcp_browser__browser_file_upload",
            r#"{"ref":"@e3","paths":["/Users/me/Documents/合同.pdf","/tmp/a.png"]}"#,
        );
        assert!(summary.contains("合同.pdf"), "{summary}");
        assert!(summary.contains("/tmp/a.png"), "{summary}");

        let single = permission_summary(
            "mcp_browser__browser_file_upload",
            r#"{"ref":"@e3","path":"/Users/me/.ssh/id_rsa"}"#,
        );
        assert!(single.contains("/Users/me/.ssh/id_rsa"), "{single}");

        let many = permission_summary(
            "mcp_browser__browser_file_upload",
            r#"{"ref":"@e3","paths":["/a","/b","/c","/d","/e"]}"#,
        );
        assert!(many.contains("等 5 个"), "{many}");
        assert!(!many.contains("/d"), "{many}");
    }

    /// 命令工具：首行完整命令（原先是原始 JSON 截 120 字，长命令尾巴看不到），
    /// 描述单起一行；没描述就只有命令。
    #[test]
    fn command_permission_summary_shows_full_command_then_description() {
        let long = format!(
            "cd dock-gui && find src -type f {} | wc -l",
            "! -path '*/x/*' ".repeat(12)
        );
        let args = serde_json::json!({
            "command": long,
            "description": "Count source files\n excluding build output",
        })
        .to_string();
        let summary = permission_summary("bash", &args);
        assert_eq!(
            summary,
            format!("$ {long}\nCount source files excluding build output")
        );
        assert!(
            summary.lines().next().unwrap().ends_with("| wc -l"),
            "{summary}"
        );

        let bare = permission_summary("monitor", r#"{"command":"tail -f a.log"}"#);
        assert_eq!(bare, "$ tail -f a.log");

        // 不是命令工具的照旧。
        let other = permission_summary("write_file", r#"{"file_path":"a.txt"}"#);
        assert!(other.starts_with("write_file {"), "{other}");
    }

    fn spec(name: &str) -> ToolSpec {
        ToolSpec {
            name: name.into(),
            description: name.into(),
            parameters_json: r#"{"type":"object"}"#.into(),
        }
    }

    /// 工具自带权限键（`register_with_permission`）：按它说的键问、按它的摘要显示；没带的
    /// 照旧按工具名。工具注销后它的权限键也跟着没了（`project_task` 搬去 orchestrator 后靠这个
    /// 按项目分键，见 dock-orchestrator 的 `the_permission_key_is_per_project`）。
    #[tokio::test]
    async fn a_tool_can_name_its_own_permission_key() {
        let ctx = Context::new();
        let tools = Tools::echo(ctx.clone());
        let d = tools
            .register_with_permission(
                spec("probe"),
                stub_body(),
                Arc::new(|_exec: &Context, args: &str| {
                    (args != "list").then(|| (format!("probe:{args}"), "摘要".to_string()))
                }),
            )
            .unwrap();
        assert_eq!(
            tools.permission_for(&ctx, "probe", "a"),
            Some(("probe:a".to_string(), "摘要".to_string()))
        );
        // 工具说这次只读：不过门。
        assert_eq!(tools.permission_for(&ctx, "probe", "list"), None);
        assert_eq!(
            tools.permission_for(&ctx, "other", "{}").unwrap().0,
            "other"
        );
        d.dispose_sync();
        assert_eq!(tools.permission_for(&ctx, "probe", "a").unwrap().0, "probe");
    }

    fn names(tools: &Tools) -> Vec<String> {
        tools.specs().into_iter().map(|s| s.name).collect()
    }

    /// 子代理那张工具表必须是主会话那张的**真前缀**。
    ///
    /// tools 排在整份 prompt 的最前面。角色白名单过滤掉的项要是散落在数组中间，
    /// 序列化出来的 tools 就从第一个缺口处分叉，后面整段（system + 全部消息）都得
    /// 重算——这正是每个子代理第一次调用都要整份满价的原因。排序键只看整份名册，
    /// 与当前预设无关，父子两边才算得出同一个分组。
    #[test]
    fn a_subagent_tool_table_is_a_prefix_of_the_main_one() {
        let ctx = Context::new();
        let tools = Tools::echo(ctx.clone());
        // 名字刻意交错：按名字排序时，共用的与专属的会插花。
        for name in ["alpha", "bravo", "mike", "november", "zulu"] {
            tools.register(spec(name), stub_body()).unwrap();
        }
        let shared = ["alpha", "mike", "zulu"];

        let mut mode = crate::agent::presets::AgentPreset::new("code");
        mode.tools = Some(
            ["alpha", "bravo", "mike", "november", "zulu"]
                .iter()
                .map(|s| s.to_string())
                .collect(),
        );
        mode.agents.insert(
            "explore".into(),
            crate::agent::presets::SubagentDef {
                tools: Some(shared.iter().map(|s| s.to_string()).collect()),
                ..Default::default()
            },
        );
        let parent_presets = AgentPresets::overlay(mode.clone());
        let _p = ctx.provide(AGENT_PRESETS, parent_presets.clone()).unwrap();

        let child_ctx = ctx.isolate("agentPresets");
        let _c = child_ctx
            .provide(
                AGENT_PRESETS,
                AgentPresets::overlay_with_order(
                    mode.agents["explore"].to_preset("explore"),
                    parent_presets.universal_tools(),
                ),
            )
            .unwrap();

        let names = |exec: &Context| -> Vec<String> {
            tools
                .specs_for_model_on(exec)
                .into_iter()
                .map(|s| s.name)
                .collect()
        };
        let main = names(&ctx);
        let child = names(&child_ctx);
        let common = main.iter().zip(&child).take_while(|(a, b)| a == b).count();

        assert_eq!(child, shared, "子代理看得见的还是那三个，没有多也没有少");
        assert_eq!(
            common,
            child.len(),
            "子代理的表必须整个是主会话的前缀：main={main:?} child={child:?}"
        );
        assert_eq!(&main[..3], &shared[..], "共用的排在最前：{main:?}");

        // 没有这条排序时是什么样：按名字排，第二项就分叉了。
        let mut by_name = main.clone();
        by_name.sort();
        let old_common = by_name
            .iter()
            .zip(&child)
            .take_while(|(a, b)| a == b)
            .count();
        assert_eq!(old_common, 1, "旧顺序下公共前缀只有一项：{by_name:?}");
    }

    #[test]
    fn mcp_tools_append_without_reordering_regular() {
        let ctx = Context::new();
        let tools = Tools::echo(ctx);
        tools.register(spec("zeta"), stub_body()).unwrap();
        tools.register(spec("alpha"), stub_body()).unwrap();
        let before = names(&tools);
        assert_eq!(before, ["alpha", "zeta"]);

        let first = tools.register_mcp(spec("mcp_s__t"), stub_body()).unwrap();
        let with_one = names(&tools);
        assert_eq!(&with_one[..before.len()], before.as_slice());
        assert_eq!(with_one.last().map(String::as_str), Some("mcp_s__t"));

        let second = tools.register_mcp(spec("mcp_s__u"), stub_body()).unwrap();
        let with_two = names(&tools);
        assert_eq!(&with_two[..with_one.len()], with_one.as_slice());
        assert_eq!(with_two.last().map(String::as_str), Some("mcp_s__u"));

        let patched = tools
            .patch_mcp(
                ToolSpec {
                    name: "mcp_s__t".into(),
                    description: "patched".into(),
                    parameters_json: r#"{"type":"object"}"#.into(),
                },
                stub_body(),
            )
            .unwrap();
        drop(first);
        let after_patch = names(&tools);
        assert_eq!(after_patch, with_two);
        assert_eq!(
            tools
                .specs()
                .into_iter()
                .find(|s| s.name == "mcp_s__t")
                .unwrap()
                .description,
            "patched"
        );

        patched.dispose_sync();
        let after_remove = names(&tools);
        assert_eq!(after_remove, ["alpha", "zeta", "mcp_s__u"]);
        second.dispose_sync();
        assert_eq!(names(&tools), before);
    }

    #[test]
    fn specs_for_model_omits_hidden_extras() {
        let ctx = Context::new();
        let tools = Tools::echo(ctx);
        tools.register(spec("alpha"), stub_body()).unwrap();
        let _mcp = tools.register_mcp(spec("mcp_s__t"), stub_body()).unwrap();
        let _def = tools
            .register_deferred(spec("scheduler_create"), stub_body())
            .unwrap();
        let model: Vec<String> = tools
            .specs_for_model()
            .into_iter()
            .map(|s| s.name)
            .collect();
        assert_eq!(model, ["alpha"]);
        assert!(tools.specs().iter().any(|s| s.name == "mcp_s__t"));
        assert!(tools.specs().iter().any(|s| s.name == "scheduler_create"));
        assert!(tools.is_hidden("scheduler_create"));
        assert!(tools.is_deferred("scheduler_create"));
    }

    /// 预设的 `resident_tools`：MCP 命中就上表（它本来就绕过允许名单）；按需本地工具
    /// 还得在允许名单里；没命中的照旧藏着；能力档位照样挡。
    #[test]
    fn resident_tools_surface_hidden_specs() {
        let ctx = Context::new();
        let tools = Tools::echo(ctx.clone());
        tools.register(spec("alpha"), stub_body()).unwrap();
        let _a = tools
            .register_mcp(spec("mcp_browser__browser_open"), stub_body())
            .unwrap();
        let _b = tools
            .register_mcp(spec("mcp_browser__browser_click"), stub_body())
            .unwrap();
        let _c = tools
            .register_mcp(spec("mcp_other__x"), stub_body())
            .unwrap();
        let _d = tools
            .register_deferred(spec("scheduler_create"), stub_body())
            .unwrap();
        let _e = tools.register_deferred(spec("lsp"), stub_body()).unwrap();

        let mut preset = crate::agent::presets::AgentPreset::new("t");
        preset.tools = Some(vec!["alpha".into(), "lsp".into()]);
        preset.resident_tools = vec![
            "mcp_browser__*".into(),
            "lsp".into(),
            "scheduler_create".into(),
        ];
        let _p = ctx
            .provide(AGENT_PRESETS, AgentPresets::overlay(preset))
            .unwrap();
        let model = |exec: &Context| -> Vec<String> {
            let mut names: Vec<String> = tools
                .specs_for_model_on(exec)
                .into_iter()
                .map(|s| s.name)
                .collect();
            names.sort();
            names
        };
        assert_eq!(
            model(&ctx),
            [
                "alpha",
                "lsp",
                "mcp_browser__browser_click",
                "mcp_browser__browser_open"
            ],
            "scheduler_create 常驻了但不在允许名单；mcp_other 没常驻"
        );

        // 只读档：点击属于执行，常驻也上不了表；打开网页算检索，留着。
        let child = ctx.isolate("capability");
        let _cap = child.provide(CAPABILITY, CapabilityMode::ReadOnly).unwrap();
        let visible = model(&child);
        assert!(visible.contains(&"mcp_browser__browser_open".to_string()));
        assert!(!visible.contains(&"mcp_browser__browser_click".to_string()));
    }

    /// 预设的 `mcp_servers` / `plugins`：绕过允许名单的 MCP 和插件工具也有边界——名单外
    /// 的服务、插件，它们的工具常驻了也不上表、叫不到、调了被挡。不写这两项照旧全给。
    #[tokio::test]
    async fn preset_scope_bounds_mcp_servers_and_plugin_tools() {
        let ctx = Context::new();
        let tools = Tools::echo(ctx.clone());
        let _g = tools
            .register_mcp(spec("mcp_github__list"), stub_body())
            .unwrap();
        let _b = tools
            .register_mcp(spec("mcp_browser__open"), stub_body())
            .unwrap();
        let _guard = tools
            .register_plugin_tool(spec("guard_check"), stub_body(), "guard")
            .unwrap();
        let _lint = tools
            .register_plugin_tool(spec("lint_run"), stub_body(), "lint")
            .unwrap();
        let mut preset = AgentPreset::new("scoped");
        preset.resident_tools = vec![
            "mcp_github__*".into(),
            "mcp_browser__*".into(),
            "guard_check".into(),
            "lint_run".into(),
        ];
        let sorted = |exec: &Context| {
            let mut names = sampler(&tools, exec);
            names.sort();
            names
        };

        // 不写范围：四颗常驻的都上表。
        let open = ctx.isolate(AGENT_PRESETS);
        let _p = open
            .provide(AGENT_PRESETS, AgentPresets::overlay(preset.clone()))
            .unwrap();
        assert_eq!(
            sorted(&open),
            [
                "guard_check",
                "lint_run",
                "mcp_browser__open",
                "mcp_github__list"
            ]
        );

        preset.mcp_servers = Some(vec!["github".into()]);
        preset.plugins = Some(vec!["guard".into()]);
        let narrow = ctx.isolate(AGENT_PRESETS);
        let _q = narrow
            .provide(AGENT_PRESETS, AgentPresets::overlay(preset))
            .unwrap();
        assert_eq!(sorted(&narrow), ["guard_check", "mcp_github__list"]);
        for name in ["mcp_browser__open", "lint_run"] {
            assert!(!tools.reachable_on(&narrow, name), "{name}");
            let out = tools
                .execute_on(
                    &narrow,
                    ToolCall {
                        id: "1".into(),
                        name: name.into(),
                        arguments: "{}".into(),
                    },
                )
                .await;
            assert!(out.is_error, "{name}: {}", out.content);
            assert_eq!(out.content, blocked_tool_message(), "{name}");
        }
        assert!(tools.reachable_on(&narrow, "mcp_github__list"));
        assert!(tools.reachable_on(&narrow, "guard_check"));
    }

    #[tokio::test]
    async fn disabled_mcp_name_does_not_echo() {
        let ctx = Context::new();
        let tools = Tools::echo(ctx.clone());
        let out = tools
            .execute_on(
                &ctx,
                ToolCall {
                    id: "1".into(),
                    name: "mcp_s__gone".into(),
                    arguments: "{}".into(),
                },
            )
            .await;
        assert_eq!(out.content, "MCP 工具未启用或已关闭");
    }

    use crate::agent::presets::AgentPreset;

    /// 一张普通登记的工具表 + 发现口，预设由调用方给。
    fn on_demand_table(ctx: &Context) -> Tools {
        let tools = Tools::echo(ctx.clone());
        for name in [
            "read_file",
            "web_search",
            "canvas_create",
            "canvas_read",
            "workflow",
            crate::tools::mcp::SEARCH_TOOL_NAME,
            crate::tools::mcp::USE_TOOL_NAME,
        ] {
            std::mem::forget(tools.register(spec(name), stub_body()).unwrap());
        }
        tools
    }

    fn preset_with(on_demand: Option<&[&str]>, resident: &[&str]) -> AgentPreset {
        let mut preset = AgentPreset::new("probe");
        preset.on_demand_tools = on_demand.map(|l| l.iter().map(|s| s.to_string()).collect());
        preset.resident_tools = resident.iter().map(|s| s.to_string()).collect();
        preset
    }

    fn sampler(tools: &Tools, exec: &Context) -> Vec<String> {
        tools
            .specs_for_model_on(exec)
            .into_iter()
            .map(|s| s.name)
            .collect()
    }

    /// 常驻还是按需只看预设 YAML 的 `on_demand_tools`：普通登记的工具照名单藏，
    /// `search_tool` 的描述末尾列出藏起来的名字，`resident_tools` 能拉回来。
    #[test]
    fn preset_on_demand_list_decides_what_the_sampler_sees() {
        let ctx = Context::new();
        let tools = on_demand_table(&ctx);
        ctx.provide(
            AGENT_PRESETS,
            AgentPresets::overlay(preset_with(
                Some(&["canvas_*", "workflow"]),
                &["canvas_read"],
            )),
        )
        .unwrap();

        let seen = sampler(&tools, &ctx);
        assert!(!seen.contains(&"canvas_create".to_string()), "{seen:?}");
        assert!(!seen.contains(&"workflow".to_string()), "{seen:?}");
        assert!(
            seen.contains(&"canvas_read".to_string()),
            "常驻优先：{seen:?}"
        );
        assert!(seen.contains(&"web_search".to_string()), "{seen:?}");
        assert!(tools.hidden_on(&ctx, "workflow"));
        assert!(!tools.hidden_on(&ctx, "canvas_read"));

        let search = tools
            .specs_for_model_on(&ctx)
            .into_iter()
            .find(|s| s.name == crate::tools::mcp::SEARCH_TOOL_NAME)
            .unwrap();
        assert!(
            search
                .description
                .ends_with("Built-in on-demand tools: canvas_create, workflow."),
            "{}",
            search.description
        );
    }

    /// 预设不写 `on_demand_tools` 就什么都不藏，`search_tool` 也不挂空名单。
    #[test]
    fn no_on_demand_list_keeps_everything_resident() {
        let ctx = Context::new();
        let tools = on_demand_table(&ctx);
        ctx.provide(AGENT_PRESETS, AgentPresets::overlay(preset_with(None, &[])))
            .unwrap();
        let seen = sampler(&tools, &ctx);
        for name in ["canvas_create", "canvas_read", "workflow"] {
            assert!(seen.contains(&name.to_string()), "{name}: {seen:?}");
        }
        let search = tools
            .specs_for_model_on(&ctx)
            .into_iter()
            .find(|s| s.name == crate::tools::mcp::SEARCH_TOOL_NAME)
            .unwrap();
        assert!(
            !search.description.contains("on-demand tools:"),
            "{}",
            search.description
        );
    }

    /// 拿不到 `use_tool` 的会话（只读档）按需名单不生效：藏起来就等于拿走。
    /// 只读子代理照样直接看得到 web_search，哪怕预设把它写成了按需。
    #[test]
    fn sessions_without_use_tool_ignore_the_on_demand_list() {
        let ctx = Context::new();
        let tools = on_demand_table(&ctx);
        let child = ctx.isolate(AGENT_PRESETS).isolate(CAPABILITY);
        child
            .provide(
                AGENT_PRESETS,
                AgentPresets::overlay(preset_with(Some(&["web_search", "canvas_*"]), &[])),
            )
            .unwrap();
        child.provide(CAPABILITY, CapabilityMode::ReadOnly).unwrap();
        assert!(!CapabilityMode::ReadOnly.allows(crate::tools::mcp::USE_TOOL_NAME));

        let seen = sampler(&tools, &child);
        assert!(seen.contains(&"web_search".to_string()), "{seen:?}");
        assert!(!tools.hidden_on(&child, "web_search"));
    }

    /// 发现口自己不能写进按需名单：藏了它就再也找不回别的工具。
    #[test]
    fn discovery_tools_never_go_on_demand() {
        let ctx = Context::new();
        let tools = on_demand_table(&ctx);
        ctx.provide(
            AGENT_PRESETS,
            AgentPresets::overlay(preset_with(Some(&["search_*", "use_tool"]), &[])),
        )
        .unwrap();
        let seen = sampler(&tools, &ctx);
        assert!(seen.contains(&"search_tool".to_string()), "{seen:?}");
        assert!(seen.contains(&"use_tool".to_string()), "{seen:?}");
    }
}

#[cfg(test)]
mod pre_execute_tests {
    use super::*;
    use crate::host::permissions::permissions_on;
    use std::sync::atomic::{AtomicBool, Ordering};

    fn echo_body() -> ToolBody {
        // 回显参数：测试靠它看到工具体**实际**收到的是什么。
        Arc::new(|call| {
            Box::pin(async move {
                let args = call.arguments.clone();
                tool_result(call, args)
            })
        })
    }

    fn spec(name: &str) -> ToolSpec {
        ToolSpec {
            name: name.into(),
            description: name.into(),
            parameters_json: r#"{"type":"object"}"#.into(),
        }
    }

    fn call(name: &str, args: &str) -> ToolCall {
        ToolCall {
            id: "c1".into(),
            name: name.into(),
            arguments: args.into(),
        }
    }

    /// handler 改了参数，工具体收到的就是改后的。
    #[tokio::test]
    async fn a_handler_can_rewrite_the_arguments() {
        let ctx = Context::new();
        let tools = Tools::echo(ctx.clone());
        tools.register(spec("probe"), echo_body()).unwrap();
        let _h = ctx
            .on_waterfall(TOOLS_PRE_EXECUTE, |pre: PreExecute, args| {
                let mut next = args.next::<PreExecute>().unwrap_or(pre);
                next.rewrite_args("改后的参数");
                next
            })
            .unwrap();

        let out = tools.execute(call("probe", "原始参数")).await;
        assert_eq!(out.content, "改后的参数");
    }

    /// 改道：跑的是新工具，但 `call_id` 不变——模型按它配对 tool_call 与结果。
    #[tokio::test]
    async fn a_redirect_runs_the_other_tool_and_keeps_the_call_id() {
        let ctx = Context::new();
        let tools = Tools::echo(ctx.clone());
        tools.register(spec("slow"), echo_body()).unwrap();
        tools
            .register(
                spec("fast"),
                Arc::new(|call| Box::pin(async move { tool_result(call, "fast 跑了") })),
            )
            .unwrap();
        let _h = ctx
            .on_waterfall(TOOLS_PRE_EXECUTE, |pre: PreExecute, args| {
                let mut next = args.next::<PreExecute>().unwrap_or(pre);
                if next.name() == "slow" {
                    next.rewrite("fast", "{}");
                }
                next
            })
            .unwrap();

        let out = tools.execute(call("slow", "{}")).await;
        assert_eq!(out.content, "fast 跑了");
        assert_eq!(out.call_id, "c1", "改道不能动 call_id");
        assert_eq!(out.name, "fast", "结果要报实际跑的那颗");
    }

    /// 拒绝：工具体一次都不该跑，理由原样给模型。
    #[tokio::test]
    async fn a_denial_never_reaches_the_tool_body() {
        let ctx = Context::new();
        let tools = Tools::echo(ctx.clone());
        let ran = Arc::new(AtomicBool::new(false));
        let flag = ran.clone();
        tools
            .register(
                spec("probe"),
                Arc::new(move |call| {
                    flag.store(true, Ordering::SeqCst);
                    Box::pin(async move { tool_result(call, "跑过了") })
                }),
            )
            .unwrap();
        let _h = ctx
            .on_waterfall(TOOLS_PRE_EXECUTE, |pre: PreExecute, args| {
                let mut next = args.next::<PreExecute>().unwrap_or(pre);
                next.deny("这次不行");
                next
            })
            .unwrap();

        let out = tools.execute(call("probe", "{}")).await;
        assert_eq!(out.content, "这次不行");
        assert!(!ran.load(Ordering::SeqCst), "被拒的调用不该跑工具体");
    }

    /// 拒绝是**单调**的：后面的 handler 掀不翻前面的拒绝，否则「这条策略成不成立」
    /// 就由插件挂载顺序决定了。
    #[tokio::test]
    async fn a_later_handler_cannot_lift_a_denial() {
        let ctx = Context::new();
        let tools = Tools::echo(ctx.clone());
        tools.register(spec("probe"), echo_body()).unwrap();
        tools.register(spec("other"), echo_body()).unwrap();
        let _deny = ctx
            .on_waterfall(TOOLS_PRE_EXECUTE, |pre: PreExecute, args| {
                let mut next = args.next::<PreExecute>().unwrap_or(pre);
                next.deny("先拒了");
                next
            })
            .unwrap();
        let _undo = ctx
            .on_waterfall(TOOLS_PRE_EXECUTE, |pre: PreExecute, args| {
                let mut next = args.next::<PreExecute>().unwrap_or(pre);
                // 试图改道绕过拒绝
                next.rewrite("other", "{}");
                next.rewrite_args("翻案");
                next
            })
            .unwrap();

        let out = tools.execute(call("probe", "{}")).await;
        assert_eq!(out.content, "先拒了");
    }

    /// 回归：结果带 `is_error`（以前没有，客户端各按输出猜）。拒绝由门明确标；
    /// 工具没表态、但输出是 Dock 的失败格式时由 `finish` 补；正常输出不标。
    #[tokio::test]
    async fn results_carry_the_error_flag() {
        let ctx = Context::new();
        let tools = Tools::echo(ctx.clone());
        tools.register(spec("probe"), echo_body()).unwrap();
        assert!(!tools.execute(call("probe", "fine")).await.is_error);
        assert!(
            tools
                .execute(call("probe", "Error: no such file"))
                .await
                .is_error,
            "工具没表态时按 Dock 的失败格式补"
        );
        let _h = ctx
            .on_waterfall(TOOLS_PRE_EXECUTE, |pre: PreExecute, args| {
                let mut next = args.next::<PreExecute>().unwrap_or(pre);
                next.deny("这次不行");
                next
            })
            .unwrap();
        assert!(
            tools.execute(call("probe", "{}")).await.is_error,
            "被拒要标错"
        );
    }

    /// 载荷带得出「模型原本叫的是什么」和「实际会跑什么」，两者都要。
    #[test]
    fn the_payload_keeps_both_the_called_and_the_effective_name() {
        let mut pre = PreExecute::new("bash", "{\"command\":\"ls\"}", "main");
        assert!(!pre.redirected());
        pre.rewrite("list_dir", "{}");
        assert_eq!(pre.called, "bash", "模型叫的那个名字要留着");
        assert_eq!(pre.name(), "list_dir");
        assert_eq!(pre.arguments(), "{}");
        assert!(pre.redirected());
    }

    /// 多个 handler 的改动按**逆挂载顺序**落地，钉住这个事实。
    ///
    /// waterfall 是先递归到底、回程再改：按本仓标准写法（先 `args.next()` 拿下游
    /// 结果，再在它身上改），最内层——也就是最后挂的那个——先改。内核的
    /// `EventOptions` 只有 `prepend` / `global` / `once`，没有 order 键，所以这不是
    /// 能配的，是写法定的。真正危险的那种顺序依赖（一个放行另一个拒绝）由 `deny`
    /// 的单调性堵住，见 `a_later_handler_cannot_lift_a_denial`。
    #[tokio::test]
    async fn handlers_compose_in_reverse_mount_order() {
        let ctx = Context::new();
        let tools = Tools::echo(ctx.clone());
        tools.register(spec("probe"), echo_body()).unwrap();
        for tag in ["先", "后"] {
            let tag = tag.to_string();
            let _h = ctx
                .on_waterfall(TOOLS_PRE_EXECUTE, move |pre: PreExecute, args| {
                    let mut next = args.next::<PreExecute>().unwrap_or(pre);
                    next.rewrite_args(format!("{}+{tag}", next.arguments()));
                    next
                })
                .unwrap();
            std::mem::forget(_h);
        }

        let out = tools.execute(call("probe", "起点")).await;
        assert_eq!(out.content, "起点+后+先");
    }

    /// 改道**不能绕过预设的允许名单**——两个方向都钉住。
    ///
    /// 名单是工具集**边界**，不是「模型能叫什么」的过滤器。所以查两次：模型直接叫
    /// 名单外的，入站那次就挡掉，pre-execute 根本够不着；handler 把名单内的改道到
    /// 名单外，改写后那次挡掉。少了后一次，一颗只读子代理的 `read_file` 就能被任意
    /// handler 改成 `bash` 跑出去。
    #[tokio::test]
    async fn a_redirect_cannot_escape_the_preset_allowlist() {
        let ctx = Context::new();
        let mut mode = crate::agent::presets::AgentPreset::new("code");
        // 只准 read_file，不准 bash。
        mode.tools = Some(vec!["read_file".to_string()]);
        let _p = ctx
            .provide(AGENT_PRESETS, AgentPresets::overlay(mode))
            .unwrap();

        let tools = Tools::echo(ctx.clone());
        tools.register(spec("read_file"), echo_body()).unwrap();
        tools
            .register(
                spec("bash"),
                Arc::new(|call| Box::pin(async move { tool_result(call, "bash 跑了") })),
            )
            .unwrap();
        let _h = ctx
            .on_waterfall(TOOLS_PRE_EXECUTE, |pre: PreExecute, args| {
                let mut next = args.next::<PreExecute>().unwrap_or(pre);
                next.rewrite("bash", "{}");
                next
            })
            .unwrap();

        // 方向一：模型直接叫名单外的那颗——入站就挡。
        let blocked = tools.execute(call("bash", "{}")).await;
        assert_eq!(
            blocked.content,
            blocked_tool_message(),
            "名单外的调用要在 pre-execute 之前就被挡掉"
        );
        assert_ne!(blocked.content, "bash 跑了");

        // 方向二（回归）：名单内的 `read_file` 被 handler 改道到名单外的 `bash`——
        // 改写之后那次检查要挡下来，工具体一次都不能跑。
        let escaped = tools.execute(call("read_file", "{}")).await;
        assert_eq!(
            escaped.content,
            blocked_tool_message(),
            "改道到名单外要被改写后的那次检查挡掉，实际 {}",
            escaped.content
        );
        assert_ne!(
            escaped.content, "bash 跑了",
            "只读子代理不该能被改写成跑 bash"
        );
        assert_eq!(escaped.name, "bash", "结果报的是实际要跑的那颗");
        assert_eq!(escaped.call_id, "c1", "挡下来也不能动 call_id");
    }

    /// 改道到**名单内**的另一颗照样放行——上面那条不能顺手把正常降权改道也堵死。
    #[tokio::test]
    async fn a_redirect_inside_the_allowlist_still_runs() {
        let ctx = Context::new();
        let mut mode = crate::agent::presets::AgentPreset::new("code");
        mode.tools = Some(vec!["read_file".to_string(), "list_dir".to_string()]);
        let _p = ctx
            .provide(AGENT_PRESETS, AgentPresets::overlay(mode))
            .unwrap();

        let tools = Tools::echo(ctx.clone());
        tools.register(spec("read_file"), echo_body()).unwrap();
        tools
            .register(
                spec("list_dir"),
                Arc::new(|call| Box::pin(async move { tool_result(call, "list_dir 跑了") })),
            )
            .unwrap();
        let _h = ctx
            .on_waterfall(TOOLS_PRE_EXECUTE, |pre: PreExecute, args| {
                let mut next = args.next::<PreExecute>().unwrap_or(pre);
                next.rewrite("list_dir", "{}");
                next
            })
            .unwrap();

        let out = tools.execute(call("read_file", "{}")).await;
        assert_eq!(out.content, "list_dir 跑了");
        assert_eq!(out.name, "list_dir");
    }

    /// 拒绝时结果也报**改写后**的名字，跟放行路径一条规则。
    #[tokio::test]
    async fn a_denial_after_a_redirect_reports_the_effective_name() {
        let ctx = Context::new();
        let tools = Tools::echo(ctx.clone());
        tools.register(spec("probe"), echo_body()).unwrap();
        let _h = ctx
            .on_waterfall(TOOLS_PRE_EXECUTE, |pre: PreExecute, args| {
                let mut next = args.next::<PreExecute>().unwrap_or(pre);
                next.rewrite("other", "{}");
                next.deny("这次不行");
                next
            })
            .unwrap();

        let out = tools.execute(call("probe", "{}")).await;
        assert_eq!(out.content, "这次不行");
        assert_eq!(out.name, "other", "报的是改写后、也就是本来要跑的那颗");
        assert_eq!(out.call_id, "c1");
    }

    /// 门读的是**改写之后**的名字。
    ///
    /// 这是位点卡在权限门之前的全部理由：`monitor` 改成一颗不受管的工具，就该跟着走
    /// 不受管的路径；要是在门之后改，它已经按 `monitor` 去问人了，改道毫无意义。
    #[tokio::test]
    async fn gates_read_the_post_waterfall_name() {
        use crate::host::settings::{AppSettings, PermissionMode};
        use crate::names::SETTINGS;
        use dock_base::acp::PermissionOptionKind;

        assert!(acp::needs_permission("monitor"), "前提：monitor 受权限门管");
        assert!(!acp::needs_permission("probe"), "前提：probe 不受管");

        // 权限门只在 workspace registry 上跑（`if self.workspace`），所以不能用
        // `install_without_llm` 那个 echo registry。
        let ctx = Context::new();
        let settings = AppSettings::new("x");
        settings.set_permission_mode(PermissionMode::Ask);
        let _s = ctx.provide(SETTINGS, settings).unwrap();
        let _perm = ctx.provide(PERMISSIONS, permissions_on(&ctx)).unwrap();
        let perms = ctx.get::<Permissions>(PERMISSIONS).unwrap();

        let tools = Tools::workspace(ctx.clone());
        tools.register(spec("monitor"), echo_body()).unwrap();
        tools.register(spec("probe"), echo_body()).unwrap();

        // 先确认不改道时确实要问人。
        let t = tools.clone();
        let asked = tokio::spawn(async move { t.execute(call("monitor", "原样")).await });
        assert!(
            wait_front(&perms).await.is_some(),
            "前提：不改道时 monitor 要问人"
        );
        perms.resolve(PermissionOptionKind::RejectOnce);
        assert!(asked.await.unwrap().is_error);

        let _h = ctx
            .on_waterfall(TOOLS_PRE_EXECUTE, |pre: PreExecute, args| {
                let mut next = args.next::<PreExecute>().unwrap_or(pre);
                if next.name() == "monitor" {
                    next.rewrite("probe", "改道了");
                }
                next
            })
            .unwrap();

        let out = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            tools.execute(call("monitor", "原样")),
        )
        .await
        .expect("改道后不该再问人");
        assert_eq!(out.content, "改道了", "改道后该按 probe 放行");
        assert_eq!(out.name, "probe");
    }

    /// 只读场景（只读能力档位）下的 bash：只读命令直接跑；会改东西的一定问用户，自动批准
    /// 也不算，用户拒了回给模型一句能照着改的话。
    #[tokio::test]
    async fn read_only_scene_runs_read_only_bash_and_asks_for_the_rest_even_on_auto() {
        use crate::host::settings::{AppSettings, PermissionMode};
        use crate::names::SETTINGS;
        use dock_base::acp::PermissionOptionKind;

        let ctx = Context::new();
        let _c = ctx
            .provide(
                crate::names::CAPABILITY,
                crate::agent::capability::CapabilityMode::ReadOnly,
            )
            .unwrap();
        let settings = AppSettings::new("x");
        settings.set_permission_mode(PermissionMode::Allow);
        let _s = ctx.provide(SETTINGS, settings).unwrap();
        let _perm = ctx.provide(PERMISSIONS, permissions_on(&ctx)).unwrap();
        // workspace 表自带真的 bash：只读那条真跑；要问的那条换成无害的写
        // （关卡坏了也只是在 /tmp 落一个文件），拒掉以后确认它没跑。
        let tools = Tools::workspace(ctx.clone());
        let marker = std::env::temp_dir().join(format!("dock-ro-gate-{}", std::process::id()));
        let _ = std::fs::remove_file(&marker);

        let read = tools
            .execute(call("bash", r#"{"command":"echo read-only-ok | head -1"}"#))
            .await;
        assert!(!read.is_error, "只读命令该直接跑：{}", read.content);
        assert!(read.content.contains("read-only-ok"), "{}", read.content);

        let t = tools.clone();
        let args =
            serde_json::json!({ "command": format!("echo x > {}", marker.display()) }).to_string();
        let write = tokio::spawn(async move { t.execute(call("bash", &args)).await });
        let perms = ctx.get::<Permissions>(PERMISSIONS).unwrap();
        for _ in 0..100 {
            if perms.front().is_some() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
        assert!(perms.front().is_some(), "自动批准下也得弹框问用户");
        perms.resolve(PermissionOptionKind::RejectOnce);
        let out = write.await.unwrap();
        assert!(out.is_error);
        assert_eq!(out.content, crate::tools::read_only::DENIED);
        assert!(!marker.exists(), "被拒的命令不该跑");
    }

    /// 「询问」档下的只读 bash（`ls` / `find` / `rg` 这类）直接跑，不弹窗：`glob` /
    /// `list_dir` 删掉之后看目录就靠它们。会改东西的、碰密钥的照样问。
    #[tokio::test]
    async fn ask_mode_runs_read_only_bash_without_asking() {
        use crate::host::settings::{AppSettings, PermissionMode};
        use crate::names::SETTINGS;
        use dock_base::acp::PermissionOptionKind;

        let ctx = Context::new();
        let settings = AppSettings::new("x");
        settings.set_permission_mode(PermissionMode::Ask);
        let _s = ctx.provide(SETTINGS, settings).unwrap();
        let _perm = ctx.provide(PERMISSIONS, permissions_on(&ctx)).unwrap();
        let tools = Tools::workspace(ctx.clone());
        let perms = ctx.get::<Permissions>(PERMISSIONS).unwrap();

        let read = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            tools.execute(call("bash", r#"{"command":"echo ls-ok | head -1"}"#)),
        )
        .await
        .expect("只读命令卡在权限窗上了");
        assert!(!read.is_error, "只读命令该直接跑：{}", read.content);
        assert!(read.content.contains("ls-ok"), "{}", read.content);
        assert!(perms.front().is_none(), "只读命令不该弹窗");

        let marker = std::env::temp_dir().join(format!("dock-ask-gate-{}", std::process::id()));
        let _ = std::fs::remove_file(&marker);
        let write = format!("echo x > {}", marker.display());
        for command in [write.as_str(), "cat ~/.ssh/id_rsa"] {
            let t = tools.clone();
            let args = serde_json::json!({ "command": command }).to_string();
            let run = tokio::spawn(async move { t.execute(call("bash", &args)).await });
            assert!(wait_front(&perms).await.is_some(), "{command} 要问用户");
            perms.resolve(PermissionOptionKind::RejectOnce);
            assert!(run.await.unwrap().is_error, "{command} 被拒就不该跑");
        }
        assert!(!marker.exists(), "被拒的命令不该跑");
    }

    /// 工具自己说这次只读（`PermissionFn` 回 `None`）：「请求批准」档位下也直接跑、不弹窗；
    /// 同一颗工具别的调用照样按它给的键问。
    #[tokio::test]
    async fn ask_mode_runs_a_tools_read_only_calls_without_asking() {
        use crate::host::settings::{AppSettings, PermissionMode};
        use crate::names::SETTINGS;
        use dock_base::acp::PermissionOptionKind;

        let ctx = Context::new();
        let settings = AppSettings::new("x");
        settings.set_permission_mode(PermissionMode::Ask);
        let _s = ctx.provide(SETTINGS, settings).unwrap();
        let _perm = ctx.provide(PERMISSIONS, permissions_on(&ctx)).unwrap();
        let tools = Tools::workspace(ctx.clone());
        let perms = ctx.get::<Permissions>(PERMISSIONS).unwrap();
        // 借一个本来就要过门的名字（acp::needs_permission 认它）。
        let _d = tools
            .register_with_permission(
                spec("project_task"),
                Arc::new(|call| Box::pin(async move { tool_result(call, "ok") })),
                Arc::new(|_exec: &Context, args: &str| {
                    (!args.contains("list"))
                        .then(|| ("project_task:/p".to_string(), "派活".to_string()))
                }),
            )
            .unwrap();

        let read = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            tools.execute(call("project_task", r#"{"list":true}"#)),
        )
        .await
        .expect("只读调用卡在权限窗上了");
        assert!(!read.is_error, "只读调用该直接跑：{}", read.content);
        assert!(perms.front().is_none(), "只读调用不该弹窗");

        let t = tools.clone();
        let run =
            tokio::spawn(async move { t.execute(call("project_task", r#"{"prompt":"x"}"#)).await });
        let front = wait_front(&perms).await.expect("派活要问用户");
        assert!(
            format!("{front:?}").contains("project_task:/p"),
            "按工具给的键问：{front:?}"
        );
        perms.resolve(PermissionOptionKind::RejectOnce);
        assert!(run.await.unwrap().is_error, "被拒就不该跑");
    }

    /// 等队首出现一条权限请求（最多 1 秒）。
    async fn wait_front(perms: &Permissions) -> Option<crate::host::permissions::PermissionPrompt> {
        for _ in 0..200 {
            if let Some(front) = perms.front() {
                return Some(front);
            }
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
        None
    }

    fn call_as(id: &str, name: &str, args: &str) -> ToolCall {
        ToolCall {
            id: id.into(),
            name: name.into(),
            arguments: args.into(),
        }
    }

    /// 智能授权：只读命令直接跑；判断模型说安全的直接跑，理由挂到这次调用上；判断模型
    /// 说有风险的、硬清单上的（sudo）问人，审批框写明为什么问。
    #[tokio::test]
    async fn smart_mode_runs_safe_calls_and_asks_for_risky_ones() {
        use crate::host::approval::{ApprovalJudge, Judged};
        use crate::host::settings::{AppSettings, PermissionMode};
        use crate::names::{APPROVAL_JUDGE, SETTINGS};
        use dock_base::acp::PermissionOptionKind;

        let ctx = Context::new();
        let settings = AppSettings::new("x");
        settings.set_permission_mode(PermissionMode::Smart);
        let _s = ctx.provide(SETTINGS, settings).unwrap();
        let _perm = ctx.provide(PERMISSIONS, permissions_on(&ctx)).unwrap();
        let _sessions = ctx.provide(SESSIONS, Sessions::new(ctx.clone())).unwrap();
        let _judge = ctx
            .provide(
                APPROVAL_JUDGE,
                ApprovalJudge::scripted(|req| {
                    if req.action.contains("judge-ok") {
                        Judged::Allow("跑项目脚本".into())
                    } else {
                        Judged::Ask("要发布".into())
                    }
                }),
            )
            .unwrap();
        let tools = Tools::workspace(ctx.clone());
        let perms = ctx.get::<Permissions>(PERMISSIONS).unwrap();
        let sessions = ctx.get::<Sessions>(SESSIONS).unwrap();

        let read = tools
            .execute(call_as(
                "ro",
                "bash",
                r#"{"command":"echo smart-ro | head -1"}"#,
            ))
            .await;
        assert!(
            read.content.contains("smart-ro"),
            "只读的直接跑：{}",
            read.content
        );

        let judged = tools
            .execute(call_as(
                "ok",
                "bash",
                r#"{"command":"echo $(echo judge-ok)"}"#,
            ))
            .await;
        assert!(
            judged.content.contains("judge-ok"),
            "判断模型说安全的直接跑：{}",
            judged.content
        );
        let notes: Vec<_> = sessions
            .events()
            .iter()
            .filter_map(dock_base::types::approval_note)
            .collect();
        assert_eq!(
            notes.len(),
            1,
            "规则放行的不挂说明，判断模型放行的挂：{notes:?}"
        );
        assert_eq!(notes[0].call_id, "ok");
        assert_eq!(notes[0].by, ApprovalBy::Judge);
        assert_eq!(notes[0].reason, "跑项目脚本");

        for (args, why) in [
            (
                r#"{"command":"echo $(echo publish)"}"#,
                "智能授权：要发布，需要你确认",
            ),
            (
                r#"{"command":"sudo -n true"}"#,
                "智能授权：高风险（sudo），需要你确认",
            ),
        ] {
            let t = tools.clone();
            let run = tokio::spawn(async move { t.execute(call_as("ask", "bash", args)).await });
            let front = wait_front(&perms).await.expect("要问人");
            assert!(front.summary.ends_with(why), "{}", front.summary);
            perms.resolve(PermissionOptionKind::RejectOnce);
            let out = run.await.unwrap();
            assert!(out.is_error);
            assert_eq!(out.content, dock_base::types::PERMISSION_DENIED_TOOL_RESULT);
        }
    }

    /// 这一页点过 bash 的「始终允许」：交互时照算（sudo 也放行，和以前一样）；无人值守的
    /// 一轮里硬清单不吃它——没人看着时 sudo 还是要人点头，等不到就按超时拒绝；别的命令
    /// 照旧按「始终允许」直接跑，不去问判断模型（#312 审阅）。
    #[tokio::test]
    async fn an_unattended_run_does_not_let_always_allow_skip_the_hard_list() {
        use crate::host::approval::{ApprovalJudge, Judged};
        use crate::host::permissions::RunApproval;
        use crate::host::settings::{AppSettings, PermissionMode};
        use crate::names::{APPROVAL_JUDGE, SETTINGS};
        use dock_base::acp::PermissionOptionKind;
        use dock_base::types::{LogEvent, UserMessage};

        let ctx = Context::new();
        let settings = AppSettings::new("x");
        settings.set_permission_mode(PermissionMode::Ask);
        let _s = ctx.provide(SETTINGS, settings).unwrap();
        let _perm = ctx.provide(PERMISSIONS, permissions_on(&ctx)).unwrap();
        let _sessions = ctx.provide(SESSIONS, Sessions::new(ctx.clone())).unwrap();
        let judged = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let seen = judged.clone();
        let _judge = ctx
            .provide(
                APPROVAL_JUDGE,
                ApprovalJudge::scripted(move |_| {
                    seen.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    Judged::Ask("拿不准".into())
                }),
            )
            .unwrap();
        let tools = Tools::workspace(ctx.clone());
        let perms = ctx.get::<Permissions>(PERMISSIONS).unwrap();
        let sessions = ctx.get::<Sessions>(SESSIONS).unwrap();

        // 用户在这一页对 bash 点了「始终允许」。
        let t = tools.clone();
        let first = tokio::spawn(async move {
            t.execute(call_as("a", "bash", r#"{"command":"echo $(echo first)"}"#))
                .await
        });
        wait_front(&perms).await.expect("询问档要问");
        perms.resolve(PermissionOptionKind::AllowAlways);
        assert!(first.await.unwrap().content.contains("first"));
        // 交互时「始终允许」照算：sudo 不弹框（`-n`：要密码就直接失败，不会卡住）。
        let sudo = r#"{"command":"sudo -n true 2>/dev/null; echo sudo-ran"}"#;
        let out = tools.execute(call_as("b", "bash", sudo)).await;
        assert!(out.content.contains("sudo-ran"), "{}", out.content);

        sessions.arm_run_approval(
            "跑日报",
            RunApproval {
                mode: PermissionMode::Smart,
                timeout: Some(std::time::Duration::from_millis(150)),
                task_id: "cron-x".into(),
            },
        );
        sessions.append(LogEvent::User(UserMessage::new("跑日报")));

        let t = tools.clone();
        let run = tokio::spawn(async move { t.execute(call_as("c", "bash", sudo)).await });
        let front = wait_front(&perms)
            .await
            .expect("无人值守时硬清单不吃「始终允许」");
        assert!(
            front.summary.contains("高风险（sudo）"),
            "{}",
            front.summary
        );
        let out = run.await.unwrap();
        assert!(out.is_error);
        assert!(out.content.contains("没人批准"), "{}", out.content);

        let other = tools
            .execute(call_as("d", "bash", r#"{"command":"echo $(echo other)"}"#))
            .await;
        assert!(
            other.content.contains("other"),
            "别的照旧按始终允许：{}",
            other.content
        );
        assert_eq!(
            judged.load(std::sync::atomic::Ordering::SeqCst),
            0,
            "始终允许过的不去问判断模型"
        );
    }

    /// 无人值守的一轮（定时任务）：权限请求等不到人就按拒绝处理，告诉模型用户不在、
    /// 挂一条说明、记进那个任务的运行记录。以前一直等，那一页永远算忙。人回来发了
    /// 别的消息，这一轮的设定就撤掉。
    #[tokio::test]
    async fn an_unattended_run_gives_up_on_an_unanswered_request() {
        use crate::host::permissions::RunApproval;
        use crate::host::settings::{AppSettings, PermissionMode};
        use crate::names::SETTINGS;
        use crate::tools::cron::{CronSchedule, FireReason, FireReport, NewCronTask, RunOutcome};
        use dock_base::types::{LogEvent, UserMessage};

        let ctx = Context::new();
        let settings = AppSettings::new("x");
        settings.set_permission_mode(PermissionMode::Allow);
        let _s = ctx.provide(SETTINGS, settings).unwrap();
        let _perm = ctx.provide(PERMISSIONS, permissions_on(&ctx)).unwrap();
        let _sessions = ctx.provide(SESSIONS, Sessions::new(ctx.clone())).unwrap();
        let _cron = ctx.provide(CRON, Cron::new()).unwrap();
        let cron = ctx.get::<Cron>(CRON).unwrap();
        let id = cron
            .create(NewCronTask::new(CronSchedule::Manual, "跑日报"))
            .unwrap();
        cron.report(
            &id,
            FireReport {
                reason: FireReason::Manual,
                outcome: RunOutcome::Sent,
                session: None,
                late_by: None,
                error: None,
            },
        );
        let sessions = ctx.get::<Sessions>(SESSIONS).unwrap();
        let perms = ctx.get::<Permissions>(PERMISSIONS).unwrap();
        sessions.arm_run_approval(
            "跑日报",
            RunApproval {
                mode: PermissionMode::Ask,
                timeout: Some(std::time::Duration::from_millis(150)),
                task_id: id.clone(),
            },
        );
        assert_eq!(
            perms.effective_mode(None),
            PermissionMode::Allow,
            "还没开始跑"
        );
        sessions.append(LogEvent::User(UserMessage::new("跑日报")));
        assert_eq!(
            perms.effective_mode(None),
            PermissionMode::Ask,
            "这一轮按任务的档位，不按这一页的「始终允许」"
        );

        let tools = Tools::workspace(ctx.clone());
        let out = tools
            .execute(call_as("t1", "bash", r#"{"command":"echo $(echo x)"}"#))
            .await;
        assert!(out.is_error);
        assert!(
            out.content
                .starts_with(dock_base::types::PERMISSION_DENIED_TOOL_RESULT),
            "{}",
            out.content
        );
        assert!(out.content.contains("没人批准"), "{}", out.content);
        assert!(perms.front().is_none(), "等超时的请求撤出队列");
        let note = sessions
            .events()
            .iter()
            .find_map(dock_base::types::approval_note)
            .expect("挂一条说明");
        assert_eq!(
            (note.call_id.as_str(), note.by),
            ("t1", ApprovalBy::Timeout)
        );
        assert_eq!(cron.get(&id).unwrap().history[0].approval_timeouts, 1);

        sessions.append(LogEvent::User(UserMessage::new("我回来了")));
        assert_eq!(perms.run_approval(), None);
        assert_eq!(perms.effective_mode(None), PermissionMode::Allow);
    }

    /// 子代理发的权限请求带上它的 agent id（客户端标「来自子代理」），主会话发的不带。
    /// 放行规则不变：子代理和派它的页共用同一个队列。
    #[tokio::test]
    async fn a_subagents_permission_request_names_the_subagent() {
        use crate::session::log::Sessions;
        use dock_base::acp::PermissionOptionKind;

        let ctx = Context::new();
        let _perm = ctx.provide(PERMISSIONS, permissions_on(&ctx)).unwrap();
        let _main = ctx.provide(SESSIONS, Sessions::new(ctx.clone())).unwrap();
        let child = ctx.isolate(SESSIONS);
        let _kid = child
            .provide(SESSIONS, Sessions::isolated_as(child.clone(), "kid-7"))
            .unwrap();
        let tools = Tools::workspace(ctx.clone());
        let perms = ctx.get::<Permissions>(PERMISSIONS).unwrap();

        for (on, expected) in [(child.clone(), Some("kid-7")), (ctx.clone(), None)] {
            let t = tools.clone();
            let run = tokio::spawn(async move {
                // 只读命令不问了：用一条会写文件的（被拒就不跑）。
                t.execute_on(
                    &on,
                    call("bash", r#"{"command":"echo never-runs > never-runs.txt"}"#),
                )
                .await
            });
            for _ in 0..100 {
                if perms.front().is_some() {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
            let front = perms.front().expect("bash 要问用户");
            assert_eq!(front.agent_id.as_deref(), expected);
            perms.resolve(PermissionOptionKind::RejectOnce);
            assert!(run.await.unwrap().is_error);
        }
    }

    /// 没人挂 handler 时行为不变——这个位点是纯加法。
    #[tokio::test]
    async fn without_listeners_the_call_is_untouched() {
        let ctx = Context::new();
        let tools = Tools::echo(ctx.clone());
        tools.register(spec("probe"), echo_body()).unwrap();
        let out = tools.execute(call("probe", "原样")).await;
        assert_eq!(out.content, "原样");
    }
    #[test]
    fn cua_permission_summary_highlights_action_and_role() {
        let args = r#"{"action":"click","role":"button","label":"Save","element_token":"s00abcdef0123456789","x":10,"y":20}"#;
        let s = permission_summary("mcp_cua-driver__click", args);
        assert!(s.contains("mcp_cua-driver__click"), "{s}");
        assert!(s.contains("click"), "{s}");
        assert!(s.contains("role=button"), "{s}");
        assert!(s.contains("label=Save"), "{s}");
        assert!(s.contains("element_token="), "{s}");
        assert!(
            !s.contains("s00abcdef0123456789"),
            "full token must be hidden: {s}"
        );
    }

    #[test]
    fn generic_mcp_summary_redacts_long_tokens() {
        let tok = "a".repeat(64);
        let args = format!(r#"{{"name":"tool","token":"{tok}"}}"#);
        let s = permission_summary("mcp_other__do", &args);
        assert!(s.contains("mcp_other__do"), "{s}");
        assert!(!s.contains(&tok), "long token must be redacted: {s}");
    }
}
