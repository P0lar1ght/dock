//! `workflow/*`：一个线程起的工作流 run。只认起它的那一页（`threadId`），别的线程
//! 拿着 run id 也查不到、停不了。run 只在内存里，Dock 重启后没有。

use serde_json::{json, Value};

use dock_spine::{Workflows, WORKFLOWS};

use crate::handle::GatewayHandle;
use crate::protocol::RpcError;
use crate::threads;
use crate::workflows;

/// `workflow/catalog { cwd? }` → `{ workflows: [{ name, description, whenToUse, source, path, script }] }`。
/// 不看会话。`cwd` 是绝对路径时，把这个项目的 `.dock/workflows` 也算进去。
pub fn catalog(params: Value) -> Result<Value, RpcError> {
    let cwd = match params.get("cwd").and_then(Value::as_str).map(str::trim) {
        Some("") | None => None,
        Some(raw) => {
            let path = std::path::PathBuf::from(raw);
            if !path.is_absolute() {
                return Err(RpcError::invalid_params("cwd 要是绝对路径"));
            }
            Some(path)
        }
    };
    let workflows: Vec<Value> = dock_spine::workflow_catalog(cwd.as_deref())
        .into_iter()
        .map(|entry| {
            json!({
                "name": entry.info.name,
                "description": entry.info.description,
                "whenToUse": entry.info.when_to_use,
                "source": entry.info.source,
                "path": entry.info.path,
                "script": entry.script,
            })
        })
        .collect();
    Ok(json!({ "workflows": workflows }))
}

/// `rhai/outline { script }` → `{ meta, nodes, tools }`。用 Rhai 语法树，不执行脚本。
pub fn outline(params: Value) -> Result<Value, RpcError> {
    let script = params
        .get("script")
        .and_then(Value::as_str)
        .ok_or_else(|| RpcError::invalid_params("script 不能为空"))?;
    dock_scripting::outline_script(script).map_err(RpcError::invalid_params)
}

/// 脚本里缺的展示说明（同一套语法树分析）。`dock check workflow` 用它告诉写脚本的人补哪里。
pub fn display_hints(script: &str) -> Vec<String> {
    dock_scripting::display_hints(script).unwrap_or_default()
}

/// `workflow/outline { threadId, runId }` → `{ meta, nodes, tools }`：这条 run 启动时那份脚本的
/// 流程图（同 `rhai/outline`）。只认起它的那一页。
pub fn run_outline(gateway: &GatewayHandle, params: Value) -> Result<Value, RpcError> {
    let page = threads::resolve_param(gateway, &params)?;
    let run_id = params
        .get("runId")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| RpcError::invalid_params("runId 不能为空"))?;
    let run = workflows::run(gateway.ctx(), run_id)
        .filter(|r| r.page == page.identity)
        .ok_or_else(|| RpcError::app("not_found", format!("这个线程没有工作流 {run_id}")))?;
    dock_scripting::outline_script(&run.script).map_err(|e| RpcError::app("invalid_script", e))
}

/// `workflow/list { threadId }` → `{ runs }`，先起的在前。
pub fn list(gateway: &GatewayHandle, params: Value) -> Result<Value, RpcError> {
    let page = threads::resolve_param(gateway, &params)?;
    let runs: Vec<Value> = workflows::runs_of(gateway.ctx(), &page.identity)
        .iter()
        .map(workflows::info)
        .collect();
    Ok(json!({ "runs": runs }))
}

/// `workflow/stop { threadId, runId }`：停下一条在跑的 run（连同它派的子代理）。
/// 已经结束的什么都不做（`stopped: false`）。
pub fn stop(gateway: &GatewayHandle, params: Value) -> Result<Value, RpcError> {
    let page = threads::resolve_param(gateway, &params)?;
    let run_id = params
        .get("runId")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| RpcError::invalid_params("runId 不能为空"))?;
    let run = workflows::run(gateway.ctx(), run_id)
        .filter(|r| r.page == page.identity)
        .ok_or_else(|| RpcError::app("not_found", format!("这个线程没有工作流 {run_id}")))?;
    let wf = gateway
        .ctx()
        .get::<Workflows>(WORKFLOWS)
        .ok_or_else(|| RpcError::app("unavailable", "workflows service is not mounted"))?;
    let stopped = wf.stop(&run.run_id).is_some();
    Ok(json!({ "ok": true, "stopped": stopped }))
}
