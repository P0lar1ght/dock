//! Grok `workflow` tool + Rhai engine, mounted as Cordis `"workflows"` + `"tools"`.

mod args;
mod command;
mod drain;
mod grok_tool;
mod host;
mod listing;
mod registry;
mod schema_contract;

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use cordis::{plugin, Context, Disposable, Inject, Plugin};

use crate::host::settings::AppSettings;
use crate::host::slash::{ExtraSlashKind, Slash, SlashEntry};
use crate::names::{SESSIONS, SETTINGS, SLASH, TOOLS, TOOLS_EXECUTE, WORKFLOWS, WORKFLOW_CHANGED};
use crate::prompt::listing::wants_listing;
use crate::session::log::Sessions;
use crate::tools::registry::{own_registered, tool_result, ToolBody, Tools};
use dock_base::types::{LogEvent, ToolCall, ToolResult, ToolSpec};

pub use args::{workflow_command_arguments, workflow_slash_arguments};
pub use command::workflow_command;
pub use drain::{WorkflowAgentRow, WorkflowPhaseRun, WorkflowResultView, WorkflowRunSnap};

/// [`crate::WORKFLOW_CHANGED`] 的载荷。
#[derive(Clone, Debug)]
pub struct WorkflowChanged {
    pub run_id: Arc<str>,
}
pub use grok_tool::{render_ack, WorkflowLaunchHandle, WorkflowToolInput, WORKFLOW_TOOL_NAME};
pub use host::DEFAULT_MAX_CONCURRENT_AGENTS;

use registry::WorkflowListing;

/// Names + descriptions of workflows the model can launch (builtin + disk).
pub(crate) fn catalog_listing() -> Vec<(String, String)> {
    scan_catalog()
        .into_iter()
        .map(|w| (w.name, w.description))
        .collect()
}

fn scan_catalog() -> Vec<WorkflowListing> {
    scan_catalog_at(&crate::session::cwd::current_cwd())
}

fn scan_catalog_at(cwd: &Path) -> Vec<WorkflowListing> {
    registry::list_workflows(Some(cwd))
}

/// One workflow's metadata plus its full Rhai script (builtin + disk), for the
/// `/context` drill-down.
/// `dock check workflow` 的结果：同 `workflow` 工具 `validate_only: true` 那一份。
#[derive(Clone, Debug)]
pub struct WorkflowCheck {
    pub name: String,
    pub phases: usize,
    /// canned host 那一条路径走到哪：`complete(...)` 的摘要，或 pause / 失败的说明。
    pub summary: String,
}

/// 冒烟一段工作流脚本：校验元数据、编译、用 `args` 和 canned host 结果走**一条**路径
/// （同 `workflow` 工具的 `validate_only`，同样的局限：不枚举分支、不碰真实工具）。
/// 会阻塞（引擎在 host 函数里同步等回执）：在异步上下文里放进 `spawn_blocking`。
pub fn check_workflow_script(
    script: &str,
    args: Option<serde_json::Value>,
    agent_budget: Option<u64>,
) -> Result<WorkflowCheck, String> {
    let budget = agent_budget.unwrap_or(host::DEFAULT_AGENT_BUDGET);
    dock_workflow::validate_script_with_agent_budget(script, args, budget)
        .map(|r| WorkflowCheck {
            name: r.name,
            phases: r.phases,
            summary: r.outcome_summary,
        })
        .map_err(|e| e.to_string())
}

pub fn workflow_detail(name: &str) -> Option<(WorkflowInfo, String)> {
    let cwd = crate::session::cwd::current_cwd();
    let (registry, listings) = registry::workflow_snapshot(Some(&cwd));
    let listing = listings.into_iter().find(|l| l.name == name)?;
    let resolved = registry.resolve_by_name(name).ok()?;
    Some((WorkflowInfo::from(listing), resolved.script))
}

/// 目录里每一份能解析的工作流：元数据加上整段脚本。`cwd` 用来收项目的 `.dock/workflows`。
pub struct WorkflowCatalogEntry {
    pub info: WorkflowInfo,
    pub script: String,
}

pub fn workflow_catalog(cwd: Option<&std::path::Path>) -> Vec<WorkflowCatalogEntry> {
    let (registry, listings) = registry::workflow_snapshot(cwd);
    listings
        .into_iter()
        .filter_map(|listing| {
            let script = registry.resolve_by_name(&listing.name).ok()?.script;
            Some(WorkflowCatalogEntry {
                info: WorkflowInfo::from(listing),
                script,
            })
        })
        .collect()
}

/// Map typed slash args for an extra `kind: tool` command.
/// Workflow extras (`text` = `workflow`) build `source.type=name` JSON.
pub fn extra_tool_slash_arguments(entry: &SlashEntry, args: &str) -> Result<String, String> {
    if entry.text.trim() == WORKFLOW_TOOL_NAME {
        workflow_slash_arguments(&entry.command, args)
    } else {
        Ok(crate::host::slash::tool_slash_arguments(args))
    }
}

/// Named `"workflows"` service. TUI live-looks `list()` of runs.
pub struct Workflows {
    ctx: Context,
    state: Arc<drain::WorkflowState>,
    pub handle: WorkflowLaunchHandle,
    extras: Mutex<Vec<Disposable>>,
    /// 项目目录 → 那里看得到的工作流。第一次用到时扫；在工作流目录附近动过文件时重扫。
    catalogs: Mutex<HashMap<PathBuf, Vec<WorkflowListing>>>,
    /// 项目目录 → 第一次渲染的目录（之后不再重写，重写一次就多一份副本）和它覆盖的名字
    /// （含超出预算没列出来的）。之后才有的工作流是「新增」，见 [`Self::added_since_listing`]。
    frozen: Mutex<HashMap<PathBuf, (String, HashSet<String>)>>,
}

