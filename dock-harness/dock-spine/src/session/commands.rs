//! 会话本身的斜杠命令：`/new` `/resume` `/usage` `/context` `/tree`。
//!
//! 命令体收到的是调用方那一页的 ctx，在里面 live-lookup。换掉整份实时日志之后
//! 不用通知谁：`Sessions` 自己发 `session/reset`，投影这一页的宿主跟着重建。

use cordis::{plugin, Context, Inject, Plugin};
use dock_base::usage::session_usage_block_text;

use crate::host::slash::{register_commands, slash_handler, SlashCommand, SlashOutcome};
use crate::names::{AGENT_PRESETS, GOAL, SESSIONS, SLASH, SUBAGENTS};
use crate::session::log::Sessions;
use crate::session::resume_preset::{apply_restored_preset, ApplyRestoredPreset};
use crate::{AgentPresets, Goal, Subagents};

pub fn session_commands() -> Plugin {
    plugin("command-session", Inject::from([SLASH]), |ctx, _: &()| {
        register_commands(
            ctx,
            vec![
                SlashCommand::host("new", "开始新会话", slash_handler(|page, _| new(page))),
                SlashCommand::host(
                    "resume",
                    "恢复上次会话",
                    slash_handler(|page, _| resume(page)),
                ),
                SlashCommand::host(
                    "usage",
                    "查看本会话用量（Tab 切到占用）",
                    slash_handler(|page, _| usage(page)),
                )
                .aliases(&["cost"]),
                SlashCommand::host(
                    "context",
                    "查看上下文占用",
                    slash_handler(|_, _| SlashOutcome::Menu("context".into())),
                ),
                SlashCommand::host(
                    "tree",
                    "列出这个会话所在的会话树（从哪分出来、分出去了谁）",
                    slash_handler(|page, _| tree(page)),
                ),
            ],
        )?;
        Ok(None)
    })
}

fn no_sessions() -> SlashOutcome {
    SlashOutcome::notice("会话", "会话服务未挂载。")
}

fn new(page: &Context) -> SlashOutcome {
    let Some(sessions) = page.get::<Sessions>(SESSIONS) else {
        return no_sessions();
    };
    // 旧会话还在跑的子代理一起收掉，再放开派生。只收这一页的：`"subagents"` 是全局
    // 一份、按父会话分账，`cancel_all` 会波及别的分页。
    if let Some(sub) = page.get::<Subagents>(SUBAGENTS) {
        sub.cancel_session(sessions.identity());
        sub.open_admission_for(sessions.identity());
    }
    sessions.archive_current();
    sessions.clear();
    if let Some(goal) = page.get::<Goal>(GOAL) {
        goal.clear();
    }
    SlashOutcome::Applied("已开始新会话".into())
}

fn resume(page: &Context) -> SlashOutcome {
    let Some(sessions) = page.get::<Sessions>(SESSIONS) else {
        return no_sessions();
    };
    let Some(item) = sessions.archived().into_iter().next() else {
        return SlashOutcome::notice("恢复会话", "没有可恢复的会话。");
    };
    let stamped = item.preset_id.clone();
    sessions.archive_current();
    if !sessions.restore(&item.id) {
        return SlashOutcome::notice("恢复会话", "没有可恢复的会话。");
    }
    if let Some(presets) = page.get::<AgentPresets>(AGENT_PRESETS) {
        if let ApplyRestoredPreset::Failed { id, error } =
            apply_restored_preset(&presets, stamped.as_deref())
        {
            eprintln!("dock: /resume preset `{id}` not applied: {error}");
        }
    }
    SlashOutcome::Applied("已恢复上次会话".into())
}

fn usage(page: &Context) -> SlashOutcome {
    let Some(sessions) = page.get::<Sessions>(SESSIONS) else {
        return no_sessions();
    };
    SlashOutcome::notice(
        "本会话用量",
        session_usage_block_text(&sessions.prompt_usage()),
    )
}

/// `/tree`（docs/SUBAGENT-FORK.md 第 9 节）：按来源把这个会话所在的整棵树列出来——跨目录读落盘名册，
/// 当前这一个标出来，每个分支写怎么分出来的。还没落盘的会话没有来源，只列它自己。
fn tree(page: &Context) -> SlashOutcome {
    let Some(sessions) = page.get::<Sessions>(SESSIONS) else {
        return no_sessions();
    };
    let current = sessions.live_session_id();
    if current.is_empty() {
        return SlashOutcome::notice("会话树", "这个会话还没落盘，没有来源也没有分支。");
    }
    let roster = page
        .get::<crate::session::roster::Roster>(crate::names::ROSTER)
        .map(|r| r.list())
        .unwrap_or_else(|| crate::session::roster::Roster::new().list());
    let mut nodes: Vec<TreeNode> = roster
        .into_iter()
        .map(|e| TreeNode {
            id: e.id,
            title: e.title,
            lineage: e.lineage,
        })
        .collect();
    // 名册有缓存：刚分出来 / 刚改了标题的当前会话按实时的来。
    nodes.retain(|n| n.id != current);
    nodes.push(TreeNode {
        id: current.clone(),
        title: sessions
            .live_title()
            .unwrap_or_else(|| "当前会话".to_string()),
        lineage: sessions.lineage(),
    });
    SlashOutcome::notice("会话树", render_tree(&nodes, &current))
}

/// 一个会话在树里的样子（名册项 / 实时会话的公共部分）。
#[derive(Clone, Debug)]
struct TreeNode {
    id: String,
    title: String,
    lineage: Option<crate::session::lineage::Lineage>,
}

