//! `job/*`：一个线程的后台任务（后台 bash、转入后台的命令、`monitor`），含它派的子代理
//! 起的。只认那一页（`threadId`），别的线程拿着任务 id 也查不到、停不了。任务只在内存里，
//! Dock 重启后没有。

use serde_json::{json, Value};

use cordis_spine::{JobInfo, Jobs, JOBS};

use crate::handle::GatewayHandle;
use crate::jobs;
use crate::protocol::RpcError;
use crate::threads::{self, Page};

/// `job/list { threadId }` → `{ jobs }`，先起的在前（在跑的和这次 Dock 里已经结束的）。
pub fn list(gateway: &GatewayHandle, params: Value) -> Result<Value, RpcError> {
    let page = threads::resolve_param(gateway, &params)?;
    let list: Vec<Value> = jobs::jobs_of(gateway.ctx(), &page.identity)
        .iter()
        .map(jobs::info)
        .collect();
    Ok(json!({ "jobs": list }))
}

/// `job/output { threadId, jobId, maxBytes? }` → `{ output, truncated, totalBytes, job }`。
/// 输出太长时回结尾的 `maxBytes`（默认 256KB），`truncated` 置真。
pub fn output(gateway: &GatewayHandle, params: Value) -> Result<Value, RpcError> {
    let (_, info) = resolve(gateway, &params)?;
    let max = params
        .get("maxBytes")
        .and_then(Value::as_u64)
        .map(|n| (n as usize).clamp(1024, 4 * jobs::OUTPUT_BYTES))
        .unwrap_or(jobs::OUTPUT_BYTES);
    let (text, truncated, total) =
        jobs::output(&*service(gateway)?, &info.id, max).unwrap_or_default();
    Ok(json!({
        "output": text,
        "truncated": truncated,
        "totalBytes": total,
        "job": jobs::info(&info),
    }))
}

/// `job/kill { threadId, jobId }`：停下一条在跑的任务。已经结束的什么都不做
/// （`stopped: false`）。停下之后照常推一条 `job/updated`。
pub async fn kill(gateway: &GatewayHandle, params: Value) -> Result<Value, RpcError> {
    let (_, info) = resolve(gateway, &params)?;
    if info.done {
        return Ok(json!({ "ok": true, "stopped": false }));
    }
    service(gateway)?.kill(&info.id).await;
    Ok(json!({ "ok": true, "stopped": true }))
}

fn service(gateway: &GatewayHandle) -> Result<std::sync::Arc<Jobs>, RpcError> {
    gateway
        .ctx()
        .get::<Jobs>(JOBS)
        .ok_or_else(|| RpcError::app("unavailable", "jobs service is not mounted"))
}

/// 参数里的线程和 `jobId`：任务得归这一页。
fn resolve(gateway: &GatewayHandle, params: &Value) -> Result<(Page, JobInfo), RpcError> {
    let page = threads::resolve_param(gateway, params)?;
    let job_id = params
        .get("jobId")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| RpcError::invalid_params("jobId 不能为空"))?;
    let info = gateway
        .ctx()
        .get::<Jobs>(JOBS)
        .and_then(|j| j.info(job_id))
        .filter(|info| {
            !info.foreground
                && jobs::page_of(gateway.ctx(), info).as_deref() == Some(&*page.identity)
        })
        .ok_or_else(|| RpcError::app("not_found", format!("这个线程没有后台任务 {job_id}")))?;
    Ok((page, info))
}