impl Workflows {
    pub fn list(&self) -> Vec<WorkflowRunSnap> {
        self.state.list()
    }

    pub fn catalog(&self) -> Vec<WorkflowInfo> {
        scan_catalog().into_iter().map(WorkflowInfo::from).collect()
    }

    /// 停掉一次运行中的 run。`needle` 可以是 run id，也可以是显示名。
    ///
    /// 返回被停掉的 run id；没有匹配的活跃 run 时返回 `None`。
    pub fn stop(&self, needle: &str) -> Option<String> {
        let run_id = self.state.resolve(needle)?;
        self.state.cancel(&run_id).then_some(run_id)
    }

    /// `cwd` 那个项目看得到的工作流（缓存；第一次用到这个目录才扫，扫到新项目补斜杠）。
    fn catalog_at(&self, cwd: &Path) -> Vec<WorkflowListing> {
        let (catalog, fresh) = {
            let mut catalogs = self.catalogs.lock().unwrap();
            let fresh = !catalogs.contains_key(cwd);
            let catalog = catalogs
                .entry(cwd.to_path_buf())
                .or_insert_with(|| scan_catalog_at(cwd))
                .clone();
            (catalog, fresh)
        };
        if fresh {
            self.sync_slash();
        }
        catalog
    }

    /// `cwd` 那个项目的工作流目录（第一次渲染后冻结）。
    pub(crate) fn listing_text_at(&self, cwd: &Path) -> String {
        if let Some((frozen, _)) = self.frozen.lock().unwrap().get(cwd) {
            return frozen.clone();
        }
        let window = self
            .ctx
            .get::<Sessions>(SESSIONS)
            .map(|s| s.usage().window)
            .filter(|w| *w > 0)
            .or_else(|| {
                self.ctx.get::<AppSettings>(SETTINGS).and_then(|s| {
                    s.catalog()
                        .into_iter()
                        .find(|m| m.id == s.model())
                        .and_then(|m| m.context_window)
                })
            })
            .unwrap_or(128_000);
        let catalog = self.catalog_at(cwd);
        let text = listing::render_listing(&catalog, listing::listing_budget_chars(window));
        let names = catalog.into_iter().map(|w| w.name).collect();
        self.frozen
            .lock()
            .unwrap()
            .entry(cwd.to_path_buf())
            .or_insert((text, names))
            .0
            .clone()
    }

    /// `cwd` 那个项目在那份冻结的目录之后才有的工作流，按目录顺序。目录还没冻结就是空的。
    /// 模型靠自带插件 `listings` 发的增量知道它们；告诉过没有，插件从历史里看。
    pub(crate) fn added_since_listing(&self, cwd: &Path) -> Vec<WorkflowListing> {
        let Some(names) = self
            .frozen
            .lock()
            .unwrap()
            .get(cwd)
            .map(|(_, names)| names.clone())
        else {
            return Vec::new();
        };
        self.catalog_at(cwd)
            .into_iter()
            .filter(|w| !names.contains(&w.name))
            .collect()
    }

    fn sync_slash(&self) {
        let Some(slash) = self.ctx.get::<Slash>(SLASH) else {
            return;
        };
        // 整次同步在 `extras` 这把锁里：两页同时重扫时，后到的不会拿旧目录盖掉新的，也不会
        // 丢掉对方登记的句柄。锁序 extras → catalogs；`Slash` 的登记 / 注销不回头碰这里。
        let mut extras = self.extras.lock().unwrap();
        // 斜杠表是全局的：列出所有扫过的项目里的工作流（同名按项目目录排序取第一个）。
        // 在别的项目里按 `/name` 会报找不到这个工作流。
        let catalog: Vec<WorkflowListing> = {
            let catalogs = self.catalogs.lock().unwrap();
            let mut roots: Vec<&PathBuf> = catalogs.keys().collect();
            roots.sort();
            let mut seen = HashSet::new();
            roots
                .into_iter()
                .flat_map(|root| catalogs[root].iter())
                .filter(|w| seen.insert(w.name.clone()))
                .cloned()
                .collect()
        };
        // 先注销上一轮登记的：`Disposable` 丢掉不会注销，只清句柄的话删掉的工作流一直留在
        // 斜杠表里，同名再登记撞上 duplicate 被跳过，描述也不更新。
        for old in extras.drain(..) {
            old.dispose_sync();
        }
        for workflow in catalog {
            if slash.is_builtin(&workflow.name) || workflow.name == "skills" {
                continue;
            }
            let entry = SlashEntry {
                command: workflow.name.clone(),
                description: workflow.description.clone(),
                kind: ExtraSlashKind::Tool,
                text: WORKFLOW_TOOL_NAME.into(),
                title: workflow.name.clone(),
                send: false,
            };
            if let Ok(d) = slash.register(entry) {
                extras.push(d);
            }
        }
    }

    /// 在工作流目录附近动过文件：重扫这个项目，补斜杠。模型那边不在这里说：自带插件
    /// `listings` 下一步开头从 `host.view("workflows")` 的 `added` 里看到新的，只补还没
    /// 告诉过的。
    fn notice_paths(&self, paths: &[PathBuf]) {
        if !paths.iter().any(|p| path_near_workflows(p)) {
            return;
        }
        let cwd = crate::session::cwd::current_cwd();
        let catalog = scan_catalog_at(&cwd);
        self.catalogs.lock().unwrap().insert(cwd, catalog);
        self.sync_slash();
    }
}

