//! 后台任务投影：`job/updated` / `job/list` 里一条任务的样子。
//!
//! 任务表（`"jobs"`）整个进程一份，每条记着起它的那一页（`JobInfo::owner`）：主会话
//! 起的是页身份（`main` / `main#N`），子代理起的是子代理的 id，归到派那个子代理的那一页。
//! 只列后台任务（后台 bash、转入后台的命令、`monitor`）；还挡着这一轮的前台命令在工具卡上，
//! 不列。任务只活在 Dock 的内存里，Dock 重启后没有。

use std::time::{SystemTime, UNIX_EPOCH};

use cordis::Context;
use cordis_base::types::is_main_identity;
use cordis_spine::{JobEnd, JobInfo, JobRoute, Jobs, Subagents, JOBS, SUBAGENTS};
use serde_json::{json, Value};

/// `job/output` 默认最多回这么多字节（取结尾：失败原因和汇总几乎总在最后）。
pub const OUTPUT_BYTES: usize = 256 * 1024;

/// 这条任务归哪一页。任务跟着会话走：主会话起的归**现在显示着它那段会话**的页（换走了、
/// 关掉了就哪一页都不归，回到某一页时再列）；那段会话没有 id 的照旧归起它的那一页。子代理
/// 起的归派它的那一页。不是在哪一页里起的、或者起它的子代理已经跟着换走的会话脱离了，
/// 返回 `None`。
pub fn page_of(ctx: &Context, info: &JobInfo) -> Option<String> {
    let owner = info.owner.as_deref()?;
    if is_main_identity(owner) {
        return match cordis_spine::job_route(ctx, Some(owner), info.session.as_deref()) {
            JobRoute::Page(page) => Some(page),
            JobRoute::Held(_) | JobRoute::Nowhere => None,
        };
    }
    let sub = ctx.get::<Subagents>(SUBAGENTS)?;
    // 脱离的子代理属于换走的那段会话：它起的任务不再列给这一页、不再往这一页推。
    if sub.is_detached(owner) {
        return None;
    }
    let parent = sub.snapshot(owner)?.parent;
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
        if let Ok((tail, truncated, total)) = read_tail(std::path::Path::new(&path), max) {
            return Some((
                String::from_utf8_lossy(&tail).into_owned(),
                truncated,
                total,
            ));
        }
    }
    let snap = jobs.snapshot(id)?;
    let total = snap.output.len() as u64;
    Some((snap.output, false, total))
}

/// 读文件的结尾至多 `max` 字节，从一行的开头起（别把第一行切一半）。按文件长度 `seek`
/// 过去只读那一段：界面看着在跑的任务每秒取一次，后台命令写出的文件可能很大，整份读进
/// 内存再截会把网关撑爆。回 `(结尾, 是否只是结尾, 文件总字节数)`。
fn read_tail(path: &std::path::Path, max: usize) -> std::io::Result<(Vec<u8>, bool, u64)> {
    use std::io::{Read, Seek, SeekFrom};
    let mut file = std::fs::File::open(path)?;
    let total = file.metadata()?.len();
    let from = total.saturating_sub(max as u64);
    file.seek(SeekFrom::Start(from))?;
    let mut tail = Vec::with_capacity((total - from) as usize);
    file.take(max as u64).read_to_end(&mut tail)?;
    if from == 0 {
        return Ok((tail, false, total));
    }
    if let Some(nl) = tail.iter().position(|b| *b == b'\n') {
        tail.drain(..=nl);
    }
    Ok((tail, true, total))
}

#[cfg(test)]
mod tests {
    use super::read_tail;

    /// 比上限小的整份给；大的只给结尾，从一整行开始，并报出文件总长。
    #[test]
    fn read_tail_returns_whole_small_files_and_line_aligned_tails() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("out.txt");
        std::fs::write(&path, "a\nb\n").unwrap();
        assert_eq!(
            read_tail(&path, 64).unwrap(),
            (b"a\nb\n".to_vec(), false, 4)
        );

        let body: String = (1..=1000).map(|i| format!("line {i}\n")).collect();
        std::fs::write(&path, &body).unwrap();
        let (tail, truncated, total) = read_tail(&path, 100).unwrap();
        assert!(truncated);
        assert_eq!(total, body.len() as u64);
        let tail = String::from_utf8(tail).unwrap();
        assert!(tail.len() <= 100, "{tail:?}");
        assert!(tail.starts_with("line "), "从一整行开始：{tail:?}");
        assert!(tail.ends_with("line 1000\n"), "{tail:?}");
    }
}
