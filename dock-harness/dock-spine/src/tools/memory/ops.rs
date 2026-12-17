//! Flush / dream / remember orchestration via Dock's existing LLM sampler.

use cordis::Context;
use dock_base::config::load_memory_config;
use dock_base::stream_acc::StreamDelta;
use dock_base::types::{LogEvent, PromptRequest};
use dock_memory::dream::{
    build_dream_message, process_dream_response, write_topics_from_dream, DreamStatus,
    DREAM_SYSTEM_PROMPT,
};
use dock_memory::flush::{
    process_flush_response, should_flush, FlushResult, FLUSH_DELTA_SYSTEM_PROMPT,
    FLUSH_SYSTEM_PROMPT,
};
use dock_memory::index::MemoryIndex;
use dock_memory::layout::{MemoryRoot, MemoryScope, ScopePaths};
use dock_memory::rewrite::{rewrite_user_message, REMEMBER_REWRITE_SYSTEM_PROMPT};
use dock_memory::storage::{save_remember_note, write_flush_observation};

use crate::error::{Error, Result};
use crate::host::settings::AppSettings;
use crate::llm::compact::DEFAULT_AUTO_COMPACT_THRESHOLD_PERCENT;
use crate::llm::sampler::Llm;
use crate::names::{LLM, MEMORY, SESSIONS, SETTINGS, SYSTEM_PROMPT};
use crate::prompt::assemble::SystemPrompt;
use crate::session::log::Sessions;
use crate::tools::memory::{embed_missing_after_write, spawn_embed_missing_after_write, Memory};

/// Run memory flush before compact when gates pass. Fail-open.
pub async fn maybe_flush_before_compact(ctx: &Context) {
    let Some(memory) = ctx.get::<Memory>(MEMORY) else {
        return;
    };
    let cfg = memory.config();
    if !memory.enabled() || !cfg.flush.enabled {
        return;
    }
    let Some(sessions) = ctx.get::<Sessions>(SESSIONS) else {
        return;
    };
    let system = ctx
        .get::<SystemPrompt>(SYSTEM_PROMPT)
        .map(|p| p.assemble_on(ctx))
        .unwrap_or_default();
    let used = crate::prompt::context_usage::context_tokens_used(ctx, &system);
    // 和压缩判定同一个窗口：切了模型还没发请求时，会话里记着的是上一个模型的。
    let window = crate::llm::compact::context_window(ctx, &sessions);
    let cycle = sessions.compaction_count().saturating_add(1);
    if !should_flush(
        used,
        window,
        DEFAULT_AUTO_COMPACT_THRESHOLD_PERCENT,
        &cfg.flush,
        sessions.last_flush_compaction(),
        cycle,
    ) {
        return;
    }
    sessions.compaction_phase(crate::session::compaction::CompactPhase::Memory);
    match run_flush(ctx, false).await {
        Ok(msg) => {
            tracing::info!(target: "dock_memory", %msg, "pre-compact memory flush");
            sessions.mark_flushed_for_compaction(cycle);
        }
        Err(e) => {
            tracing::warn!(target: "dock_memory", error = %e, "pre-compact memory flush failed");
        }
    }
}

/// Manual `/flush` or compact-hook flush.
pub async fn run_flush(ctx: &Context, force: bool) -> Result<String> {
    flush_from(ctx, force, None, None).await
}