/// Public catalog row for tests and live-lookup.
#[derive(Clone, Debug)]
pub struct WorkflowInfo {
    pub name: String,
    pub description: String,
    pub when_to_use: Option<String>,
    pub source: &'static str,
    pub path: Option<String>,
}

impl From<WorkflowListing> for WorkflowInfo {
    fn from(w: WorkflowListing) -> Self {
        Self {
            name: w.name,
            description: w.description,
            when_to_use: w.when_to_use,
            source: w.source,
            path: w.path,
        }
    }
}

fn path_near_workflows(path: &Path) -> bool {
    let raw = path.to_string_lossy();
    if raw.contains(".dock/workflows") || raw.contains(".dock\\workflows") {
        return true;
    }
    let home = dock_base::config::dock_home();
    path.starts_with(home.join("workflows"))
        || path.starts_with(home.join("bundled").join("workflows"))
}

fn arguments_for(ctx: &Context, result: &ToolResult) -> String {
    let Some(sessions) = ctx.get::<Sessions>(SESSIONS) else {
        return String::new();
    };
    sessions
        .events()
        .into_iter()
        .rev()
        .find_map(|e| match e {
            LogEvent::ToolExecute { id, arguments, .. } if id == result.call_id => Some(arguments),
            _ => None,
        })
        .unwrap_or_default()
}

fn extract_paths_from_tool(name: &str, arguments: &str, content: &str) -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Ok(v) = serde_json::from_str::<serde_json::Value>(arguments) {
        walk_json_strings(&v, &mut out);
    }
    for prefix in ["updated ", "created ", "wrote "] {
        if let Some(rest) = content.lines().next().and_then(|l| l.strip_prefix(prefix)) {
            if !rest.starts_with("Error") {
                out.push(PathBuf::from(rest.trim()));
            }
        }
    }
    if matches!(name, "list_dir" | "glob" | "grep" | "read_file") {
        for line in content.lines().take(80) {
            let line = line.trim();
            if line.is_empty() || line.starts_with("Error") {
                continue;
            }
            let candidate = line.split(':').next().unwrap_or(line);
            if path_near_workflows(Path::new(candidate)) {
                out.push(PathBuf::from(candidate));
            }
        }
    }
    out.into_iter()
        .filter(|p| !p.as_os_str().is_empty())
        .collect()
}

fn walk_json_strings(v: &serde_json::Value, out: &mut Vec<PathBuf>) {
    match v {
        serde_json::Value::String(s) if !s.is_empty() => out.push(PathBuf::from(s)),
        serde_json::Value::Array(items) => {
            for item in items {
                walk_json_strings(item, out);
            }
        }
        serde_json::Value::Object(map) => {
            for val in map.values() {
                walk_json_strings(val, out);
            }
        }
        _ => {}
    }
}

const DESC: &str = "启动工作流：一段 Rhai 脚本，把子代理编排成一次后台运行。\
source 只能有一个：已注册 name、内联 script、script_path。\
可选 args（绑到脚本 args）和 agent_budget（子代理调用上限，默认 128，最大 1024）。\
调用立即返回；进度看 /workflow runs，完成后会自动汇报，不要轮询 job。\
**动手写或改脚本之前先读 `dock-harness` 技能的 references/workflows.md**：脚本形状、host API、\
方言规则、保存位置和 dock 的限制都在那儿。\
validate_only: true 只做冒烟检查（元数据、编译、一条 canned-host 路径），不证明每个分支或真实工具可用。\
停一次在跑的 run 让用户走 /workflow stop <name>。";

const PARAMS: &str = r#"{"type":"object","properties":{"source":{"description":"Exactly one workflow source.","oneOf":[{"type":"object","required":["type","name"],"properties":{"type":{"const":"name"},"name":{"type":"string"}}},{"type":"object","required":["type","script"],"properties":{"type":{"const":"script"},"script":{"type":"string"}}},{"type":"object","required":["type","script_path"],"properties":{"type":{"const":"script_path"},"script_path":{"type":"string"}}}]},"agent_budget":{"type":"integer","minimum":1,"maximum":1024},"args":{},"validate_only":{"type":"boolean"}},"required":[]}"#;

/// 历史里那份工作流目录的开头。结构化标记：会话里要认出「哪一条 reminder 是
/// 目录副本」才谈得上判断该不该重注（压缩抹掉旧副本、`/resume` 回放旧版）。
const LISTING_MARKER: &str = "<system-reminder>\n可用工作流";
/// 切换预设后旧目录还在历史里，补一句让它失效，免得模型照着调一颗已经不存在的工具。
const RETRACT_MARKER: &str = "<system-reminder>\n工作流目录不再适用";
/// 目录发出之后才有的工作流（自带插件 `listings` 发的增量）的开头。不能以上面两个标记开头。
const ADDED_MARKER: &str = "<system-reminder>\n新增工作流";

/// 本会话实际注入的那份目录（`/context` 用它报「已计入消息」）。最近一条是撤回说明
/// 时算没有。
pub(crate) fn injected_copy(exec: &Context) -> Option<String> {
    crate::prompt::items::latest_with_markers(
        &exec.get::<Sessions>(SESSIONS)?.model_history(),
        &[LISTING_MARKER, RETRACT_MARKER],
    )
    .filter(|t| t.starts_with(LISTING_MARKER))
}