/// 怎么分出来的：「模型分出 · 空白 · 第 1 轮」。
fn origin_label(l: &crate::session::lineage::Lineage) -> String {
    use crate::session::lineage::{Origin, Seed};
    let who = if l.from.is_some() {
        "升格"
    } else {
        match l.by {
            Origin::Model => "模型分出",
            Origin::User => "分出",
            Origin::Workflow => "工作流",
            Origin::Plugin => "插件起的",
        }
    };
    let how = match l.context {
        Seed::Fork => "带上下文",
        Seed::Empty => "空白",
    };
    match l.at.turn {
        Some(t) => format!("{who} · {how} · 第 {} 轮", t + 1),
        None => format!("{who} · {how}"),
    }
}

/// 把 `current` 所在的树画成文字：先找根（来源里记的 `root`，找不到就顺着 `parent` 往上），再从根往下列。
fn render_tree(nodes: &[TreeNode], current: &str) -> String {
    use std::collections::HashMap;
    let by_id: HashMap<&str, &TreeNode> = nodes.iter().map(|n| (n.id.as_str(), n)).collect();
    let mut root = current.to_string();
    let mut guard = 0;
    while let Some(parent) = by_id
        .get(root.as_str())
        .and_then(|n| n.lineage.as_ref())
        .map(|l| l.parent.clone())
        .filter(|p| by_id.contains_key(p.as_str()))
    {
        root = parent;
        guard += 1;
        if guard > 64 {
            break;
        }
    }
    let mut kids: HashMap<&str, Vec<&TreeNode>> = HashMap::new();
    for n in nodes {
        if let Some(l) = &n.lineage {
            if l.parent != n.id {
                kids.entry(l.parent.as_str()).or_default().push(n);
            }
        }
    }
    for list in kids.values_mut() {
        list.sort_by_key(|n| n.lineage.as_ref().map_or(0, |l| l.time));
    }
    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();
    #[allow(clippy::too_many_arguments)] // 递归要带着画线的前缀和全局表，拆结构体只是搬家
    fn walk<'a>(
        node: &'a TreeNode,
        prefix: &str,
        last: bool,
        top: bool,
        current: &str,
        kids: &HashMap<&str, Vec<&'a TreeNode>>,
        seen: &mut std::collections::HashSet<&'a str>,
        out: &mut Vec<String>,
    ) {
        if !seen.insert(node.id.as_str()) {
            return;
        }
        let branch = if top {
            ""
        } else if last {
            "└─ "
        } else {
            "├─ "
        };
        let title = if node.title.trim().is_empty() {
            "新对话"
        } else {
            node.title.trim()
        };
        let origin = match (&node.lineage, top) {
            (Some(l), false) => format!("  （{}）", origin_label(l)),
            _ => String::new(),
        };
        let here = if node.id == current {
            "  ← 当前"
        } else {
            ""
        };
        out.push(format!("{prefix}{branch}{title}{origin}{here}"));
        let next = if top {
            String::new()
        } else if last {
            format!("{prefix}   ")
        } else {
            format!("{prefix}│  ")
        };
        let children = kids.get(node.id.as_str()).cloned().unwrap_or_default();
        let n = children.len();
        for (i, child) in children.into_iter().enumerate() {
            walk(child, &next, i + 1 == n, false, current, kids, seen, out);
        }
    }
    if let Some(node) = by_id.get(root.as_str()) {
        walk(node, "", true, true, current, &kids, &mut seen, &mut out);
    }
    if out.len() <= 1 {
        return format!(
            "{}\n\n这个会话没有从别处分出来，也还没分出去别的会话。",
            out.join("\n")
        );
    }
    out.join("\n")
}

#[cfg(test)]
mod tree_tests {
    use super::*;
    use crate::session::lineage::{ForkPoint, Lineage, Origin, Seed};

    fn node(
        id: &str,
        title: &str,
        parent: Option<(&str, Origin, Seed, Option<usize>, u64)>,
    ) -> TreeNode {
        TreeNode {
            id: id.into(),
            title: title.into(),
            lineage: parent.map(|(p, by, context, turn, time)| Lineage {
                parent: p.into(),
                root: "r".into(),
                at: ForkPoint { events: 0, turn },
                context,
                agent: "self".into(),
                by,
                task: None,
                time,
                from: None,
                promoted: None,
                base: None,
            }),
        }
    }

    #[test]
    fn the_tree_starts_at_the_root_and_marks_the_current_session() {
        let nodes = vec![
            node("r", "主线", None),
            node(
                "a",
                "分支 A",
                Some(("r", Origin::User, Seed::Fork, Some(1), 1)),
            ),
            node(
                "b",
                "分支 B",
                Some(("r", Origin::Model, Seed::Empty, Some(2), 2)),
            ),
            node(
                "a1",
                "A 的分支",
                Some(("a", Origin::Plugin, Seed::Empty, None, 3)),
            ),
            node("x", "无关的会话", None),
        ];
        let text = render_tree(&nodes, "a1");
        assert_eq!(
            text,
            "主线\n\
             ├─ 分支 A  （分出 · 带上下文 · 第 2 轮）\n\
             │  └─ A 的分支  （插件起的 · 空白）  ← 当前\n\
             └─ 分支 B  （模型分出 · 空白 · 第 3 轮）"
        );
        assert!(!text.contains("无关"));
    }

    #[test]
    fn a_lone_session_says_it_has_no_branches() {
        let text = render_tree(&[node("r", "主线", None)], "r");
        assert!(text.starts_with("主线"), "{text}");
        assert!(text.contains("还没分出去"), "{text}");
    }
}
