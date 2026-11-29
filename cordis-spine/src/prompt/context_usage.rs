//! Live context-window occupancy. TUI live-looks [`snapshot_context`].
//!
//! 占用只有一个数：[`context_tokens_used`]。自动压缩判定、压缩前记忆 flush
//! 门槛、顶栏 / `/context` / 网关快照都读它，不各算各的。估算是 `ascii/4` +
//! 非 ASCII 字符各 1，外加工具表与图片，对齐下一次采样实际发的内容。
//! Not grok.com billing.

use cordis::Context;

use crate::host::settings::AppSettings;
use crate::llm::compact::{
    estimate_context_tokens, estimate_reasoning, estimate_text_tokens, tool_image_count,
    DEFAULT_AUTO_COMPACT_THRESHOLD_PERCENT, VISIBLE_NOTICE,
};
use crate::names::{MEMORY, SESSIONS, SETTINGS, SKILLS, SYSTEM_PROMPT, TOOLS};
use crate::prompt::assemble::{PromptAssembly, SystemPrompt};
use crate::session::log::Sessions;
use crate::tools::mcp::{is_mcp_public_name, split_mcp_public_name};
use crate::tools::registry::Tools;
use cordis_base::types::{LogEvent, ToolSpec};

/// Per-image patch cost (Grok `IMAGE_TOKEN_ESTIMATE`).
pub const IMAGE_TOKEN_ESTIMATE: u64 = 765;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OccupancyKind {
    System,
    Messages,
    Overhead,
    Free,
    Tools,
    Mcp,
    Deferred,
    Workflows,
    Skills,
    /// 工作区规约（`AGENTS.md`）。在消息流里，不在系统提示里。
    Instructions,
    /// 跨会话长期记忆（`MEMORY.md`）。在消息流里，不在系统提示里。
    Memory,
}