/// `host.view("workflows")`（docs/HARNESS-POLICY.md 第 4 节）：`allowed` = 这一页叫得动
/// `workflow`（主会话，或 `listings: true` 的子代理）；`body` = 这一页项目的目录（含包裹，
/// 首帧冻结；`null` = 目录为空或没挂目录服务）；`retract` = 叫不动时撤回旧目录的那句；
/// `markers` = 认副本用的两个开头（目录 / 撤回）。
///
/// 目录冻结之后才有的工作流在 `added`：每条 `name`、`row`（同目录的写法）、`brief`（只剩
/// 名字）；`added_head` 是增量的开头（以 `added_marker` 开头），`budget` 是一条增量能占的
/// 字数。放哪、怎么重发、告诉过没有是自带插件 `listings` 的策略。
pub(crate) fn view(exec: &Context) -> Option<serde_json::Value> {
    let allowed = wants_listing(exec, WORKFLOW_TOOL_NAME);
    let cwd = crate::session::cwd::session_cwd(exec);
    // 叫不动就不算：目录首帧冻结，不能在不发它的时候先冻上。
    let workflows = allowed.then(|| exec.get::<Workflows>(WORKFLOWS)).flatten();
    let body = workflows
        .as_ref()
        .map(|w| w.listing_text_at(&cwd))
        .filter(|listing| !listing.trim().is_empty())
        .map(|listing| format!("<system-reminder>\n{listing}</system-reminder>"));
    // 先拿目录（第一次会冻结），再算冻结之后多出来的。
    let added: Vec<serde_json::Value> = workflows
        .map(|w| w.added_since_listing(&cwd))
        .unwrap_or_default()
        .iter()
        .map(|workflow| {
            let (row, brief) = crate::prompt::listing::entry_rows(workflow);
            serde_json::json!({ "name": workflow.name, "row": row, "brief": brief })
        })
        .collect();
    Some(serde_json::json!({
        "allowed": allowed,
        "body": body,
        "retract": format!(
            "{RETRACT_MARKER}：当前预设调不动 `workflow`，上面那份清单照着调会被拒绝。\n</system-reminder>"
        ),
        "markers": [LISTING_MARKER, RETRACT_MARKER],
        "added": added,
        "added_marker": ADDED_MARKER,
        "added_head": format!(
            "{ADDED_MARKER}（目录发出之后才有；用 `/name` 或 `workflow` 工具按注册名启动）：\n\n"
        ),
        "budget": crate::prompt::listing::budget_on(exec),
    }))
}

pub fn tool_workflow() -> Plugin {
    plugin("tool-workflow", Inject::from([TOOLS]), |ctx, _: &()| {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let state = Arc::new(drain::WorkflowState::new());
        {
            let ctx = ctx.clone();
            state.set_on_change(Arc::new(move |run_id: &str| {
                ctx.emit(
                    WORKFLOW_CHANGED,
                    WorkflowChanged {
                        run_id: run_id.into(),
                    },
                );
            }));
        }
        {
            let state = state.clone();
            let ctx = ctx.clone();
            tokio::spawn(drain::drain_loop_with_ctx(state, ctx, rx));
        }
        let handle = Workflows {
            ctx: ctx.clone(),
            state,
            handle: WorkflowLaunchHandle(tx),
            extras: Mutex::new(Vec::new()),
            // 启动目录那份挂载时就扫（斜杠表要有内置和这个项目的），其余项目第一次用到时扫。
            catalogs: Mutex::new(HashMap::from([(
                crate::session::cwd::current_cwd(),
                scan_catalog(),
            )])),
            frozen: Mutex::new(HashMap::new()),
        };
        handle.sync_slash();
        let provided = ctx.provide(WORKFLOWS, handle)?;
        let ctx_exec = ctx.clone();
        let _ = ctx.on_waterfall(TOOLS_EXECUTE, move |result: ToolResult, args| {
            let result = args.next::<ToolResult>().unwrap_or(result);
            if let Some(wf) = ctx_exec.get::<Workflows>(WORKFLOWS) {
                let call_args = arguments_for(&ctx_exec, &result);
                let paths = extract_paths_from_tool(&result.name, &call_args, &result.content);
                if !paths.is_empty() {
                    wf.notice_paths(&paths);
                }
            }
            result
        });
        let tools = ctx.require::<Tools>(TOOLS)?;
        let body: ToolBody = {
            let ctx = ctx.clone();
            std::sync::Arc::new(move |call| {
                let ctx = ctx.clone();
                Box::pin(async move { run_workflow_tool(&ctx, call).await })
            })
        };
        own_registered(
            ctx,
            // 内置预设把它设成按需（`on_demand_tools`）。listing 认 `use_tool` 可达，
            // 见 `Tools::reachable_on`。
            vec![tools.register(
                ToolSpec {
                    name: WORKFLOW_TOOL_NAME.into(),
                    description: DESC.into(),
                    parameters_json: PARAMS.into(),
                },
                body,
            )?],
        )?;
        Ok(Some(provided))
    })
}