/// flush 一次。`source` 是要看的那段日志（自动 flush 只给上次 flush 之后的）；
/// `None` = 模型看得到的历史（手动 `/flush`、压缩前）。模型回了话（不管记没记）就把这段会话
/// 的自动 flush 进度推到 `seen_to`（日志前多少条算看过；`None` = 现在的长度），自动 flush
/// 不再重复看这些。自动 flush 传它拍快照时的长度：flush 跑着时新追加的还没送过。
pub(crate) async fn flush_from(
    ctx: &Context,
    force: bool,
    source: Option<&[LogEvent]>,
    seen_to: Option<usize>,
) -> Result<String> {
    let memory = ctx
        .get::<Memory>(MEMORY)
        .ok_or_else(|| Error::Compact("记忆服务未挂载".into()))?;
    let cfg = memory.config();
    if !memory.enabled() {
        return Err(Error::Compact(
            "记忆功能已关闭。请设置 [memory] enabled = true 或 DOCK_MEMORY=1。".into(),
        ));
    }
    if !force && !cfg.flush.enabled {
        return Err(Error::Compact("配置中已关闭 memory flush".into()));
    }
    let sessions = ctx.require::<Sessions>(SESSIONS)?;
    let llm = ctx.require::<Llm>(LLM)?;

    let log = sessions.events();
    let seen_to = seen_to.unwrap_or(log.len()).min(log.len());
    let mut prompt_history = match source {
        Some(events) => flush_history(events),
        None => flush_history(&sessions.model_history()),
    };
    prompt_history.push(LogEvent::User(
        "Now write the memory summary as described in the system prompt.".into(),
    ));

    let base = if let Some(prev) = sessions.last_flush_content() {
        format!("{FLUSH_DELTA_SYSTEM_PROMPT}{prev}")
    } else {
        FLUSH_SYSTEM_PROMPT.to_string()
    };
    let system = format!("{base}{}", existing_index(&memory.root()));

    let output = distill(
        ctx,
        &llm,
        &cfg,
        PromptRequest {
            system,
            history: prompt_history,
            tools: Vec::new(),
        },
    )
    .await;

    if let Some(err) = output.error {
        return Err(Error::Compact(format!("记忆 flush 的 LLM 调用失败：{err}")));
    }
    memory.marks().flushed(
        &sessions.live_session_id(),
        log.get(..seen_to).unwrap_or(&[]),
    );

    match process_flush_response(&output.text, &cfg.flush) {
        FlushResult::NothingToStore => Ok("记忆 flush：没有需要保存的内容。".into()),
        FlushResult::Rejected(reason) => Ok(format!("记忆 flush 被拒绝：{reason}")),
        FlushResult::Accepted(content) => {
            let root = memory.root();
            let mut index = MemoryIndex::open_or_create(&root.search_db())
                .map_err(|e| Error::Compact(format!("记忆索引：{e}")))?;
            let source = sessions.transcript_ref();
            let paths = write_flush_observation(&root, &content, source.as_deref(), &mut index)
                .map_err(|e| Error::Compact(format!("记忆写入：{e}")))?;
            sessions.set_last_flush_content(Some(content));
            embed_missing_after_write(&memory.config().embedding, &root).await;
            // 负向 / 认领 / 替代旧笔记的各自单独一篇（见 write_flush_observation）。
            Ok(match paths.as_slice() {
                [] => "记忆 flush：没有需要保存的内容。".into(),
                [one] => format!("记忆 flush 已写入 {}", one.display()),
                many => format!(
                    "记忆 flush 已写入 {} 篇：\n{}",
                    many.len(),
                    many.iter()
                        .map(|p| format!("- {}", p.display()))
                        .collect::<Vec<_>>()
                        .join("\n")
                ),
            })
        }
    }
}

/// `/dream`：把工作区和全局收件箱里的观察整理成主题（各一次调用，没有观察的范围跳过）。
pub async fn run_dream(ctx: &Context) -> Result<String> {
    let memory = ctx
        .get::<Memory>(MEMORY)
        .ok_or_else(|| Error::Compact("记忆服务未挂载".into()))?;
    let cfg = memory.config();
    if !memory.enabled() {
        return Err(Error::Compact(
            "记忆功能已关闭。请设置 [memory] enabled = true 或 DOCK_MEMORY=1。".into(),
        ));
    }
    if !cfg.dream.enabled {
        return Err(Error::Compact("配置中已关闭 memory dream".into()));
    }
    let llm = ctx.require::<Llm>(LLM)?;
    let root = memory.root();
    root.ensure_layout()
        .map_err(|e| Error::Compact(format!("记忆目录：{e}")))?;

    let mut lines = Vec::new();
    for (label, scope, which) in [
        ("工作区", &root.workspace, MemoryScope::Workspace),
        ("全局", &root.global, MemoryScope::Global),
    ] {
        // 和自动整理抢同一个认领：别的 Dock 正在整理这个范围就跳过，不两边同时写主题。
        let now = chrono::Utc::now().timestamp();
        let Some(claim) =
            dock_memory::state::try_claim_dream(scope, now, super::auto::DREAM_CLAIM_TTL_SECS)
        else {
            lines.push(format!("{label}：另一个 Dock 正在整理，跳过"));
            continue;
        };
        let result = dream_scope(ctx, &llm, &cfg, &root, scope, which).await;
        dock_memory::state::release_dream_claim(scope, &claim);
        let line = result?;
        let _ = dock_memory::state::set_last_dream_at(scope, now);
        lines.push(format!("{label}：{line}"));
    }
    embed_missing_after_write(&cfg.embedding, &root).await;
    Ok(format!("Dream：\n{}", lines.join("\n")))
}