impl OccupancyKind {
    pub fn title(self) -> &'static str {
        match self {
            Self::System => "系统提示",
            Self::Messages => "消息",
            Self::Overhead => "推理/开销",
            Self::Free => "空闲",
            Self::Tools => "工具定义",
            Self::Instructions => "工程规约",
            Self::Memory => "记忆",
            Self::Mcp => "MCP 服务器",
            Self::Deferred => "本地按需",
            Self::Workflows => "工作流",
            Self::Skills => "技能",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OccupancyDetail {
    pub kind: OccupancyKind,
    pub tokens: u64,
    pub groups: Vec<DetailGroup>,
    pub text: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DetailGroup {
    pub heading: String,
    pub rows: Vec<DetailRow>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DetailRow {
    pub label: String,
    pub tokens: Option<u64>,
    pub note: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContextCategory {
    pub label: String,
    pub tokens: u64,
    pub detail: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContextSnapshot {
    pub used: u64,
    pub total: u64,
    pub model: String,
    pub system_prompt_tokens: u64,
    pub message_tokens: u64,
    pub tool_definitions_tokens: u64,
    pub tool_definitions_count: u64,
    pub free_tokens: u64,
    pub usage_pct: u8,
    pub auto_compact_threshold_percent: u8,
    pub turn_count: u64,
    pub tool_call_count: u64,
    pub compaction_count: u64,
    pub categories: Vec<ContextCategory>,
}

impl ContextSnapshot {
    pub fn remaining_to_compact(&self) -> u64 {
        if self.total == 0 {
            return 0;
        }
        let threshold = self
            .total
            .saturating_mul(self.auto_compact_threshold_percent as u64)
            .div_ceil(100);
        threshold.saturating_sub(self.used)
    }
}

/// 上下文占用（子代理面板用）。`used` 与主会话同一套算法：有锚点时是上游真账加上
/// 锚点之后的本地估算，没锚点时全靠估算。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ContextUsage {
    /// 已用 token。
    pub used: u64,
    /// 上下文窗口。
    pub window: u64,
    /// 自动压缩门槛（窗口 × 触发百分比）。
    pub compact_at: u64,
}

/// 这一页的固定前缀：系统提示 + 工具表 + 图片的 token 数，以及上下文窗口。
///
/// 拆出来是为了让占用能脱离 `Context` 重算：每轮重发的那部分不变，变的只是会话
/// 历史 —— 历史与锚点都在会话里，于是「固定前缀 + 会话」就能重算出同一个数。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ContextBase {
    /// 系统提示的 token 数。
    pub system_tokens: u64,
    /// 工具表的 token 数。
    pub tools_tokens: u64,
    /// 图片的 token 数。
    pub images_tokens: u64,
    /// 上下文窗口（会话报的，或模型配置里的）。
    pub window: u64,
}

/// 这一页的固定前缀与窗口。
pub fn base_of(ctx: &Context) -> ContextBase {
    let parts = assembled_parts(ctx);
    let system = parts.render();
    let m = measure(ctx, &system);
    let window = ctx
        .get::<Sessions>(SESSIONS)
        .map(|s| s.usage().window)
        .unwrap_or(0);
    ContextBase {
        system_tokens: m.system,
        tools_tokens: m.tools,
        images_tokens: m.images,
        window: window_size(window, ctx),
    }
}

/// 这个会话的模型历史估算占多少 token（不含系统提示与工具表）。
pub fn history_tokens(sessions: &Sessions) -> u64 {
    crate::llm::compact::estimate_context_tokens("", &sessions.model_history())
}

/// 这个会话的锚点真账（上游报过的用量）。`None` = 上游没报过，这时占用全靠估算。
pub fn anchor_tokens(sessions: &Sessions) -> Option<u64> {
    sessions.context_anchor().map(|a| a.tokens)
}

/// 用固定前缀加会话算出占用。会话是 `None` 时按「只有前缀」算。
///
/// 有锚点时：上游真账（锚点，已经含了系统提示和工具表）加上锚点之后的本地估算；
/// 没锚点时：前缀全量估算加历史估算。
pub fn usage_from(base: &ContextBase, sessions: Option<&Sessions>) -> Option<ContextUsage> {
    if base.window == 0 {
        return None;
    }
    let (history, anchor) = match sessions {
        Some(s) => (
            crate::llm::compact::estimate_context_tokens("", &s.model_history()),
            s.context_anchor(),
        ),
        None => (0, None),
    };
    let used = match anchor {
        Some(anchor) => anchor
            .tokens
            .saturating_add(history.saturating_sub(anchor.history_estimate)),
        None => base
            .system_tokens
            .saturating_add(history)
            .saturating_add(base.tools_tokens)
            .saturating_add(base.images_tokens),
    }
    .min(base.window.saturating_mul(4));
    Some(ContextUsage {
        used,
        window: base.window,
        compact_at: base
            .window
            .saturating_mul(DEFAULT_AUTO_COMPACT_THRESHOLD_PERCENT as u64)
            .div_ceil(100),
    })
}

/// 这个会话的上下文占用。窗口还看不出来（没配模型）时没有占用可言。
///
/// 在谁自己的 `Context` 里调用，就算谁的账 —— 锚点取的是那个上下文里的
/// `"sessions"`，所以子代理算的是它自己那份，不会读到父会话的用量。
pub fn context_usage(ctx: &Context) -> Option<ContextUsage> {
    let base = base_of(ctx);
    let sessions = ctx.get::<Sessions>(SESSIONS);
    usage_from(&base, sessions.as_deref())
}

/// Assemble occupancy from live `"sessions"` / `"systemPrompt"` / `"tools"`.
pub fn snapshot_context(ctx: &Context) -> ContextSnapshot {
    snapshot_with_parts(ctx, &assembled_parts(ctx))
}

/// Itemized breakdown for one occupancy slice (TUI detail pane).
pub fn occupancy_detail(ctx: &Context, kind: OccupancyKind) -> OccupancyDetail {
    let parts = assembled_parts(ctx);
    let (snap, fit) = snapshot_and_fit(ctx, &parts);
    let detail = match kind {
        OccupancyKind::System => system_detail(&parts, &snap),
        OccupancyKind::Messages => messages_detail(ctx, &snap),
        OccupancyKind::Overhead => overhead_detail(ctx, &snap),
        OccupancyKind::Free => free_detail(&snap),
        OccupancyKind::Tools => tools_detail(ctx, &snap),
        OccupancyKind::Mcp => mcp_detail(ctx, &snap),
        OccupancyKind::Deferred => deferred_detail(ctx, &snap),
        OccupancyKind::Workflows => workflows_detail(&snap),
        OccupancyKind::Skills => skills_detail(ctx, &snap),
        OccupancyKind::Instructions => instructions_detail(ctx, &snap),
        OccupancyKind::Memory => memory_detail(ctx, &snap),
    };
    fit_rows(detail, fit)
}

/// 分项估算缩到上游真账时用的比例：`num / den`（`den == 0` 表示不缩）。
#[derive(Clone, Copy)]
struct Fit {
    num: u64,
    den: u64,
}

impl Fit {
    fn apply(self, tokens: u64) -> u64 {
        if self.den == 0 {
            tokens
        } else {
            scale(tokens, self.num, self.den)
        }
    }
}

/// 明细行是逐项估算，和那一片用同一个比例缩（见 [`snapshot_and_fit`]），免得点进去
/// 看到的分项比总数还大。空闲那一格的行不是估算；MCP / 按需不占窗口，都不动。
fn fit_rows(mut detail: OccupancyDetail, fit: Fit) -> OccupancyDetail {
    if matches!(
        detail.kind,
        OccupancyKind::Free | OccupancyKind::Mcp | OccupancyKind::Deferred
    ) {
        return detail;
    }
    for row in detail.groups.iter_mut().flat_map(|g| g.rows.iter_mut()) {
        row.tokens = row.tokens.map(|t| fit.apply(t));
    }
    detail
}

/// `value × num / den`，向下取整；一组按同一比例缩完，加起来不会超过 `num`。
fn scale(value: u64, num: u64, den: u64) -> u64 {
    if den == 0 {
        return value;
    }
    (u128::from(value) * u128::from(num) / u128::from(den)) as u64
}

fn assembled_parts(ctx: &Context) -> PromptAssembly {
    ctx.get::<SystemPrompt>(SYSTEM_PROMPT)
        .map(|p| p.assemble_parts_on(ctx))
        .unwrap_or_default()
}

/// 下一次请求的上下文占用（token）。
///
/// - 有锚点（上一次采样上游报了用量）：锚点 + 那之后模型历史的估算增量。上游
///   的数是真账，含 system、工具表、回放的推理；估算只补锚点之后追加的工具
///   结果、提醒（Grok `total_tokens + estimated_tokens_since_model`，Codex
///   `get_total_token_usage`）。
/// - 没有锚点（上游不报用量，或刚压缩 / 换会话还没发请求）：system + 工具表 +
///   图片 + 模型历史（含推理）全靠估算。
pub(crate) fn context_tokens_used(ctx: &Context, system: &str) -> u64 {
    measure(ctx, system).used
}

struct Measure {
    system: u64,
    /// 模型历史，含推理与工具结果里的图。
    history: u64,
    /// `history` 里推理那一份。
    reasoning: u64,
    /// `history` 里工具结果图片那一份。
    tool_images: u64,
    tools: u64,
    tool_count: u64,
    /// 用户消息附带的图。不在 `history` 里，另算。
    images: u64,
    used: u64,
}

fn measure(ctx: &Context, system: &str) -> Measure {
    let system_tokens = estimate_text_tokens(system);
    let sessions = ctx.get::<Sessions>(SESSIONS);
    let (history, reasoning, tool_images, images, anchor) = match sessions.as_ref() {
        Some(sessions) => {
            let events = sessions.model_history();
            (
                estimate_context_tokens("", &events),
                reasoning_tokens(&events),
                tool_image_count(&events).saturating_mul(IMAGE_TOKEN_ESTIMATE),
                sessions
                    .model_user_image_count()
                    .saturating_mul(IMAGE_TOKEN_ESTIMATE),
                sessions.context_anchor(),
            )
        }
        None => (0, 0, 0, 0, None),
    };
    // Hidden extras (MCP + deferred local) stay registered for `use_tool`
    // but are omitted from the sampler tools array. Occupancy matches that send.
    let specs = ctx
        .get::<Tools>(TOOLS)
        .map(|t| t.specs_for_model_on(ctx))
        .unwrap_or_default();
    let tools = estimate_tool_definitions(&specs);
    let used = match anchor {
        Some(anchor) => anchor
            .tokens
            .saturating_add(history.saturating_sub(anchor.history_estimate)),
        None => system_tokens
            .saturating_add(history)
            .saturating_add(tools)
            .saturating_add(images),
    };
    Measure {
        system: system_tokens,
        history,
        reasoning,
        tool_images,
        tools,
        tool_count: specs.len() as u64,
        images,
        used,
    }
}

fn snapshot_with_parts(ctx: &Context, parts: &PromptAssembly) -> ContextSnapshot {
    snapshot_and_fit(ctx, parts).0
}

fn snapshot_and_fit(ctx: &Context, parts: &PromptAssembly) -> (ContextSnapshot, Fit) {
    let system = parts.render();
    let m = measure(ctx, &system);
    let system_prompt_tokens = m.system;
    let sessions = ctx.get::<Sessions>(SESSIONS);
    let (turn_count, tool_call_count, compaction_count) = if let Some(sessions) = sessions.as_ref()
    {
        let display = sessions.events();
        (
            display
                .iter()
                .filter(|e| matches!(e, LogEvent::User(t) if !t.trim().is_empty()))
                .count() as u64,
            display
                .iter()
                .filter(|e| matches!(e, LogEvent::ToolExecute { .. }))
                .count() as u64,
            display
                .iter()
                .filter(|e| matches!(e, LogEvent::LlmStream(out) if out.text == VISIBLE_NOTICE))
                .count() as u64,
        )
    } else {
        (0, 0, 0)
    };
    let window = sessions.as_ref().map(|s| s.usage().window).unwrap_or(0);
    let total = window_size(window, ctx);
    let used = m.used.min(total.saturating_mul(4));
    let usage_pct = usage_percentage_u8(used, total);
    // 分项全是本地估算，`used` 有锚点时却是上游真账。两本账对不上时（估算偏高：
    // 中文一字按 1 token、tokenizer 差异），分项加起来会超过总数：百分比过 100%，
    // 「其余」被减成 0，工具定义跟着被挤成 0（#176）。超出时把分项按同一比例缩到
    // `used` 里；不足的差额留在「其余」那一格。没锚点时 `used` 就是这些估算之和。
    let estimated = m
        .system
        .saturating_add(m.history)
        .saturating_add(m.tools)
        .saturating_add(m.images);
    let fit = if estimated > used {
        Fit {
            num: used,
            den: estimated,
        }
    } else {
        Fit { num: 0, den: 0 }
    };
    let system_prompt_tokens = fit.apply(system_prompt_tokens);
    // 推理与工具结果里的图归「附加开销」那一格（见 `overhead_detail`），不进消息。
    let message_tokens = fit.apply(
        m.history
            .saturating_sub(m.reasoning)
            .saturating_sub(m.tool_images),
    );
    let tool_definitions_count = m.tool_count;
    let tool_definitions_tokens = fit.apply(m.tools);
    let mut categories = extra_categories(ctx, parts);
    for c in &mut categories {
        c.tokens = fit.apply(c.tokens);
    }

    let snap = ContextSnapshot {
        used,
        total,
        model: model_label(ctx),
        system_prompt_tokens,
        message_tokens,
        tool_definitions_tokens,
        tool_definitions_count,
        free_tokens: total.saturating_sub(used),
        usage_pct,
        auto_compact_threshold_percent: DEFAULT_AUTO_COMPACT_THRESHOLD_PERCENT,
        turn_count,
        tool_call_count,
        compaction_count,
        categories,
    };
    (snap, fit)
}

fn system_detail(assembly: &PromptAssembly, snap: &ContextSnapshot) -> OccupancyDetail {
    let text = assembly.render();
    let chars = text.chars().count() as u64;
    let lines = if text.is_empty() {
        0
    } else {
        text.lines().count() as u64
    };
    let rows: Vec<DetailRow> = assembly
        .inspect()
        .into_iter()
        .map(|p| DetailRow {
            label: section_label(&p.id),
            tokens: Some(estimate_text_tokens(&p.body)),
            note: None,
        })
        .collect();
    OccupancyDetail {
        kind: OccupancyKind::System,
        tokens: snap.system_prompt_tokens,
        groups: vec![DetailGroup {
            heading: format!(
                "{} token · {chars} 字 · {lines} 行",
                snap.system_prompt_tokens
            ),
            rows,
        }],
        text: Some(if text.is_empty() {
            "（空）".into()
        } else {
            text
        }),
    }
}

fn section_label(id: &str) -> String {
    match id {
        "base" => "基座".into(),
        "persona" | "persona-replace" => "人设".into(),
        "plan" => "计划".into(),
        "goal" => "目标".into(),
        other => other.into(),
    }
}

fn messages_detail(ctx: &Context, snap: &ContextSnapshot) -> OccupancyDetail {
    let history = ctx
        .get::<Sessions>(SESSIONS)
        .map(|s| s.model_history())
        .unwrap_or_default();
    let mut user_n = 0u64;
    let mut user_tok = 0u64;
    let mut asst_n = 0u64;
    let mut asst_tok = 0u64;
    let mut tool_n = 0u64;
    let mut tool_tok = 0u64;
    let mut remind_n = 0u64;
    let mut remind_tok = 0u64;
    // 按需发现的代价：search_tool 结果里的 schema 每轮都随历史重发。
    let mut search_n = 0u64;
    let mut search_tok = 0u64;
    let mut rows = Vec::new();
    for event in &history {
        match event {
            LogEvent::User(t) if !t.trim().is_empty() => {
                let tok = estimate_text_tokens(t);
                user_n += 1;
                user_tok += tok;
                rows.push(DetailRow {
                    label: "用户".into(),
                    tokens: Some(tok),
                    note: Some(preview(t, 48)),
                });
            }
            LogEvent::LlmStream(out) => {
                if out.text.trim().is_empty() && out.tool_calls.is_empty() {
                    continue;
                }
                let mut tok = estimate_text_tokens(&out.text);
                for call in &out.tool_calls {
                    tok = tok
                        .saturating_add(estimate_text_tokens(&call.name))
                        .saturating_add(estimate_text_tokens(&call.arguments));
                }
                asst_n += 1;
                asst_tok += tok;
                let note = if out.text == VISIBLE_NOTICE {
                    "已压缩上下文。".into()
                } else if out.text.trim().is_empty() {
                    format!("{} 个工具调用", out.tool_calls.len())
                } else {
                    preview(&out.text, 48)
                };
                rows.push(DetailRow {
                    label: "助手".into(),
                    tokens: Some(tok),
                    note: Some(note),
                });
            }
            // 工具结果只带 content 发给上游，参数已算在助手那条里（#176）。
            LogEvent::ToolExecute { name, content, .. } => {
                let tok = estimate_text_tokens(content);
                tool_n += 1;
                tool_tok += tok;
                if name == crate::tools::mcp::SEARCH_TOOL_NAME {
                    search_n += 1;
                    search_tok += tok;
                }
                rows.push(DetailRow {
                    label: "工具".into(),
                    tokens: Some(tok),
                    note: Some(name.clone()),
                });
            }
            LogEvent::SystemReminder(t) => {
                let tok = estimate_text_tokens(t);
                remind_n += 1;
                remind_tok += tok;
                rows.push(DetailRow {
                    label: "提醒".into(),
                    tokens: Some(tok),
                    note: Some(preview(t, 48)),
                });
            }
            _ => {}
        }
    }
    let mut summary = vec![
        DetailRow {
            label: "用户".into(),
            tokens: Some(user_tok),
            note: Some(format!("{user_n} 条")),
        },
        DetailRow {
            label: "助手".into(),
            tokens: Some(asst_tok),
            note: Some(format!("{asst_n} 条")),
        },
        DetailRow {
            label: "工具结果".into(),
            tokens: Some(tool_tok),
            note: Some(format!("{tool_n} 条")),
        },
        DetailRow {
            label: "提醒".into(),
            tokens: Some(remind_tok),
            note: Some(format!("{remind_n} 条")),
        },
    ];
    if search_n > 0 {
        summary.push(DetailRow {
            label: "按需发现".into(),
            tokens: Some(search_tok),
            note: Some(format!("{search_n} 次 search_tool · 已计入工具结果")),
        });
    }
    let mut groups = vec![DetailGroup {
        heading: format!("用户 {user_n} · 助手 {asst_n} · 工具结果 {tool_n} · 提醒 {remind_n}"),
        rows: summary,
    }];
    if !rows.is_empty() {
        groups.push(DetailGroup {
            heading: "逐条".into(),
            rows,
        });
    }
    OccupancyDetail {
        kind: OccupancyKind::Messages,
        tokens: snap.message_tokens,
        groups,
        text: None,
    }
}

fn overhead_detail(ctx: &Context, snap: &ContextSnapshot) -> OccupancyDetail {
    let history = ctx
        .get::<Sessions>(SESSIONS)
        .map(|s| s.model_history())
        .unwrap_or_default();
    let reasoning = reasoning_tokens(&history);
    let reasoning_n = history
        .iter()
        .filter(|e| {
            matches!(e, LogEvent::LlmStream(o) if !o.reasoning.is_empty() || !o.reasoning_items.is_empty())
        })
        .count() as u64;
    // 用户消息附带的图 + 工具结果里的图（截图），都按张估。
    let image_n = ctx
        .get::<Sessions>(SESSIONS)
        .map(|s| s.model_user_image_count())
        .unwrap_or(0)
        .saturating_add(tool_image_count(&history));
    let image_tok = image_n.saturating_mul(IMAGE_TOKEN_ESTIMATE);
    // 行一律给生估算，由 `fit_rows` 统一缩。快照里的 `tool_definitions_tokens`
    // 已经缩过，直接用会被缩两遍，和工具那一片对不上。
    let tool_tok = estimate_tool_definitions(
        &ctx.get::<Tools>(TOOLS)
            .map(|t| t.specs_for_model_on(ctx))
            .unwrap_or_default(),
    );
    let overhead = snap.used.saturating_sub(
        snap.system_prompt_tokens
            .saturating_add(snap.message_tokens),
    );
    let rows = vec![
        DetailRow {
            label: "推理".into(),
            tokens: Some(reasoning),
            note: Some(format!("{reasoning_n} 段")),
        },
        DetailRow {
            label: "图片".into(),
            tokens: Some(image_tok),
            note: Some(format!("{image_n} 张 × {IMAGE_TOKEN_ESTIMATE}")),
        },
        DetailRow {
            label: "工具定义".into(),
            tokens: Some(tool_tok),
            note: Some(format!("{} 个", snap.tool_definitions_count)),
        },
    ];
    OccupancyDetail {
        kind: OccupancyKind::Overhead,
        tokens: overhead,
        groups: vec![DetailGroup {
            heading: "菱形条开销格包含这些，工具定义不单独占色块".into(),
            rows,
        }],
        text: None,
    }
}

fn free_detail(snap: &ContextSnapshot) -> OccupancyDetail {
    OccupancyDetail {
        kind: OccupancyKind::Free,
        tokens: snap.free_tokens,
        groups: vec![DetailGroup {
            heading: format!(
                "窗口 {} · 已用 {} · {}%",
                snap.total, snap.used, snap.usage_pct
            ),
            rows: vec![
                DetailRow {
                    label: "空闲".into(),
                    tokens: Some(snap.free_tokens),
                    note: None,
                },
                DetailRow {
                    label: format!("{}% 自动压缩", snap.auto_compact_threshold_percent),
                    tokens: Some(snap.remaining_to_compact()),
                    note: Some("距阈值还剩".into()),
                },
            ],
        }],
        text: None,
    }
}

fn tools_detail(ctx: &Context, snap: &ContextSnapshot) -> OccupancyDetail {
    let (builtin_specs, _, _) = partition_model_specs(ctx);
    let mut rows: Vec<DetailRow> = builtin_specs
        .into_iter()
        .map(|s| {
            let tok = estimate_text_tokens(&s.name)
                .saturating_add(estimate_text_tokens(&s.description))
                .saturating_add(estimate_text_tokens(&s.parameters_json));
            DetailRow {
                label: s.name,
                tokens: Some(tok),
                note: {
                    let d = s.description.trim();
                    if d.is_empty() {
                        None
                    } else {
                        Some(preview(d, 48))
                    }
                },
            }
        })
        .collect();
    rows.sort_by(|a, b| b.tokens.cmp(&a.tokens).then_with(|| a.label.cmp(&b.label)));
    OccupancyDetail {
        kind: OccupancyKind::Tools,
        tokens: snap.tool_definitions_tokens,
        groups: vec![DetailGroup {
            heading: format!(
                "{} 个工具（模型可见，不含按需工具）",
                snap.tool_definitions_count
            ),
            rows,
        }],
        text: None,
    }
}

fn mcp_detail(ctx: &Context, snap: &ContextSnapshot) -> OccupancyDetail {
    let tokens = snap
        .categories
        .iter()
        .find(|c| c.label == "MCP 服务器")
        .map(|c| c.tokens)
        .unwrap_or(0);
    let (_, mcp_specs, _) = partition_model_specs(ctx);
    let mut by_server: std::collections::BTreeMap<String, Vec<ToolSpec>> =
        std::collections::BTreeMap::new();
    for spec in mcp_specs {
        let server = split_mcp_public_name(&spec.name)
            .map(|(s, _)| s.to_string())
            .unwrap_or_else(|| spec.name.clone());
        by_server.entry(server).or_default().push(spec);
    }
    let mut groups: Vec<DetailGroup> = vec![DetailGroup {
        heading: "未发给模型 · 经 search_tool / use_tool 发现".into(),
        rows: Vec::new(),
    }];
    for (server, specs) in by_server {
        let mut rows: Vec<DetailRow> = specs
            .into_iter()
            .map(|s| {
                let local = split_mcp_public_name(&s.name)
                    .map(|(_, t)| t.to_string())
                    .unwrap_or_else(|| s.name.clone());
                DetailRow {
                    label: local,
                    tokens: None,
                    note: {
                        let d = s.description.trim();
                        if d.is_empty() {
                            None
                        } else {
                            Some(preview(d, 48))
                        }
                    },
                }
            })
            .collect();
        rows.sort_by(|a, b| a.label.cmp(&b.label));
        groups.push(DetailGroup {
            heading: format!("{server} · {} 个工具", rows.len()),
            rows,
        });
    }
    OccupancyDetail {
        kind: OccupancyKind::Mcp,
        tokens,
        groups: if groups.len() == 1 {
            vec![DetailGroup {
                heading: "没有已连接的 MCP 工具".into(),
                rows: Vec::new(),
            }]
        } else {
            groups
        },
        text: None,
    }
}

fn deferred_detail(ctx: &Context, snap: &ContextSnapshot) -> OccupancyDetail {
    let tokens = snap
        .categories
        .iter()
        .find(|c| c.label == "本地按需")
        .map(|c| c.tokens)
        .unwrap_or(0);
    let (_, _, deferred) = partition_model_specs(ctx);
    let mut rows: Vec<DetailRow> = deferred
        .into_iter()
        .map(|s| DetailRow {
            label: s.name,
            tokens: None,
            note: {
                let d = s.description.trim();
                if d.is_empty() {
                    None
                } else {
                    Some(preview(d, 48))
                }
            },
        })
        .collect();
    rows.sort_by(|a, b| a.label.cmp(&b.label));
    OccupancyDetail {
        kind: OccupancyKind::Deferred,
        tokens,
        groups: vec![DetailGroup {
            heading: if rows.is_empty() {
                "没有按需本地工具".into()
            } else {
                format!("未发给模型 · {} 个 · 经 search_tool 发现", rows.len())
            },
            rows,
        }],
        text: None,
    }
}

fn workflows_detail(snap: &ContextSnapshot) -> OccupancyDetail {
    let tokens = snap
        .categories
        .iter()
        .find(|c| c.label == "工作流")
        .map(|c| c.tokens)
        .unwrap_or(0);
    let listing = crate::tools::workflow::catalog_listing();
    let rows: Vec<DetailRow> = listing
        .iter()
        .map(|(name, desc)| {
            let mut text = name.clone();
            text.push('\n');
            text.push_str(desc);
            DetailRow {
                label: name.clone(),
                tokens: Some(estimate_text_tokens(&text)),
                note: {
                    let d = desc.trim();
                    if d.is_empty() {
                        None
                    } else {
                        Some(preview(d, 48))
                    }
                },
            }
        })
        .collect();
    OccupancyDetail {
        kind: OccupancyKind::Workflows,
        tokens,
        groups: vec![DetailGroup {
            heading: format!("{} 个工作流（点击查看各工作流具体内容）", rows.len()),
            rows,
        }],
        text: None,
    }
}

/// 工作区规约的明细：哪几层出了力，以及**模型实际看到的那份原文**。
///
/// 正文取的是历史里注入的副本，不是磁盘当前内容——文件刚改过、还没注入新版本时
/// 两者并不相等，而这里要回答的是「模型现在读到的是什么」。
fn instructions_detail(ctx: &Context, snap: &ContextSnapshot) -> OccupancyDetail {
    let tokens = snap
        .categories
        .iter()
        .find(|c| c.label == OccupancyKind::Instructions.title())
        .map(|c| c.tokens)
        .unwrap_or(0);
    let rows: Vec<DetailRow> = crate::prompt::project_instructions::instruction_paths()
        .into_iter()
        .filter_map(|(label, path)| {
            let raw = std::fs::read_to_string(&path).ok()?;
            (!raw.trim().is_empty()).then(|| DetailRow {
                label: label.to_string(),
                tokens: Some(estimate_text_tokens(&raw)),
                note: Some(path.display().to_string()),
            })
        })
        .collect();
    OccupancyDetail {
        kind: OccupancyKind::Instructions,
        tokens,
        groups: vec![DetailGroup {
            heading: format!("{} 层 · 作为 <system-reminder> 注入消息流", rows.len()),
            rows,
        }],
        text: crate::prompt::project_instructions::injected_copy(ctx),
    }
}

/// 记忆模块的明细：全局与工作区 MEMORY.md 索引，以及模型实际看到的那份原文。
fn memory_detail(ctx: &Context, snap: &ContextSnapshot) -> OccupancyDetail {
    let tokens = snap
        .categories
        .iter()
        .find(|c| c.label == OccupancyKind::Memory.title())
        .map(|c| c.tokens)
        .unwrap_or(0);
    let mut rows = Vec::new();
    let mem = ctx.get::<crate::tools::memory::Memory>(MEMORY);
    if let Some(mem) = mem.as_ref() {
        let root = mem.root();
        let _ = root.ensure_layout();
        let global_manifest = root.global.root.join("MEMORY.md");
        let global_tokens = std::fs::read_to_string(&global_manifest)
            .ok()
            .map(|s| estimate_text_tokens(&s));
        rows.push(DetailRow {
            label: "全局记忆 (Global)".into(),
            tokens: global_tokens,
            note: Some(global_manifest.display().to_string()),
        });

        let ws_manifest = root.workspace.root.join("MEMORY.md");
        let ws_tokens = std::fs::read_to_string(&ws_manifest)
            .ok()
            .map(|s| estimate_text_tokens(&s));
        rows.push(DetailRow {
            label: "工作区记忆 (Workspace)".into(),
            tokens: ws_tokens,
            note: Some(ws_manifest.display().to_string()),
        });
    }
    let text = crate::tools::memory::injected_copy(ctx).or_else(|| {
        mem.as_ref()
            .map(|m| crate::tools::memory::render_reminder_body(&m.root()))
    });
    OccupancyDetail {
        kind: OccupancyKind::Memory,
        tokens,
        groups: vec![DetailGroup {
            heading: format!("{} 个范围 · 作为 <system-reminder> 注入消息流", rows.len()),
            rows,
        }],
        text,
    }
}

fn skills_detail(ctx: &Context, snap: &ContextSnapshot) -> OccupancyDetail {
    let tokens = snap
        .categories
        .iter()
        .find(|c| c.label == "技能")
        .map(|c| c.tokens)
        .unwrap_or(0);
    let rows: Vec<DetailRow> = ctx
        .get::<crate::tools::skills::Skills>(SKILLS)
        .map(|s| {
            s.occupancy_rows()
                .into_iter()
                .map(|(label, tokens, desc)| DetailRow {
                    label,
                    tokens: Some(tokens),
                    note: {
                        let d = desc.trim();
                        if d.is_empty() {
                            None
                        } else {
                            Some(preview(d, 48))
                        }
                    },
                })
                .collect()
        })
        .unwrap_or_default();
    OccupancyDetail {
        kind: OccupancyKind::Skills,
        tokens,
        groups: vec![DetailGroup {
            heading: format!("{} 个技能（点击查看各技能具体内容）", rows.len()),
            rows,
        }],
        text: None,
    }
}

/// 单个技能的下钻明细：来源、绝对路径、Token 估计、以及 SKILL.md 的正文全文。
pub fn skill_item_detail(ctx: &Context, name: &str) -> Option<OccupancyDetail> {
    let skills = ctx.get::<crate::tools::skills::Skills>(SKILLS)?;
    let skill = skills.get(name)?;
    let raw = std::fs::read_to_string(&skill.path).unwrap_or_default();
    let tokens = estimate_text_tokens(&raw);
    let mut rows = vec![
        DetailRow {
            label: "来源".into(),
            tokens: None,
            note: Some(format!(
                "{} ({})",
                skill.scope.label(),
                skill.display_path()
            )),
        },
        DetailRow {
            label: "文件路径".into(),
            tokens: None,
            note: Some(skill.path.display().to_string()),
        },
    ];
    if !skill.description.trim().is_empty() {
        rows.push(DetailRow {
            label: "简要说明".into(),
            tokens: None,
            note: Some(skill.description.trim().to_string()),
        });
    }
    if let Some(w) = &skill.when_to_use {
        if !w.trim().is_empty() {
            rows.push(DetailRow {
                label: "使用时机".into(),
                tokens: None,
                note: Some(w.trim().to_string()),
            });
        }
    }
    Some(OccupancyDetail {
        kind: OccupancyKind::Skills,
        tokens,
        groups: vec![DetailGroup {
            heading: format!("技能 `{}` · {} tokens", skill.name, tokens),
            rows,
        }],
        text: Some(raw),
    })
}

/// 单个工作流的下钻明细：来源、文件路径、Token 估计、以及 Rhai 脚本的正文全文。
pub fn workflow_item_detail(_ctx: &Context, name: &str) -> Option<OccupancyDetail> {
    let (info, script) = crate::tools::workflow::workflow_detail(name)?;
    let tokens = estimate_text_tokens(&script);
    let mut rows = vec![DetailRow {
        label: "来源".into(),
        tokens: None,
        note: Some(info.source.to_string()),
    }];
    if let Some(path) = &info.path {
        rows.push(DetailRow {
            label: "文件路径".into(),
            tokens: None,
            note: Some(path.clone()),
        });
    }
    if !info.description.trim().is_empty() {
        rows.push(DetailRow {
            label: "简要说明".into(),
            tokens: None,
            note: Some(info.description.trim().to_string()),
        });
    }
    if let Some(w) = &info.when_to_use {
        if !w.trim().is_empty() {
            rows.push(DetailRow {
                label: "使用时机".into(),
                tokens: None,
                note: Some(w.trim().to_string()),
            });
        }
    }
    Some(OccupancyDetail {
        kind: OccupancyKind::Workflows,
        tokens,
        groups: vec![DetailGroup {
            heading: format!("工作流 `{}` · {} tokens", info.name, tokens),
            rows,
        }],
        text: Some(script),
    })
}

fn preview(text: &str, max_chars: usize) -> String {
    let first = text.lines().next().unwrap_or("").trim();
    let n = first.chars().count();
    if n <= max_chars {
        first.to_string()
    } else {
        let mut s: String = first.chars().take(max_chars.saturating_sub(1)).collect();
        s.push('…');
        s
    }
}

/// 占用率的分母：下一次请求那个模型的窗口（和自动压缩判定同一个，见
/// [`crate::llm::http::request_window`]）。认不出模型时用会话里记着的（上一次请求的），
/// 还没发过请求就当 128K。
fn window_size(session_window: u64, ctx: &Context) -> u64 {
    if let Some(window) = crate::llm::http::request_window(ctx) {
        return window;
    }
    if session_window > 0 {
        return session_window;
    }
    128_000
}

fn extra_categories(ctx: &Context, _assembly: &PromptAssembly) -> Vec<ContextCategory> {
    let mut rows = Vec::new();
    // 目录现在走消息流里的 reminder（`<system-reminder>`），单列一行并写明算在
    // 消息里；本会话还没注入时按将要注入的那份估。
    let skills = ctx.get::<crate::tools::skills::Skills>(SKILLS);
    let skill_rows = skills
        .as_ref()
        .map(|s| s.occupancy_rows())
        .unwrap_or_default();
    let catalog_n = skills.as_ref().map(|s| s.catalog().len()).unwrap_or(0);
    let skills_injected = crate::tools::skills::injected_copy(ctx);
    if skills.is_some() || skills_injected.is_some() {
        let tokens = skills_injected
            .as_ref()
            .map(|copy| estimate_text_tokens(copy))
            .unwrap_or_else(|| skill_rows.iter().map(|(_, t, _)| *t).sum());
        let n = skill_rows.len().max(catalog_n);
        let wanted = crate::prompt::listing::wants_listing(ctx, "skill");
        let detail = match &skills_injected {
            Some(_) if n > 0 => format!("{n} 个 · 已计入消息"),
            Some(_) => "已计入消息".into(),
            None if wanted && n > 0 => format!("{n} 个 · 待轮次注入消息"),
            None if wanted => "待轮次注入消息".into(),
            None => count_detail(n as u64, "个"),
        };
        rows.push(ContextCategory {
            label: "技能".into(),
            tokens,
            detail: Some(detail),
        });
    }
    // 规约不在系统提示里（它是消息流里的 reminder），但用户问的是「我的
    // AGENTS.md 占了多少」——单列一行，并写明它算在消息里。
    if let Some(copy) = crate::prompt::project_instructions::injected_copy(ctx) {
        rows.push(ContextCategory {
            label: OccupancyKind::Instructions.title().into(),
            tokens: estimate_text_tokens(&copy),
            detail: Some(format!(
                "{} · 已计入消息",
                crate::prompt::project_instructions::INSTRUCTIONS_FILE
            )),
        });
    }
    // 记忆同理：消息流里的 reminder，不在系统提示里。单列一行写明算在消息里；
    // 开着但本会话还没注入时，按下一步将要注入的那份估。
    if let Some(mem) = ctx.get::<crate::tools::memory::Memory>(MEMORY) {
        let injected = crate::tools::memory::injected_copy(ctx);
        if mem.enabled() || injected.is_some() {
            let (tokens, note) = if let Some(copy) = injected {
                (estimate_text_tokens(&copy), "MEMORY.md · 已计入消息")
            } else {
                let root = mem.root();
                let _ = root.ensure_layout();
                let body = crate::tools::memory::render_reminder_body(&root);
                (estimate_text_tokens(&body), "MEMORY.md · 待轮次注入消息")
            };
            rows.push(ContextCategory {
                label: OccupancyKind::Memory.title().into(),
                tokens,
                detail: Some(note.into()),
            });
        }
    }
    let workflows = crate::tools::workflow::catalog_listing();
    let workflows_injected = crate::tools::workflow::injected_copy(ctx);
    if !workflows.is_empty() || workflows_injected.is_some() {
        let tokens = workflows_injected
            .as_ref()
            .map(|copy| estimate_text_tokens(copy))
            .unwrap_or_else(|| {
                let mut text = String::new();
                for (name, desc) in &workflows {
                    text.push_str(name);
                    text.push('\n');
                    text.push_str(desc);
                    text.push('\n');
                }
                estimate_text_tokens(&text)
            });
        let wanted =
            crate::prompt::listing::wants_listing(ctx, crate::tools::workflow::WORKFLOW_TOOL_NAME);
        let detail = match &workflows_injected {
            Some(_) => format!("{} 个 · 已计入消息", workflows.len().max(1)),
            None if wanted => format!("{} 个 · 待轮次注入消息", workflows.len().max(1)),
            None => count_detail(workflows.len() as u64, "个"),
        };
        rows.push(ContextCategory {
            label: "工作流".into(),
            tokens,
            detail: Some(detail),
        });
    }
    let (_, mcp_specs, deferred_specs) = partition_model_specs(ctx);
    if !mcp_specs.is_empty() {
        let mut servers = std::collections::BTreeSet::new();
        for spec in &mcp_specs {
            if let Some((server, _)) = split_mcp_public_name(&spec.name) {
                servers.insert(server.to_string());
            }
        }
        rows.push(ContextCategory {
            label: "MCP 服务器".into(),
            tokens: 0,
            detail: Some(format!(
                "{} 台 · {} 个工具 · 未计入窗口",
                servers.len().max(1),
                mcp_specs.len()
            )),
        });
    }
    if !deferred_specs.is_empty() {
        rows.push(ContextCategory {
            label: "本地按需".into(),
            tokens: 0,
            detail: Some(format!("{} 个工具 · 未计入窗口", deferred_specs.len())),
        });
    }
    rows
}

fn reasoning_tokens(history: &[LogEvent]) -> u64 {
    history
        .iter()
        .map(|e| match e {
            LogEvent::LlmStream(out) => estimate_reasoning(out),
            _ => 0,
        })
        .sum()
}

fn estimate_tool_definitions(specs: &[ToolSpec]) -> u64 {
    specs
        .iter()
        .map(|s| {
            estimate_text_tokens(&s.name)
                .saturating_add(estimate_text_tokens(&s.description))
                .saturating_add(estimate_text_tokens(&s.parameters_json))
        })
        .sum()
}

fn partition_model_specs(ctx: &Context) -> (Vec<ToolSpec>, Vec<ToolSpec>, Vec<ToolSpec>) {
    let Some(tools) = ctx.get::<Tools>(TOOLS) else {
        return (Vec::new(), Vec::new(), Vec::new());
    };
    let mut builtin = Vec::new();
    let mut mcp = Vec::new();
    let mut deferred = Vec::new();
    for spec in tools.specs_for_model_on(ctx) {
        builtin.push(spec);
    }
    for spec in tools.specs() {
        if tools.is_mcp(&spec.name) || is_mcp_public_name(&spec.name) {
            mcp.push(spec);
        } else if tools.hidden_on(ctx, &spec.name) {
            // 这一页按需的本地工具（预设的 `on_demand_tools`）与运行中动态包注册
            // 的工具：都不进采样表、经 search_tool 发现，归同一类。
            deferred.push(spec);
        }
    }
    (builtin, mcp, deferred)
}

fn model_label(ctx: &Context) -> String {
    let Some(settings) = ctx.get::<AppSettings>(SETTINGS) else {
        return String::new();
    };
    let id = settings.model();
    settings
        .catalog()
        .into_iter()
        .find(|m| m.id == id)
        .map(|m| {
            if m.name.trim().is_empty() {
                m.id
            } else {
                m.name
            }
        })
        .unwrap_or(id)
}

fn count_detail(n: u64, unit: &str) -> String {
    format!("{n} {unit}")
}

fn usage_percentage_u8(used: u64, total: u64) -> u8 {
    if total == 0 {
        0
    } else {
        ((used as f64) / (total as f64) * 100.0).round().min(100.0) as u8
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ascii_and_cjk_estimates() {
        assert_eq!(estimate_text_tokens(""), 0);
        assert_eq!(estimate_text_tokens("abcd"), 1);
        assert_eq!(estimate_text_tokens("中"), 1);
        assert_eq!(
            estimate_text_tokens("中文ab"),
            2 + 2u64.saturating_add(3) / 4
        );
    }

    #[test]
    fn remaining_uses_div_ceil_threshold() {
        let snap = ContextSnapshot {
            used: 80_000,
            total: 100_000,
            model: String::new(),
            system_prompt_tokens: 1,
            message_tokens: 1,
            tool_definitions_tokens: 0,
            tool_definitions_count: 0,
            free_tokens: 20_000,
            usage_pct: 80,
            auto_compact_threshold_percent: 85,
            turn_count: 1,
            tool_call_count: 0,
            compaction_count: 0,
            categories: Vec::new(),
        };
        assert_eq!(snap.remaining_to_compact(), 5_000);
    }

    /// 采一次「上游报了用量」的样：prompt + completion 成为锚点。
    fn sample_with_usage(sessions: &Sessions, prompt: u64, completion: u64) {
        sessions.begin_llm();
        sessions.apply_llm_delta(&cordis_base::stream_acc::StreamDelta::Usage {
            tokens: cordis_base::usage::TokenUsage {
                prompt_tokens: prompt,
                completion_tokens: completion,
                ..Default::default()
            },
            official: true,
            model: "m".into(),
            cost_usd_ticks: None,
        });
        sessions.finish_llm(&cordis_base::types::LlmOutput {
            text: "ok".into(),
            ..Default::default()
        });
    }

    /// 有锚点时占用 = 上游报的 prompt + completion + 之后追加的估算。completion
    /// 里含这一轮的推理，下一次请求会原样回放，以前只认 prompt 就整整慢一步（#154）。
    #[tokio::test]
    async fn anchored_usage_is_upstream_total_plus_later_growth() {
        let ctx = Context::new();
        crate::bundle::install_fakes(&ctx).await.unwrap();
        let sessions = ctx.get::<Sessions>(SESSIONS).unwrap();
        sessions.append(LogEvent::User("go".into()));
        sample_with_usage(&sessions, 5_000, 1_000);
        assert_eq!(context_tokens_used(&ctx, ""), 6_000);

        let tool = LogEvent::ToolExecute {
            id: "c1".into(),
            name: "bash".into(),
            arguments: "{}".into(),
            content: "x".repeat(4_000),
            images: Vec::new(),
            is_error: false,
        };
        let grown = estimate_context_tokens("", std::slice::from_ref(&tool));
        sessions.append(tool);
        assert_eq!(context_tokens_used(&ctx, ""), 6_000 + grown);
    }

    /// 一条带 `n` 张图的工具结果（截图类工具的样子），正文是 `"ok"`。
    fn tool_with_images(id: &str, n: usize) -> LogEvent {
        let image = || cordis_base::types::UserImage {
            digest: None,
            mime: "image/png".into(),
            data: std::sync::Arc::from(vec![0u8; 64].into_boxed_slice()),
            width: 1,
            height: 1,
        };
        LogEvent::ToolExecute {
            id: id.into(),
            name: "read_file".into(),
            arguments: "{}".into(),
            content: "ok".into(),
            images: (0..n).map(|_| image()).collect(),
            is_error: false,
        }
    }

    /// 没锚点时（刚恢复 / 刚压缩 / 上游不报用量）占用全靠估算，工具结果里的图每次
    /// 请求都重发，要算进去。显示上和用户图片一起归「推理/开销」那一格的「图片」行，
    /// 不进「消息」——和推理同一个处理。
    #[tokio::test]
    async fn tool_result_images_count_without_an_anchor() {
        let ctx = Context::new();
        crate::bundle::install_fakes(&ctx).await.unwrap();
        let sessions = ctx.get::<Sessions>(SESSIONS).unwrap();
        sessions.set_window(1_000_000);
        sessions.append(LogEvent::User("go".into()));
        let system = assembled_parts(&ctx).render();
        let before = context_tokens_used(&ctx, &system);
        let messages_before = snapshot_context(&ctx).message_tokens;

        sessions.append(tool_with_images("c1", 3));
        let text = estimate_text_tokens("ok");
        assert_eq!(
            context_tokens_used(&ctx, &system),
            before + text + 3 * IMAGE_TOKEN_ESTIMATE
        );
        let snap = snapshot_context(&ctx);
        assert_eq!(
            snap.message_tokens,
            messages_before + text,
            "图不进消息那一格"
        );
        let row = occupancy_detail(&ctx, OccupancyKind::Overhead)
            .groups
            .into_iter()
            .flat_map(|g| g.rows)
            .find(|r| r.label == "图片")
            .expect("开销明细有图片那一行");
        assert_eq!(row.tokens, Some(3 * IMAGE_TOKEN_ESTIMATE));
        assert!(row.note.unwrap_or_default().starts_with("3 张"));
    }

    /// 锚点只记到上一次请求为止；之后新来的截图得靠估算增量补上，否则自动压缩
    /// 判定一直慢一步。
    #[tokio::test]
    async fn anchored_usage_counts_images_added_after_the_anchor() {
        let ctx = Context::new();
        crate::bundle::install_fakes(&ctx).await.unwrap();
        let sessions = ctx.get::<Sessions>(SESSIONS).unwrap();
        sessions.append(LogEvent::User("go".into()));
        sample_with_usage(&sessions, 5_000, 1_000);
        assert_eq!(context_tokens_used(&ctx, ""), 6_000);

        sessions.append(tool_with_images("c1", 2));
        assert_eq!(
            context_tokens_used(&ctx, ""),
            6_000 + estimate_text_tokens("ok") + 2 * IMAGE_TOKEN_ESTIMATE
        );
    }

    /// 子代理那条路（`usage_from`）与主会话（`snapshot_context`）必须是同一个数：
    /// 面板上的数和真正触发压缩的那个数要对得上。
    #[tokio::test]
    async fn usage_from_agrees_with_the_main_session_snapshot() {
        let ctx = Context::new();
        crate::bundle::install_fakes(&ctx).await.unwrap();
        let sessions = ctx.get::<Sessions>(SESSIONS).unwrap();
        sessions.set_window(200_000);
        sessions.append(LogEvent::User("go".into()));
        // 没锚点：两边都靠估算。
        let snap = snapshot_context(&ctx);
        let base = base_of(&ctx);
        let usage = usage_from(&base, Some(&sessions)).unwrap();
        assert_eq!(snap.used, usage.used, "没锚点时两边要一致");
        assert_eq!(snap.total, usage.window);
        // 有锚点：两边都以锚点为准。
        sample_with_usage(&sessions, 5_000, 1_000);
        let snap = snapshot_context(&ctx);
        let base = base_of(&ctx);
        let usage = usage_from(&base, Some(&sessions)).unwrap();
        assert_eq!(snap.used, usage.used, "有锚点时两边要一致");
        assert_eq!(snap.total, usage.window);
        assert_eq!(usage.compact_at, 170_000, "门槛是窗口的 85%");
    }

    /// 有锚点时（上游真报了用量）占用照旧算得出来 —— 真实环境就是这样，
    /// 假上游不报用量的测试环境不代表。
    #[tokio::test]
    async fn usage_from_works_with_an_upstream_anchor() {
        let ctx = Context::new();
        crate::bundle::install_fakes(&ctx).await.unwrap();
        let sessions = ctx.get::<Sessions>(SESSIONS).unwrap();
        sessions.set_window(200_000);
        sessions.append(LogEvent::User("go".into()));
        sample_with_usage(&sessions, 5_000, 1_000);
        let base = base_of(&ctx);
        let usage = usage_from(&base, Some(&sessions)).expect("有锚点也要算得出来");
        assert_eq!(usage.used, 6_000, "锚点真账 + 之后的增量");
        assert_eq!(usage.window, 200_000);
    }

    /// 顶栏 / `/context` 显示的就是自动压缩判定用的那个数。
    #[tokio::test]
    async fn snapshot_shows_the_number_auto_compact_uses() {
        let ctx = Context::new();
        crate::bundle::install_fakes(&ctx).await.unwrap();
        let sessions = ctx.get::<Sessions>(SESSIONS).unwrap();
        sessions.set_window(1_000_000);
        sessions.append(LogEvent::User("go".into()));
        sessions.append(LogEvent::LlmStream(cordis_base::types::LlmOutput {
            text: "ok".into(),
            reasoning: "r".repeat(8_000),
            ..Default::default()
        }));
        let system = assembled_parts(&ctx).render();
        let unanchored = snapshot_context(&ctx);
        assert_eq!(unanchored.used, context_tokens_used(&ctx, &system));
        assert!(
            unanchored.used >= unanchored.system_prompt_tokens + unanchored.message_tokens + 2_000,
            "推理要算进占用：{unanchored:?}"
        );

        sample_with_usage(&sessions, 40_000, 2_000);
        assert_eq!(snapshot_context(&ctx).used, 42_000);
    }

    /// #176：有锚点时 `used` 是上游真账，分项是本地估算。估算偏高时分项要缩进
    /// `used` 里：加起来不超过总数，工具定义不能被挤成 0，点进去的明细也不能比
    /// 那一片还大。
    #[tokio::test]
    async fn estimated_parts_fit_inside_the_upstream_total() {
        let ctx = Context::new();
        crate::bundle::install_fakes(&ctx).await.unwrap();
        let sessions = ctx.get::<Sessions>(SESSIONS).unwrap();
        let _tool = ctx
            .get::<Tools>(TOOLS)
            .unwrap()
            .register(
                ToolSpec {
                    name: "wide_tool".into(),
                    description: "d".repeat(8_000),
                    parameters_json: "{}".into(),
                },
                std::sync::Arc::new(|call| {
                    Box::pin(async move { crate::tools::registry::tool_result(call, "ok") })
                }),
            )
            .unwrap();
        sessions.set_window(1_000_000);
        sessions.append(LogEvent::User("写一页".into()));
        sessions.append(LogEvent::ToolExecute {
            id: "c1".into(),
            name: "read_file".into(),
            arguments: "{}".into(),
            content: "中".repeat(20_000),
            images: Vec::new(),
            is_error: false,
        });
        // 上游真账只有估算的一半上下：中文按字估 1 token 偏高。
        sample_with_usage(&sessions, 10_000, 500);
        let snap = snapshot_context(&ctx);
        assert_eq!(snap.used, 10_500);
        let parts = snap.system_prompt_tokens + snap.message_tokens + snap.tool_definitions_tokens;
        assert!(parts <= snap.used, "分项 {parts} 超过总数：{snap:?}");
        assert!(
            snap.tool_definitions_count == 0 || snap.tool_definitions_tokens > 0,
            "有工具时工具定义不能被挤成 0：{snap:?}"
        );
        assert_eq!(snap.free_tokens, snap.total - snap.used);

        let detail = occupancy_detail(&ctx, OccupancyKind::Messages);
        assert_eq!(detail.tokens, snap.message_tokens);
        let each: u64 = detail
            .groups
            .iter()
            .find(|g| g.heading == "逐条")
            .unwrap()
            .rows
            .iter()
            .filter_map(|r| r.tokens)
            .sum();
        assert!(
            each <= detail.tokens,
            "逐条 {each} 超过消息 {}",
            detail.tokens
        );

        // 开销格里的「工具定义」行和工具那一片是同一个数：只缩一次。
        assert!(snap.tool_definitions_tokens > 0, "{snap:?}");
        let overhead = occupancy_detail(&ctx, OccupancyKind::Overhead);
        let tool_row = overhead.groups[0]
            .rows
            .iter()
            .find(|r| r.label == "工具定义")
            .unwrap();
        assert_eq!(tool_row.tokens, Some(snap.tool_definitions_tokens));
    }

    /// 上游真账比估算大（估算偏低）：分项原样不缩，差额落在「其余」那一格。
    #[tokio::test]
    async fn underestimated_parts_keep_their_size_and_the_gap_is_overhead() {
        let ctx = Context::new();
        crate::bundle::install_fakes(&ctx).await.unwrap();
        let sessions = ctx.get::<Sessions>(SESSIONS).unwrap();
        sessions.set_window(1_000_000);
        sessions.append(LogEvent::User("x".repeat(4_000).into()));
        let raw = snapshot_context(&ctx);
        sample_with_usage(&sessions, 50_000, 0);
        let snap = snapshot_context(&ctx);
        assert_eq!(snap.used, 50_000);
        // 采样那一步多了一条「ok」回复，消息只会比采样前多，不能被缩小。
        assert!(
            snap.message_tokens >= raw.message_tokens,
            "不该缩：{snap:?}"
        );
        assert_eq!(snap.system_prompt_tokens, raw.system_prompt_tokens);
        let overhead = occupancy_detail(&ctx, OccupancyKind::Overhead);
        assert_eq!(
            overhead.tokens,
            50_000 - snap.system_prompt_tokens - snap.message_tokens,
            "差额进其余"
        );
    }

    /// 没锚点时 `used` 就是估算之和，分项原样，不缩。
    #[tokio::test]
    async fn unanchored_parts_are_not_scaled() {
        let ctx = Context::new();
        crate::bundle::install_fakes(&ctx).await.unwrap();
        let sessions = ctx.get::<Sessions>(SESSIONS).unwrap();
        sessions.append(LogEvent::User("x".repeat(4_000).into()));
        let snap = snapshot_context(&ctx);
        assert!(snap.message_tokens >= 1_000, "{snap:?}");
        assert_eq!(
            snap.used,
            snap.system_prompt_tokens + snap.message_tokens + snap.tool_definitions_tokens,
            "{snap:?}"
        );
    }

    #[test]
    fn empty_window_falls_back() {
        assert_eq!(window_size(0, &Context::new()), 128_000);
        assert_eq!(window_size(204_800, &Context::new()), 204_800);
    }

    /// 冷启动（还没发过一轮）时占用率的分母要来自**模型目录**，不是会话里的
    /// 占位值。
    ///
    /// `Sessions` 以前把 `usage.window` 播成 128_000，而 `window_size` 把任何
    /// 非零会话窗口当权威值直接返回——于是顶栏一开始显示 `x / 128K`，聊一句
    /// 之后 `http::…` 把真窗口写进来才跳成 `x / 1.0M`，看着像窗口自己变了。
    #[tokio::test]
    async fn cold_start_window_comes_from_the_catalog_not_a_session_seed() {
        let cwd = tempfile::tempdir().unwrap();
        let _env = cordis_base::test_env::scoped().home().cwd(cwd.path());
        std::fs::write(
            cordis_base::config::dock_home().join("config.toml"),
            r#"
[models]
default = "wide-window"

[model."wide-window"]
api_base = "https://example.invalid/v1"
context_window = 1000000
"#,
        )
        .unwrap();

        let ctx = Context::new();
        crate::bundle::install_fakes(&ctx).await.unwrap();
        // `install_fakes` 不含 settings，而目录兜底正是从它走的。
        ctx.plugin(crate::settings(), ())
            .unwrap()
            .wait()
            .await
            .unwrap();

        let sessions = ctx.get::<Sessions>(SESSIONS).unwrap();
        assert_eq!(
            sessions.usage().window,
            0,
            "新会话的窗口必须是 0（未知），否则目录兜底根本走不到"
        );
        assert_eq!(
            snapshot_context(&ctx).total,
            1_000_000,
            "一轮都没发过时，分母就该是目录里配的窗口"
        );
    }

    /// 切了模型、还没发请求时，分母就该是新模型的窗口。会话里记着的是上一次请求
    /// 那个模型的窗口，以前一直显示它，聊一句才跳过来（顶栏、`/context`、网关都是）。
    #[tokio::test]
    async fn switching_models_moves_the_window_before_the_next_request() {
        let cwd = tempfile::tempdir().unwrap();
        let _env = cordis_base::test_env::scoped().home().cwd(cwd.path());
        std::fs::write(
            cordis_base::config::dock_home().join("config.toml"),
            r#"
[models]
default = "wide"

[model."wide"]
api_base = "https://example.invalid/v1"
context_window = 1000000

[model."narrow"]
api_base = "https://example.invalid/v1"
context_window = 128000
"#,
        )
        .unwrap();

        let ctx = Context::new();
        crate::bundle::install_fakes(&ctx).await.unwrap();
        ctx.plugin(crate::settings(), ())
            .unwrap()
            .wait()
            .await
            .unwrap();
        let sessions = ctx.get::<Sessions>(SESSIONS).unwrap();
        // 上一次请求发给的是 wide。
        sessions.set_window(1_000_000);
        assert_eq!(snapshot_context(&ctx).total, 1_000_000);

        ctx.get::<AppSettings>(SETTINGS)
            .unwrap()
            .set_model("narrow");
        assert_eq!(
            snapshot_context(&ctx).total,
            128_000,
            "切到 narrow 之后、发请求之前，分母就该是 narrow 的窗口"
        );
        assert_eq!(
            context_usage(&ctx).map(|u| u.window),
            Some(128_000),
            "子代理那条路（usage_from）也一样"
        );
    }

    #[tokio::test]
    async fn snapshot_counts_user_message() {
        let ctx = Context::new();
        crate::bundle::install_fakes(&ctx).await.unwrap();
        let sessions = ctx.get::<Sessions>(SESSIONS).unwrap();
        sessions.append(LogEvent::User("hello dock".into()));
        let snap = snapshot_context(&ctx);
        assert!(
            snap.message_tokens > 0,
            "message_tokens={}",
            snap.message_tokens
        );
        assert_eq!(snap.turn_count, 1);
        assert!(snap.total > 0);
        assert!(snap.system_prompt_tokens > 0);
        assert!(snap.used >= snap.system_prompt_tokens + snap.message_tokens);
    }

    /// 「按需发现」在**消息明细**里（总览只有系统提示 / 消息 / 推理开销 / 空闲
    /// + 工具类目），点「消息」那一行才看得到。
    #[tokio::test]
    async fn messages_detail_breaks_out_search_tool_cost() {
        let ctx = Context::new();
        crate::bundle::install_fakes(&ctx).await.unwrap();
        let sessions = ctx.get::<Sessions>(SESSIONS).unwrap();
        sessions.append(LogEvent::ToolExecute {
            id: "call-1".into(),
            name: crate::tools::mcp::SEARCH_TOOL_NAME.into(),
            arguments: r#"{"query":"screenshot"}"#.into(),
            content: r#"{"results":[],"total_hidden_tools":95}"#.into(),
            images: Vec::new(),
            is_error: false,
        });
        let rows = |kind| {
            occupancy_detail(&ctx, kind)
                .groups
                .iter()
                .flat_map(|g| g.rows.clone())
                .collect::<Vec<_>>()
        };
        let row = rows(OccupancyKind::Messages)
            .into_iter()
            .find(|r| r.label == "按需发现")
            .expect("消息明细应列出按需发现");
        assert!(row.tokens.unwrap_or(0) > 0);
        assert!(row.note.unwrap_or_default().contains("1 次 search_tool"));
        // 没搜过就不占一行。
        let clean = Context::new();
        crate::bundle::install_fakes(&clean).await.unwrap();
        assert!(!occupancy_detail(&clean, OccupancyKind::Messages)
            .groups
            .iter()
            .flat_map(|g| &g.rows)
            .any(|r| r.label == "按需发现"));
    }

    /// 规约那一类点开来要是**它自己**的明细：层清单 + 模型实际读到的原文。
    #[tokio::test]
    async fn detail_instructions_lists_the_layers_and_the_injected_copy() {
        let dir = tempfile::tempdir().unwrap();
        let _env = cordis_base::test_env::scoped().home().cwd(dir.path());
        std::fs::write(dir.path().join("AGENTS.md"), "RULE-ONE").unwrap();
        let ctx = Context::new();
        crate::install_without_llm(&ctx).await.unwrap();
        let sessions = ctx.require::<Sessions>(SESSIONS).unwrap();
        let body = crate::prompt::project_instructions::render(&ctx).expect("rules");
        sessions.append(cordis_base::types::LogEvent::SystemReminder(body.clone()));

        let d = occupancy_detail(&ctx, OccupancyKind::Instructions);
        assert_eq!(d.kind, OccupancyKind::Instructions);
        assert_eq!(d.text.as_deref(), Some(body.as_str()), "要给注入的那份原文");
        let rows: Vec<&str> = d.groups[0].rows.iter().map(|r| r.label.as_str()).collect();
        assert!(rows.contains(&"AGENTS.md"), "{rows:?}");

        // 分类行的标签与可点开的类别同源，否则点开的是别人。
        let snap = snapshot_context(&ctx);
        assert!(
            snap.categories
                .iter()
                .any(|c| c.label == OccupancyKind::Instructions.title() && c.tokens > 0),
            "{:?}",
            snap.categories
        );
    }

    #[tokio::test]
    async fn detail_system_includes_assembled_prompt() {
        let ctx = Context::new();
        crate::bundle::install_fakes(&ctx).await.unwrap();
        let d = occupancy_detail(&ctx, OccupancyKind::System);
        assert_eq!(d.kind, OccupancyKind::System);
        let text = d.text.clone().unwrap_or_default();
        assert!(
            text.contains("test agent") || text.contains("You are"),
            "text={text}"
        );
        assert!(d.tokens > 0);
        assert!(
            d.groups
                .iter()
                .flat_map(|g| &g.rows)
                .any(|r| r.label == "基座"),
            "{d:?}"
        );
    }

    #[tokio::test]
    async fn detail_messages_lists_user() {
        let ctx = Context::new();
        crate::bundle::install_fakes(&ctx).await.unwrap();
        ctx.get::<Sessions>(SESSIONS)
            .unwrap()
            .append(LogEvent::User("hello dock".into()));
        let d = occupancy_detail(&ctx, OccupancyKind::Messages);
        assert!(
            d.groups
                .iter()
                .flat_map(|g| &g.rows)
                .any(|r| r.note.as_deref() == Some("hello dock")),
            "{d:?}"
        );
    }

    #[tokio::test]
    async fn detail_tools_lists_model_specs() {
        let ctx = Context::new();
        crate::bundle::install_fakes(&ctx).await.unwrap();
        let tools = ctx.get::<Tools>(TOOLS).unwrap();
        let body: crate::tools::registry::ToolBody = std::sync::Arc::new(|call| {
            Box::pin(async move { crate::tools::registry::tool_result(call, "") })
        });
        let _keep = tools
            .register(
                ToolSpec {
                    name: "probe".into(),
                    description: "occupancy probe".into(),
                    parameters_json: r#"{"type":"object"}"#.into(),
                },
                body,
            )
            .unwrap();
        let d = occupancy_detail(&ctx, OccupancyKind::Tools);
        assert!(
            d.groups
                .iter()
                .flat_map(|g| &g.rows)
                .any(|r| r.label == "probe"),
            "{d:?}"
        );
        assert!(d.tokens > 0);
    }

    #[tokio::test]
    async fn mcp_schemas_are_listed_but_not_counted_in_used() {
        let ctx = Context::new();
        crate::bundle::install_fakes(&ctx).await.unwrap();
        let tools = ctx.get::<Tools>(TOOLS).unwrap();
        let body: crate::tools::registry::ToolBody = std::sync::Arc::new(|call| {
            Box::pin(async move { crate::tools::registry::tool_result(call, "") })
        });
        let mcp_spec = ToolSpec {
            name: "mcp_probe__ping".into(),
            description: "mcp occupancy probe with a longer description".into(),
            parameters_json: r#"{"type":"object","properties":{"q":{"type":"string"}}}"#.into(),
        };
        let hidden = estimate_tool_definitions(std::slice::from_ref(&mcp_spec));
        let _keep = tools.register_mcp(mcp_spec, body).unwrap();
        let snap = snapshot_context(&ctx);
        let mcp_cat = snap
            .categories
            .iter()
            .find(|c| c.label == "MCP 服务器")
            .expect("MCP legend");
        assert_eq!(mcp_cat.tokens, 0, "{mcp_cat:?}");
        assert!(
            mcp_cat
                .detail
                .as_deref()
                .is_some_and(|d| d.contains("未计入窗口") && d.contains("1 个工具")),
            "{mcp_cat:?}"
        );
        let tools_detail = occupancy_detail(&ctx, OccupancyKind::Tools);
        assert!(
            !tools_detail
                .groups
                .iter()
                .flat_map(|g| &g.rows)
                .any(|r| r.label.contains("mcp_probe") || r.label == "ping"),
            "{tools_detail:?}"
        );
        let mcp = occupancy_detail(&ctx, OccupancyKind::Mcp);
        assert_eq!(mcp.tokens, 0);
        assert!(
            mcp.groups.iter().any(|g| g.heading.contains("probe")
                && g.rows
                    .iter()
                    .any(|r| r.label == "ping" && r.tokens.is_none())),
            "{mcp:?}"
        );
        assert_eq!(
            snap.used,
            snap.system_prompt_tokens
                .saturating_add(snap.message_tokens)
                .saturating_add(snap.tool_definitions_tokens)
        );
        assert!(hidden > 0);
    }

    /// 预设 `on_demand_tools` 藏起来的普通工具同样归「本地按需」，不算进工具定义。
    #[tokio::test]
    async fn preset_on_demand_tools_are_listed_as_on_demand() {
        let ctx = Context::new();
        crate::bundle::install_fakes(&ctx).await.unwrap();
        let tools = ctx.get::<Tools>(TOOLS).unwrap();
        let body: crate::tools::registry::ToolBody = std::sync::Arc::new(|call| {
            Box::pin(async move { crate::tools::registry::tool_result(call, "") })
        });
        let mut keep = Vec::new();
        for name in ["canvas_probe", crate::tools::mcp::USE_TOOL_NAME] {
            keep.push(
                tools
                    .register(
                        ToolSpec {
                            name: name.into(),
                            description: "probe".into(),
                            parameters_json: r#"{"type":"object"}"#.into(),
                        },
                        body.clone(),
                    )
                    .unwrap(),
            );
        }
        let page = ctx.isolate(crate::names::AGENT_PRESETS);
        let mut preset = crate::agent::presets::AgentPreset::new("probe");
        preset.on_demand_tools = Some(vec!["canvas_*".into()]);
        page.provide(
            crate::names::AGENT_PRESETS,
            crate::agent::presets::AgentPresets::overlay(preset),
        )
        .unwrap();

        let rows = |kind| {
            occupancy_detail(&page, kind)
                .groups
                .into_iter()
                .flat_map(|g| g.rows)
                .map(|r| r.label)
                .collect::<Vec<_>>()
        };
        let deferred = rows(OccupancyKind::Deferred);
        assert!(deferred.iter().any(|r| r == "canvas_probe"), "{deferred:?}");
        let listed = rows(OccupancyKind::Tools);
        assert!(!listed.iter().any(|r| r == "canvas_probe"), "{listed:?}");
    }

    /// 动态包工具不进采样表之后，`/context` 要把它们算进「本地按需」，
    /// 不能哪一类都不归、从面板上消失。
    #[tokio::test]
    async fn dynamic_package_tools_are_listed_as_on_demand() {
        let ctx = Context::new();
        crate::bundle::install_fakes(&ctx).await.unwrap();
        let tools = ctx.get::<Tools>(TOOLS).unwrap();
        let body: crate::tools::registry::ToolBody = std::sync::Arc::new(|call| {
            Box::pin(async move { crate::tools::registry::tool_result(call, "") })
        });
        let _keep = tools
            .register_dynamic(
                ToolSpec {
                    name: "dyn_probe".into(),
                    description: "dynamic occupancy probe".into(),
                    parameters_json: r#"{"type":"object"}"#.into(),
                },
                body,
            )
            .unwrap();

        let snap = snapshot_context(&ctx);
        let on_demand = snap
            .categories
            .iter()
            .find(|c| c.label == "本地按需")
            .expect("本地按需 legend");
        assert_eq!(on_demand.tokens, 0, "{on_demand:?}");
        let detail = occupancy_detail(&ctx, OccupancyKind::Deferred);
        assert!(
            detail
                .groups
                .iter()
                .flat_map(|g| &g.rows)
                .any(|r| r.label == "dyn_probe"),
            "{detail:?}"
        );
        let tools_detail = occupancy_detail(&ctx, OccupancyKind::Tools);
        assert!(
            !tools_detail
                .groups
                .iter()
                .flat_map(|g| &g.rows)
                .any(|r| r.label == "dyn_probe"),
            "{tools_detail:?}"
        );
    }

    /// 记忆那一类点开来要是它自己的明细：全局/工作区范围 + 实际注入的原文。
    /// 记忆走消息流，系统提示里不能再有它。
    #[tokio::test]
    async fn detail_memory_lists_the_scopes_and_the_injected_copy() {
        let dir = tempfile::tempdir().unwrap();
        let _env = cordis_base::test_env::scoped().home().cwd(dir.path());
        let ctx = Context::new();
        crate::install_without_llm(&ctx).await.unwrap();
        ctx.plugin(crate::tools::memory::tool_memory(), ())
            .unwrap()
            .wait()
            .await
            .unwrap();

        let mem = ctx.require::<crate::tools::memory::Memory>(MEMORY).unwrap();
        let _ = mem.toggle_session(); // 显式开启 session 记忆
        assert!(mem.enabled());

        let sessions = ctx.require::<Sessions>(SESSIONS).unwrap();
        let body = crate::tools::memory::render_reminder_body(&mem.root());
        sessions.append(LogEvent::SystemReminder(body.clone()));

        let d = occupancy_detail(&ctx, OccupancyKind::Memory);
        assert_eq!(d.kind, OccupancyKind::Memory);
        assert_eq!(d.text.as_deref(), Some(body.as_str()), "要给注入的那份原文");
        let rows: Vec<&str> = d.groups[0].rows.iter().map(|r| r.label.as_str()).collect();
        assert!(rows.contains(&"全局记忆 (Global)"), "{rows:?}");
        assert!(rows.contains(&"工作区记忆 (Workspace)"), "{rows:?}");

        // 分类行包含记忆，且注明已计入消息
        let snap = snapshot_context(&ctx);
        let mem_cat = snap
            .categories
            .iter()
            .find(|c| c.label == OccupancyKind::Memory.title())
            .expect("Memory legend");
        assert!(mem_cat.tokens > 0, "{mem_cat:?}");
        assert!(mem_cat.detail.as_deref().unwrap().contains("已计入消息"));

        // 系统提示里不能再有记忆段
        let sys_detail = occupancy_detail(&ctx, OccupancyKind::System);
        let sys_text = sys_detail.text.unwrap_or_default();
        assert!(
            !sys_text.contains("<memory>") && !sys_text.contains("长期记忆"),
            "System prompt must not contain memory: {sys_text}"
        );
    }

    /// 技能单项下钻：来源、文件路径、token 估算与 SKILL.md 全文。
    #[tokio::test]
    async fn skill_item_detail_reads_the_skill_file() {
        let dir = tempfile::tempdir().unwrap();
        let _env = cordis_base::test_env::scoped().home().cwd(dir.path());
        let skill_dir = dir
            .path()
            .join(".agents")
            .join("skills")
            .join("my-test-skill");
        std::fs::create_dir_all(&skill_dir).unwrap();
        std::fs::write(
            skill_dir.join("SKILL.md"),
            "---\nname: my-test-skill\ndescription: Test skill description\n---\n# My Skill Body\nHello from skill!",
        )
        .unwrap();

        let ctx = Context::new();
        crate::install_without_llm(&ctx).await.unwrap();
        ctx.plugin(crate::host::slash::slash(), ())
            .unwrap()
            .wait()
            .await
            .unwrap();
        ctx.plugin(crate::tools::skills::skills(), ())
            .unwrap()
            .wait()
            .await
            .unwrap();
        ctx.plugin(crate::tools::skills::tool_skills(), ())
            .unwrap()
            .wait()
            .await
            .unwrap();

        let d = skill_item_detail(&ctx, "my-test-skill").expect("should find my-test-skill");
        assert_eq!(d.kind, OccupancyKind::Skills);
        assert!(d.tokens > 0);
        let text = d.text.expect("should contain full SKILL.md body");
        assert!(text.contains("Hello from skill!"));
        let rows = &d.groups[0].rows;
        assert!(
            rows.iter()
                .any(|r| r.label == "文件路径"
                    && r.note.as_deref().unwrap().contains("my-test-skill"))
        );
        assert!(skill_item_detail(&ctx, "no-such-skill").is_none());
    }

    /// 工作流单项下钻：来源、token 估算与 Rhai 脚本全文。
    #[tokio::test]
    async fn workflow_item_detail_reads_the_script() {
        let dir = tempfile::tempdir().unwrap();
        let _env = cordis_base::test_env::scoped().home().cwd(dir.path());

        let ctx = Context::new();
        crate::install_without_llm(&ctx).await.unwrap();
        ctx.plugin(crate::host::slash::slash(), ())
            .unwrap()
            .wait()
            .await
            .unwrap();

        let d = workflow_item_detail(&ctx, "deep-research").expect("should find deep-research");
        assert_eq!(d.kind, OccupancyKind::Workflows);
        assert!(d.tokens > 0);
        let script = d.text.expect("should contain full rhai script");
        assert!(script.contains("deep-research") || script.contains("meta"));
        let rows = &d.groups[0].rows;
        assert!(rows
            .iter()
            .any(|r| r.label == "来源" && r.note.as_deref().unwrap().contains("builtin")));
        assert!(workflow_item_detail(&ctx, "no-such-workflow").is_none());
    }
}