/// Copied from Grok `WorkflowTool::run` (handle → oneshot ack → render).
async fn run_workflow_tool(ctx: &cordis::Context, call: ToolCall) -> ToolResult {
    // 子代理不许再起工作流。宽口径角色（`general-purpose`）的工具集里就有
    // `workflow`，而 workflow 的子代理默认就是这个角色——不挡的话每一层都能拿
    // 到一份全新的 `agent_budget` 与一个全新的并发池，run 级预算正好管不住。
    let depth = crate::tools::task::current_depth();
    if depth > 0 {
        return tool_result(
            call,
            format!(
                "Error: workflow_depth_exceeded: 子代理不能再启动工作流（当前深度 {depth}）。\
                 把需要的工作交给这一层完成，或让主代理另起一条工作流。"
            ),
        );
    }
    let input: WorkflowToolInput = match serde_json::from_str(&call.arguments) {
        Ok(v) => v,
        Err(e) => return tool_result(call, format!("Error: workflow_invalid_input: {e}")),
    };
    let Some(wf) = ctx.get::<Workflows>(WORKFLOWS) else {
        return tool_result(
            call,
            "Error: workflow_not_available: workflows is not mounted",
        );
    };
    let (ack_tx, ack_rx) = tokio::sync::oneshot::channel();
    if wf
        .handle
        .0
        .send((
            grok_tool::WorkflowLaunchRequest {
                input,
                cwd: crate::session::cwd::current_cwd(),
                page: crate::tools::registry::exec_ctx(),
                tool_call_id: Some(call.id.clone()),
            },
            ack_tx,
        ))
        .is_err()
    {
        return tool_result(
            call,
            "Error: workflow_channel_closed: the session may be shutting down",
        );
    }
    match ack_rx.await {
        Ok(ack) => match render_ack(ack) {
            Ok(out) => tool_result(
                call,
                serde_json::to_string_pretty(&out).unwrap_or(out.message),
            ),
            Err((code, detail)) => tool_result(call, format!("Error: {code}: {detail}")),
        },
        Err(_) => tool_result(
            call,
            "Error: workflow_launch_no_ack: the session dropped the launch channel before answering",
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::slash::slash;
    use crate::names::STEP_START;
    use dock_base::types::{StepStart, ORDER_STEP_START_WORKFLOWS};

    #[test]
    fn catalog_includes_builtin_scripts() {
        let rows = workflow_catalog(None);
        let research = rows.iter().find(|row| row.info.name == "deep-research");
        assert!(research.is_some(), "内置 deep-research 应该在目录里");
        assert!(
            research.unwrap().script.contains("phase(\"拆问题\")"),
            "目录要带上整段脚本"
        );
    }

    /// 子代理不许再起工作流。
    ///
    /// 宽口径角色（`general-purpose`）的工具集里就有 `workflow`，而 workflow 的
    /// 子代理默认就是这个角色；不挡的话每一层拿一份全新的 `agent_budget` 和一个
    /// 全新的并发池，run 级预算管不住。
    #[tokio::test]
    async fn a_subagent_cannot_launch_another_workflow() {
        let dir = tempfile::tempdir().unwrap();
        let _env = env_in(dir.path());
        let ctx = Context::new();
        mount_workflows(&ctx).await;
        let call = || ToolCall {
            id: "nested".into(),
            name: WORKFLOW_TOOL_NAME.into(),
            arguments: r#"{"source":{"type":"name","name":"deep-research"}}"#.into(),
        };

        let nested = crate::tools::task::DEPTH
            .scope(1, run_workflow_tool(&ctx, call()))
            .await;
        assert!(
            nested.content.contains("workflow_depth_exceeded"),
            "{}",
            nested.content
        );

        // 主会话（depth 0）不受影响。
        let top = run_workflow_tool(&ctx, call()).await;
        assert!(
            !top.content.contains("workflow_depth_exceeded"),
            "{}",
            top.content
        );
    }

    use crate::names::AGENT_PRESETS;
    use crate::prompt::context_usage::{occupancy_detail, snapshot_context, OccupancyKind};
    /// `DOCK_HOME` 指向临时目录 + 切 cwd，退出时还原（进程级状态由 test_env 串行化）。
    fn env_in(dir: &std::path::Path) -> dock_base::test_env::EnvScope {
        std::fs::create_dir_all(dir.join("dock-home")).unwrap();
        dock_base::test_env::scoped()
            .cwd(dir)
            .set("DOCK_HOME", dir.join("dock-home"))
    }

    fn script(name: &str, desc: &str) -> String {
        format!("let meta = #{{ name: \"{name}\", description: \"{desc}\" }};\ncomplete(\"ok\");")
    }

    async fn mount_workflows(ctx: &Context) {
        crate::install_without_llm(ctx).await.unwrap();
        ctx.plugin(slash(), ()).unwrap().wait().await.unwrap();
        // `workflow` 按需加载：listing 要看得到 `use_tool` 才算叫得动它。
        ctx.plugin(crate::tools::mcp::mcp_client(), ())
            .unwrap()
            .wait()
            .await
            .unwrap();
        ctx.plugin(tool_workflow(), ())
            .unwrap()
            .wait()
            .await
            .unwrap();
        // 目录怎么进对话是自带插件 `listings` 的策略。
        crate::install_policies(ctx).await.unwrap();
    }

    /// 工作流目录排在技能之后、子代理名册之前。
    #[test]
    fn catalog_reminder_sits_after_skills_before_roster() {
        const { assert!(ORDER_STEP_START_WORKFLOWS > dock_base::types::ORDER_STEP_START_SKILLS) };
        const { assert!(ORDER_STEP_START_WORKFLOWS < dock_base::types::ORDER_STEP_START_ROSTER) };
    }

    #[tokio::test]
    async fn builtin_deep_research_is_a_slash_extra() {
        let dir = tempfile::tempdir().unwrap();
        let _env = env_in(dir.path());
        let ctx = cordis::Context::new();
        mount_workflows(&ctx).await;
        let extras = ctx.get::<Slash>(SLASH).unwrap().list();
        let extra = extras
            .iter()
            .find(|e| e.command == "deep-research")
            .expect("deep-research extra");
        assert_eq!(extra.kind, ExtraSlashKind::Tool);
        assert_eq!(extra.text, WORKFLOW_TOOL_NAME);
        assert!(!extras.iter().any(|e| e.command == "workflow"));
        let catalog = ctx.get::<Workflows>(WORKFLOWS).unwrap().catalog();
        assert!(catalog.iter().any(|w| w.name == "deep-research"));
    }

    #[tokio::test]
    async fn project_custom_workflow_registers_extra() {
        let dir = tempfile::tempdir().unwrap();
        let wf_dir = dir.path().join(".dock").join("workflows");
        std::fs::create_dir_all(&wf_dir).unwrap();
        std::fs::write(
            wf_dir.join("review-pr.rhai"),
            script("review-pr", "Review a PR."),
        )
        .unwrap();
        let _env = env_in(dir.path());
        let ctx = cordis::Context::new();
        mount_workflows(&ctx).await;
        let extras = ctx.get::<Slash>(SLASH).unwrap().list();
        assert!(
            extras
                .iter()
                .any(|e| e.command == "review-pr" && e.kind == ExtraSlashKind::Tool),
            "{extras:?}"
        );
    }

    #[tokio::test]
    async fn reserved_workflow_filename_is_not_an_extra() {
        let dir = tempfile::tempdir().unwrap();
        let wf_dir = dir.path().join(".dock").join("workflows");
        std::fs::create_dir_all(&wf_dir).unwrap();
        std::fs::write(
            wf_dir.join("help.rhai"),
            script("help", "Must not shadow /help."),
        )
        .unwrap();
        let _env = env_in(dir.path());
        let ctx = cordis::Context::new();
        mount_workflows(&ctx).await;
        let extras = ctx.get::<Slash>(SLASH).unwrap().list();
        assert!(!extras.iter().any(|e| e.command == "help"));
        assert!(!extras.iter().any(|e| e.command == "workflow"));
    }

    #[tokio::test]
    async fn catalog_rides_a_reminder_and_occupancy_counts_messages() {
        let dir = tempfile::tempdir().unwrap();
        let _env = env_in(dir.path());
        let ctx = cordis::Context::new();
        mount_workflows(&ctx).await;
        let assembled = ctx
            .get::<crate::prompt::assemble::SystemPrompt>(crate::names::SYSTEM_PROMPT)
            .unwrap()
            .assemble();
        assert!(
            !assembled.contains("可用工作流"),
            "目录走 reminder，不再进系统提示: {assembled}"
        );
        let start = StepStart::new(0, crate::session::log::ROOT_IDENTITY);
        let seed = start.clone();
        let reminders = ctx
            .waterfall(STEP_START, start, move || seed)
            .into_reminders();
        let catalog = reminders
            .iter()
            .find(|t| t.contains("可用工作流"))
            .expect("工作流目录 reminder")
            .clone();
        assert!(catalog.starts_with("<system-reminder>"), "{catalog}");
        assert!(catalog.contains("deep-research"), "{catalog}");
        // 模拟循环把这条 reminder 写进历史；`/context` 报的是实际注入的这份。
        ctx.require::<Sessions>(SESSIONS)
            .unwrap()
            .append(LogEvent::SystemReminder(catalog));
        let snap = snapshot_context(&ctx);
        let extra = snap
            .categories
            .iter()
            .find(|c| c.label == "工作流")
            .expect("工作流 legend");
        assert!(extra.tokens > 0);
        assert!(
            extra
                .detail
                .as_deref()
                .is_some_and(|d| d.contains("已计入消息")),
            "{extra:?}"
        );
        assert_eq!(
            snap.used,
            snap.system_prompt_tokens
                .saturating_add(snap.message_tokens)
                .saturating_add(snap.tool_definitions_tokens)
        );
        let detail = occupancy_detail(&ctx, OccupancyKind::Workflows);
        assert_eq!(detail.kind, OccupancyKind::Workflows);
        assert!(
            detail
                .groups
                .iter()
                .flat_map(|g| &g.rows)
                .any(|r| r.label == "deep-research"),
            "{detail:?}"
        );
    }

    /// 像循环那样跑一步 step-start，把这一步会落的提醒写进 `exec` 的会话，回它们。
    fn step(exec: &Context) -> Vec<String> {
        let got = crate::prompt::items::step_start_reminders(exec, 1);
        let sessions = exec.require::<Sessions>(SESSIONS).unwrap();
        for text in &got {
            sessions.append(LogEvent::SystemReminder(text.clone()));
        }
        got
    }

    fn added_only(got: Vec<String>) -> Vec<String> {
        got.into_iter()
            .filter(|t| t.starts_with(ADDED_MARKER))
            .collect()
    }

    /// 中途发现的工作流：目录不重写，下一步发一条「新增工作流」增量，只发一次；压缩吃掉了
    /// 就补；别的页也知道（以前只写进第 1 页）。
    #[tokio::test]
    async fn tools_execute_discovers_new_workflow() {
        let dir = tempfile::tempdir().unwrap();
        let _env = env_in(dir.path());
        let ctx = cordis::Context::new();
        mount_workflows(&ctx).await;
        let first = step(&ctx);
        assert!(
            first.iter().any(|t| t.starts_with(LISTING_MARKER)),
            "{first:?}"
        );
        let wf_dir = dir.path().join(".dock").join("workflows");
        std::fs::create_dir_all(&wf_dir).unwrap();
        let path = wf_dir.join("late-flow.rhai");
        std::fs::write(&path, script("late-flow", "Discovered mid session.")).unwrap();
        let result = ToolResult {
            call_id: "w1".into(),
            name: "write_file".into(),
            content: format!("created {}", path.display()),
            ..Default::default()
        };
        ctx.waterfall(TOOLS_EXECUTE, result.clone(), move || result);
        let extras = ctx.get::<Slash>(SLASH).unwrap().list();
        assert!(
            extras.iter().any(|e| e.command == "late-flow"),
            "{extras:?}"
        );

        let next = step(&ctx);
        let added = added_only(next.clone());
        assert_eq!(added.len(), 1, "{next:?}");
        assert!(
            added[0].contains("- `late-flow` — Discovered mid session.\n"),
            "{}",
            added[0]
        );
        assert!(
            !added[0].contains("deep-research"),
            "目录里有的不重发：{}",
            added[0]
        );
        assert!(
            !next.iter().any(|t| t.starts_with(LISTING_MARKER)),
            "目录不重写：{next:?}"
        );
        assert!(added_only(step(&ctx)).is_empty(), "告诉过就不再发");

        let sessions = ctx.require::<Sessions>(SESSIONS).unwrap();
        sessions.replace_compacted(vec![LogEvent::SystemReminder("summary".into())]);
        let added = added_only(step(&ctx));
        assert!(
            added.len() == 1 && added[0].contains("late-flow"),
            "压缩后补：{added:?}"
        );

        let page = ctx.isolate("sessions");
        page.provide(SESSIONS, Sessions::tab(page.clone(), 2))
            .unwrap();
        let other = added_only(step(&page));
        assert!(
            other.len() == 1 && other[0].contains("late-flow"),
            "别的页也知道：{other:?}"
        );
    }

    /// 回归：斜杠表只扫当前目录，只经视图第一次扫到的项目登不上斜杠；而且重扫时只丢掉旧
    /// 句柄（`Disposable` 丢掉不会注销），删掉的工作流一直留在斜杠表里，描述改了也不更新
    /// （同名再登记撞 duplicate 被跳过）。现在斜杠表列所有扫过的项目，重扫先注销再登。
    #[tokio::test]
    async fn slash_extras_cover_every_project_seen() {
        let dir = tempfile::tempdir().unwrap();
        let _env = env_in(dir.path());
        let ctx = cordis::Context::new();
        mount_workflows(&ctx).await;
        let project = |name: &str, flow: &str| {
            let root = dir.path().join(name);
            let wf_dir = root.join(".dock").join("workflows");
            std::fs::create_dir_all(&wf_dir).unwrap();
            let path = wf_dir.join(format!("{flow}.rhai"));
            std::fs::write(&path, script(flow, "A project workflow.")).unwrap();
            (root, path)
        };
        let page = |root: &std::path::Path, index: usize| {
            let page = ctx.isolate("sessions");
            let sessions = Sessions::tab(page.clone(), index);
            sessions.pin_workspace_cwd(root);
            page.provide(SESSIONS, sessions).unwrap();
            page
        };
        // 在某一页的工具调用里写了工作流文件（tools/execute 在那一页的 exec ctx 里跑）。
        let wrote = |page: &Context, path: &std::path::Path| {
            let result = ToolResult {
                call_id: "w".into(),
                name: "write_file".into(),
                content: format!("created {}", path.display()),
                ..Default::default()
            };
            crate::tools::registry::with_exec_ctx(page, || {
                ctx.waterfall(TOOLS_EXECUTE, result.clone(), move || result)
            });
        };
        let commands = || -> Vec<String> {
            ctx.get::<Slash>(SLASH)
                .unwrap()
                .list()
                .into_iter()
                .map(|e| e.command)
                .collect()
        };

        let (a_root, a_flow) = project("a", "a-flow");
        let a = page(&a_root, 2);
        wrote(&a, &a_flow);
        assert!(
            commands().contains(&"a-flow".to_string()),
            "{:?}",
            commands()
        );

        let (b_root, b_flow) = project("b", "b-flow");
        let b = page(&b_root, 3);
        wrote(&b, &b_flow);
        let now = commands();
        assert!(now.contains(&"b-flow".to_string()), "{now:?}");
        assert!(
            now.contains(&"a-flow".to_string()),
            "B 页重扫不该注销 A 项目的斜杠：{now:?}"
        );

        // 只经视图第一次扫到的项目（那一页开始第一步），斜杠也登上。
        let (c_root, _) = project("c", "c-flow");
        let c = page(&c_root, 4);
        step(&c);
        let now = commands();
        assert!(now.contains(&"c-flow".to_string()), "{now:?}");
        assert!(
            now.contains(&"a-flow".to_string()) && now.contains(&"b-flow".to_string()),
            "{now:?}"
        );
        assert!(
            now.contains(&"deep-research".to_string()),
            "内置的还在：{now:?}"
        );

        // A 项目删掉 a-flow、B 项目改了 b-flow 的描述：重扫之后斜杠表跟着变。
        std::fs::remove_file(&a_flow).unwrap();
        wrote(&a, &a_flow);
        std::fs::write(&b_flow, script("b-flow", "Rewritten description.")).unwrap();
        wrote(&b, &b_flow);
        let entries = ctx.get::<Slash>(SLASH).unwrap().list();
        assert!(
            !entries.iter().any(|e| e.command == "a-flow"),
            "删掉的工作流要从斜杠表里下去：{entries:?}"
        );
        let b_entry = entries.iter().find(|e| e.command == "b-flow").unwrap();
        assert_eq!(b_entry.description, "Rewritten description.");
        assert!(entries.iter().any(|e| e.command == "c-flow"), "{entries:?}");
    }

    #[test]
    fn extra_tool_arguments_build_named_source() {
        let entry = SlashEntry {
            command: "deep-research".into(),
            description: "d".into(),
            kind: ExtraSlashKind::Tool,
            text: WORKFLOW_TOOL_NAME.into(),
            title: "deep-research".into(),
            send: false,
        };
        let json = extra_tool_slash_arguments(&entry, "why rust").unwrap();
        let v: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(v["source"]["name"], "deep-research");
        assert_eq!(v["args"]["query"], "why rust");
        let other = SlashEntry {
            command: "test".into(),
            description: "d".into(),
            kind: ExtraSlashKind::Tool,
            text: "dyn_echo".into(),
            title: String::new(),
            send: false,
        };
        assert_eq!(extra_tool_slash_arguments(&other, "").unwrap(), "{}");
    }

    fn catalog_reminder(exec: &Context, identity: &str) -> Option<String> {
        let start = StepStart::new(0, identity);
        let seed = start.clone();
        // 和循环一样：各插件排条目，再由内核对照这一页的历史解析（去重在那里）。
        crate::tools::registry::with_exec_ctx(exec, || {
            let items = exec.waterfall(STEP_START, start, move || seed).into_items();
            let sessions = exec.get::<Sessions>(SESSIONS)?;
            let (pre, tail) = crate::prompt::items::resolve(&sessions, items);
            pre.into_iter()
                .chain(tail)
                .find(|text| text.starts_with(LISTING_MARKER) || text.starts_with(RETRACT_MARKER))
        })
    }

    /// 目录 reminder 只发一次；压缩抹掉旧副本后重注。
    #[tokio::test]
    async fn catalog_injects_once_and_again_after_compaction() {
        let dir = tempfile::tempdir().unwrap();
        let _env = env_in(dir.path());
        let ctx = cordis::Context::new();
        mount_workflows(&ctx).await;
        let first = catalog_reminder(&ctx, crate::session::log::ROOT_IDENTITY).expect("first");
        let sessions = ctx.require::<Sessions>(SESSIONS).unwrap();
        sessions.append(LogEvent::SystemReminder(first));
        assert!(
            catalog_reminder(&ctx, crate::session::log::ROOT_IDENTITY).is_none(),
            "历史里已有就不再注入"
        );
        sessions.replace_compacted(vec![LogEvent::SystemReminder("summary".into())]);
        assert!(
            catalog_reminder(&ctx, crate::session::log::ROOT_IDENTITY).is_some(),
            "压缩后要重注"
        );
    }

    /// 子代理默认不带目录；`agents/<type>.yml` 开了 `listings: true` 才带。
    #[tokio::test]
    async fn child_catalog_is_opt_in() {
        let dir = tempfile::tempdir().unwrap();
        let _env = env_in(dir.path());
        let root = cordis::Context::new();
        mount_workflows(&root).await;

        let child = root.isolate("sessions").isolate("agentPresets");
        child
            .provide(SESSIONS, Sessions::isolated_as(child.clone(), "child-1"))
            .unwrap();
        assert!(
            catalog_reminder(&child, "child-1").is_none(),
            "子代理默认不带目录"
        );

        let mut wide = crate::agent::presets::SubagentDef {
            name: "通用".into(),
            listings: true,
            ..Default::default()
        };
        wide.tools = Some(vec![WORKFLOW_TOOL_NAME.into(), "use_tool".into()]);
        child
            .provide(
                AGENT_PRESETS,
                crate::agent::presets::AgentPresets::overlay(wide.to_preset("general-purpose")),
            )
            .unwrap();
        assert!(
            catalog_reminder(&child, "child-1").is_some(),
            "listings: true 才带"
        );
    }

    /// 切到调不动 `workflow` 的预设：补一句「目录不再适用」，且只补一次。
    #[tokio::test]
    async fn preset_without_workflow_retracts_the_catalog() {
        let dir = tempfile::tempdir().unwrap();
        let _env = env_in(dir.path());
        let ctx = cordis::Context::new();
        mount_workflows(&ctx).await;
        let first = catalog_reminder(&ctx, crate::session::log::ROOT_IDENTITY).expect("first");
        let sessions = ctx.require::<Sessions>(SESSIONS).unwrap();
        sessions.append(LogEvent::SystemReminder(first));

        let mut narrow = crate::agent::presets::AgentPreset::new("narrow");
        narrow.tools = Some(vec!["read_file".into()]);
        ctx.provide(
            AGENT_PRESETS,
            crate::agent::presets::AgentPresets::overlay(narrow),
        )
        .unwrap();

        let retract =
            catalog_reminder(&ctx, crate::session::log::ROOT_IDENTITY).expect("retraction");
        assert!(retract.contains("工作流目录不再适用"), "{retract}");
        sessions.append(LogEvent::SystemReminder(retract));
        assert!(
            catalog_reminder(&ctx, crate::session::log::ROOT_IDENTITY).is_none(),
            "停用说明只发一次"
        );
    }
}