/// 自动整理一个范围（调用方已经判过该不该整理、抢到了认领）。整理过（不管有没有写出主题）
/// 就记下时间，`min_hours` 之内不再自动整理它。
pub(crate) async fn dream_one(
    ctx: &Context,
    scope: &ScopePaths,
    which: MemoryScope,
) -> Result<String> {
    let memory = ctx
        .get::<Memory>(MEMORY)
        .ok_or_else(|| Error::Compact("记忆服务未挂载".into()))?;
    let cfg = memory.config();
    let llm = ctx.require::<Llm>(LLM)?;
    let root = memory.root();
    let line = dream_scope(ctx, &llm, &cfg, &root, scope, which).await?;
    let _ = dock_memory::state::set_last_dream_at(scope, chrono::Utc::now().timestamp());
    embed_missing_after_write(&cfg.embedding, &root).await;
    Ok(line)
}

/// 整理一个范围：没有观察就跳过；写回主题、重建索引、刷新这个范围的 `MEMORY.md`，
/// 用过的观察移进归档。
async fn dream_scope(
    ctx: &Context,
    llm: &Llm,
    cfg: &dock_base::config::MemoryConfig,
    root: &MemoryRoot,
    scope: &ScopePaths,
    which: MemoryScope,
) -> Result<String> {
    let Some(msg) = build_dream_message(scope) else {
        return Ok("没有可整理的观察记录".into());
    };
    let output = distill(
        ctx,
        llm,
        cfg,
        PromptRequest {
            system: DREAM_SYSTEM_PROMPT.to_string(),
            history: vec![LogEvent::User(msg.content.clone().into())],
            tools: Vec::new(),
        },
    )
    .await;
    if let Some(err) = output.error {
        return Err(Error::Compact(format!("记忆 dream 的 LLM 调用失败：{err}")));
    }
    match process_dream_response(&output.text) {
        DreamStatus::NothingToConsolidate => Ok("没有需要整理的内容".into()),
        DreamStatus::Failed(reason) => Ok(format!("失败：{reason}")),
        DreamStatus::Completed { .. } => {
            let n = write_topics_from_dream(
                scope,
                &output.text,
                &msg.unseen_topics,
                &msg.observation_sessions,
            )
            .map_err(|e| Error::Compact(format!("dream 写入：{e}")))?;
            let mut index = MemoryIndex::open_or_create(&root.search_db())
                .map_err(|e| Error::Compact(format!("记忆索引：{e}")))?;
            let source = match which {
                MemoryScope::Global => "global",
                MemoryScope::Workspace => "workspace",
            };
            let _ = index.reindex_scope(scope, source);
            // 用过的观察移进归档；归档不在检索范围里，删掉它们的检索条目。
            let _ = std::fs::create_dir_all(&scope.archive);
            for path in msg.observation_paths {
                if let Some(name) = path.file_name() {
                    let dest = dock_memory::unique_archive_path(&scope.archive, name);
                    if std::fs::rename(&path, &dest).is_ok() {
                        let _ = index.delete_path(&path);
                    }
                }
            }
            let _ = dock_memory::manifest::regenerate_scope(scope, which);
            Ok(format!("写入 {n} 个主题文件"))
        }
    }
}

/// flush 送给模型的那段对话：用户的话、模型的回复和工具调用，从最近往前取，
/// 总量不超过 [`FLUSH_HISTORY_CHARS`]；每条工具输出截到 [`FLUSH_TOOL_OUTPUT_CHARS`]，
/// 每条用户消息 / 模型回复截到 [`FLUSH_MESSAGE_CHARS`]，太长的工具参数换成占位。
///
/// 以前只取最后 40 条事件：长会话压缩前，大部分内容进不了 flush；一条大工具输出又能
/// 自己占满窗口。开头落在一条工具结果上时跳过它（它的调用没带上，配不成对）。
pub(crate) fn flush_history(history: &[LogEvent]) -> Vec<LogEvent> {
    let mut picked = Vec::new();
    let mut used = 0usize;
    for event in history.iter().rev() {
        let event = match event {
            LogEvent::User(u) => {
                let text = u.to_string();
                if text.chars().count() > FLUSH_MESSAGE_CHARS {
                    LogEvent::User(clip_chars(&text, FLUSH_MESSAGE_CHARS).into())
                } else {
                    event.clone()
                }
            }
            LogEvent::LlmStream(out) => {
                let mut out = out.clone();
                out.text = clip_chars(&out.text, FLUSH_MESSAGE_CHARS);
                for call in &mut out.tool_calls {
                    call.arguments = clip_arguments(&call.arguments);
                }
                LogEvent::LlmStream(out)
            }
            LogEvent::ToolExecute {
                id,
                name,
                arguments,
                content,
                is_error,
                ..
            } => LogEvent::ToolExecute {
                id: id.clone(),
                name: name.clone(),
                arguments: arguments.clone(),
                content: clip_chars(content, FLUSH_TOOL_OUTPUT_CHARS),
                images: Vec::new(),
                is_error: *is_error,
            },
            _ => continue,
        };
        let size = event_chars(&event);
        if used + size > FLUSH_HISTORY_CHARS && !picked.is_empty() {
            break;
        }
        used += size;
        picked.push(event);
    }
    picked.reverse();
    let start = picked
        .iter()
        .position(|e| !matches!(e, LogEvent::ToolExecute { .. }))
        .unwrap_or(picked.len());
    picked.split_off(start)
}

