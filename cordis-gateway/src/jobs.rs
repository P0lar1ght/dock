//! 后台任务投影：`job/updated` / `job/list` 里一条任务的样子。
//!
//! 任务表（`"jobs"`）整个进程一份，每条记着起它的那一页（`JobInfo::owner`）：主会话
//! 起的是页身份（`main` / `main#N`），子代理起的是子代理的 id，归到派那个子代理的那一页。
//! 只列后台任务（后台 bash、转入后台的命令、`monitor`）；还挡着这一轮的前台命令在工具卡上，
//! 不列。任务只活在 Dock 的内存里，Dock 重启后没有。

use std::time::{SystemTime, UNIX_EPOCH};

use cordis::Context;
use cordis_base::types::is_main_identity;
use cordis_spine::{JobEnd, JobInfo, Jobs, Subagents, JOBS, SUBAGENTS};
use serde_json::{json, Value};

/// `job/output` 默认最多回这么多字节（取结尾：失败原因和汇总几乎总在最后）。
pub const OUTPUT_BYTES: usize = 256 * 1024;

/// 这条任务归哪一页：主会话起的就是那一页；子代理起的归派它的那一页。不是在哪一页里
/// 起的（没有归属）返回 `None`。
pub fn page_of(ctx: &Context, info: &JobInfo) -> Option<String> {
    let owner = info.owner.as_deref()?;
    if is_main_identity(owner) {
        return Some(owner.to_string());
    }
    let parent = ctx.get::<Subagents>(SUBAGENTS)?.snapshot(owner)?.parent;
    is_main_identity(&parent).then_some(parent)
}

/// 页 `page` 的后台任务，先起的在前。
pub fn jobs_of(ctx: &Context, page: &str) -> Vec<JobInfo> {
    let Some(jobs) = ctx.get::<Jobs>(JOBS) else {
        return Vec::new();
    };
    let mut list: Vec<JobInfo> = jobs
        .infos()
        .into_iter()
        .filter(|j| !j.foreground && page_of(ctx, j).as_deref() == Some(page))
        .collect();
    list.sort_by_key(|j| j.start_time);
    list
}

/// running / completed / failed / killed / expired。
pub fn status(info: &JobInfo) -> &'static str {
    match &info.end {
        None => "running",
        Some(JobEnd::Exited(0)) => "completed",
        Some(JobEnd::Killed) => "killed",
        Some(JobEnd::Expired) => "expired",
        Some(_) => "failed",
    }
}

/// 一条任务：`job/updated` 的 `job`、`job/list` 的一项。
pub fn info(info: &JobInfo) -> Value {
    let exit_code = match info.end {
        Some(JobEnd::Exited(code)) => Some(code),
        _ => None,
    };
    let agent = info.owner.as_deref().filter(|o| !is_main_identity(o));
    json!({
        "jobId": info.id,
        "command": info.command,
        "description": info.description,
        "kind": if info.is_monitor { "monitor" } else { "bash" },
        "status": status(info),
        "exitCode": exit_code,
        "startedAt": ms(info.start_time),
        "endedAt": info.ended_at.map(ms),
        "lastLine": info.last_line,
        "agentId": agent,
    })
}

fn ms(t: SystemTime) -> u64 {
    t.duration_since(UNIX_EPOCH).unwrap_or_default().as_millis() as u64
}

/// 任务的输出：后台任务一起就落盘，读文件的结尾 `max` 字节；没有文件（写盘失败）退回
/// 内存里那份（超预算时保头尾）。回 `(正文, 是否只是结尾, 总字节数)`。
pub fn output(jobs: &Jobs, id: &str, max: usize) -> Option<(String, bool, u64)> {
    if let Some(path) = jobs.output_path(id) {
        if let Ok(bytes) = std::fs::read(&path) {
            let total = bytes.len() as u64;
            if bytes.len() <= max {
                return Some((String::from_utf8_lossy(&bytes).into_owned(), false, total));
            }
            let mut start = bytes.len() - max;
            // 从一行的开头起，别把第一行切一半。
            if let Some(nl) = bytes[start..].iter().position(|b| *b == b'\n') {
                start += nl + 1;
            }
            return Some((
                String::from_utf8_lossy(&bytes[start..]).into_owned(),
                true,
                total,
            ));
        }
    }
    let snap = jobs.snapshot(id)?;
    let total = snap.output.len() as u64;
    Some((snap.output, false, total))
}