/// 这段日志里 flush 会看的对话有多少字（工具输出按截短后算）。自动 flush 按它判断攒没攒够。
pub(crate) fn new_talk_chars(events: &[LogEvent]) -> usize {
    flush_history(events).iter().map(event_chars).sum()
}

/// flush 一次最多送多少字的对话。
const FLUSH_HISTORY_CHARS: usize = 120_000;
/// 每条工具输出最多留多少字。
const FLUSH_TOOL_OUTPUT_CHARS: usize = 2_000;
/// 每条用户消息 / 模型回复最多留多少字。
const FLUSH_MESSAGE_CHARS: usize = 8_000;
/// 工具调用的参数超过这么多字就换成占位。
const FLUSH_TOOL_ARGS_CHARS: usize = 2_000;

/// 太长的工具调用参数换成合法 JSON 的占位（有的协议要把历史里的参数当 JSON 解析），
/// 里面留前 [`FLUSH_TOOL_ARGS_CHARS`] 字。
fn clip_arguments(arguments: &str) -> String {
    if arguments.chars().count() <= FLUSH_TOOL_ARGS_CHARS {
        return arguments.to_string();
    }
    let kept: String = arguments.chars().take(FLUSH_TOOL_ARGS_CHARS).collect();
    serde_json::json!({ "clipped_for_memory_flush": kept }).to_string()
}

fn event_chars(event: &LogEvent) -> usize {
    match event {
        LogEvent::User(u) => u.to_string().chars().count(),
        LogEvent::LlmStream(o) => {
            o.text.chars().count()
                + o.tool_calls
                    .iter()
                    .map(|c| c.arguments.chars().count())
                    .sum::<usize>()
        }
        LogEvent::ToolExecute {
            arguments, content, ..
        } => arguments.chars().count() + content.chars().count(),
        _ => 0,
    }
}

fn clip_chars(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    let kept: String = text.chars().take(max).collect();
    format!("{kept}\n…（输出太长，flush 只看前 {max} 字）")
}

/// 附在 flush 系统提示末尾的已有记忆索引（全局 + 当前工作区的 `MEMORY.md`）：
/// 让它链得过去、不重复记已有的。
fn existing_index(root: &MemoryRoot) -> String {
    let mut out = String::from("\n\n--- Existing memory index ---\n");
    for scope in [&root.global, &root.workspace] {
        if let Some((body, truncated)) =
            dock_memory::manifest::read_manifest_body(scope, super::prompt::MANIFEST_INJECT_CAP)
        {
            out.push_str(&body);
            if truncated {
                out.push_str("\n…\n");
            }
            out.push('\n');
        }
    }
    out
}

/// 记忆蒸馏（flush / dream）用的模型：`[memory.flush] flush_model` 配了且模型目录里有就用它，
/// 否则 `None`（用这一页的模型）。
pub(crate) fn distill_model(cfg: &dock_base::config::MemoryConfig) -> Option<String> {
    let id = cfg.flush.flush_model.as_deref()?;
    if dock_base::config::lookup_model(id).is_some() {
        return Some(id.to_string());
    }
    tracing::warn!(target: "dock_memory", model = id, "flush_model 不在模型目录里，改用这一页的模型");
    None
}

/// flush / dream 的旁路采样：不写进对话、不占这一页的流；用 [`distill_model`]；
/// 花的钱记进这一页的旁路账（`/usage` 看得见）。
async fn distill(
    ctx: &Context,
    llm: &Llm,
    cfg: &dock_base::config::MemoryConfig,
    request: PromptRequest,
) -> dock_base::types::LlmOutput {
    let mut iso = ctx.isolate(SESSIONS);
    let mut provided = None;
    if let Some(model) = distill_model(cfg) {
        iso = iso.isolate(SETTINGS);
        match iso.provide(SETTINGS, AppSettings::new(model)) {
            Ok(d) => provided = Some(d),
            Err(e) => tracing::warn!(target: "dock_memory", error = %e, "flush_model 设置挂不上"),
        }
    }
    let billed = std::sync::Arc::new(std::sync::Mutex::new(None));
    let started = std::time::Instant::now();
    let output = llm
        .stream_observed(&iso, request, {
            let billed = billed.clone();
            move |delta: &StreamDelta| {
                if let StreamDelta::Usage {
                    tokens,
                    official: true,
                    model,
                    cost_usd_ticks,
                } = delta
                {
                    *billed.lock().unwrap() =
                        Some((tokens.clone(), model.clone(), *cost_usd_ticks));
                }
            }
        })
        .await;
    if let Some(d) = provided {
        let _ = d.dispose().await;
    }
    if let (Some((usage, model, cost)), Some(sessions)) =
        (billed.lock().unwrap().take(), ctx.get::<Sessions>(SESSIONS))
    {
        sessions.record_side_call(
            &model,
            &usage,
            Some(started.elapsed().as_millis() as u64),
            cost,
        );
    }
    output
}

/// `/remember <text>` — write a global observation (no LLM rewrite).
pub fn run_remember(ctx: &Context, note: &str) -> Result<String> {
    save_remember(ctx, note)
}

fn save_remember(ctx: &Context, note: &str) -> Result<String> {
    // 记下是哪个会话里 `/remember` 的（模型以后能回去翻原话）。
    let source = ctx
        .get::<Sessions>(SESSIONS)
        .and_then(|s| s.transcript_ref());
    if let Some(memory) = ctx.get::<Memory>(MEMORY) {
        if !memory.enabled() {
            return Err(Error::Compact(
                "记忆功能已关闭。请设置 [memory] enabled = true 或 DOCK_MEMORY=1。".into(),
            ));
        }
        let root = memory.root();
        let mut index = MemoryIndex::open_or_create(&root.search_db())
            .map_err(|e| Error::Compact(format!("记忆索引：{e}")))?;
        let path = save_remember_note(&root, note, source.as_deref(), &mut index)
            .map_err(|e| Error::Compact(format!("remember：{e}")))?;
        spawn_embed_missing_after_write(memory.config().embedding, root);
        return Ok(format!("记忆已保存到 {}", path.display()));
    }
    let cfg = load_memory_config();
    if !cfg.enabled {
        return Err(Error::Compact(
            "记忆功能已关闭。请设置 [memory] enabled = true 或 DOCK_MEMORY=1。".into(),
        ));
    }
    let root = MemoryRoot::open_default(&crate::session::cwd::current_cwd());
    let mut index = MemoryIndex::open_or_create(&root.search_db())
        .map_err(|e| Error::Compact(format!("记忆索引：{e}")))?;
    let path = save_remember_note(&root, note, source.as_deref(), &mut index)
        .map_err(|e| Error::Compact(format!("remember：{e}")))?;
    spawn_embed_missing_after_write(cfg.embedding, root);
    Ok(format!("记忆已保存到 {}", path.display()))
}

/// `/remember <text>` with optional Dock sampler rewrite (Grok-aligned).
/// Falls back to the raw note when LLM fails or is unavailable.
pub async fn run_remember_async(ctx: &Context, note: &str) -> Result<String> {
    let trimmed = note.trim();
    if trimmed.is_empty() {
        return Err(Error::Compact(
            "用法：/remember <笔记> — 留空则打开输入框。".into(),
        ));
    }
    let rewritten = try_rewrite_remember(ctx, trimmed).await;
    let body = rewritten.as_deref().unwrap_or(trimmed);
    save_remember(ctx, body)
}

async fn try_rewrite_remember(ctx: &Context, raw: &str) -> Option<String> {
    let llm = ctx.get::<Llm>(LLM)?;
    // Skip rewrite for notes that already look structured.
    if raw.lines().any(|l| l.trim_start().starts_with("## ")) {
        return None;
    }
    const MAX_INPUT: usize = 32 * 1024;
    if raw.len() > MAX_INPUT {
        return None;
    }
    let iso = ctx.isolate("sessions");
    let output = llm
        .stream_observed(
            &iso,
            PromptRequest {
                system: REMEMBER_REWRITE_SYSTEM_PROMPT.to_string(),
                history: vec![LogEvent::User(rewrite_user_message(raw, "").into())],
                tools: Vec::new(),
            },
            |_delta: &StreamDelta| {},
        )
        .await;
    if output.error.is_some() {
        return None;
    }
    let text = output.text.trim().to_string();
    if text.is_empty() || !text.contains('#') {
        return None;
    }
    Some(text)
}
