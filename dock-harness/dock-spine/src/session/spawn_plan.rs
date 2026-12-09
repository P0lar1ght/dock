//! `session/spawn` 瀑布（docs/SUBAGENT-FORK.md 7.4）：分出一个 agent（子代理、独立会话）之前，
//! 问一下策略——要不要把它隔离进自己的工作树、给它什么提醒。
//!
//! **机制在这里，策略在插件里**：Harness 把这次派生的事实（谁派的、什么身份、带没带上下文、
//! 只不只读、在哪个目录、是不是 git 项目）交给瀑布；监听者（默认是内置的工作区策略插件）
//! 回两个决定：`isolate`、`reminder`。建工作树、钉工作区、追加提醒由调用方照决定去做。
//! 没有监听者时什么也不改：共用当前目录、不提醒。

use std::path::{Path, PathBuf};

use cordis::Context;

pub use crate::names::SESSION_SPAWN;
use crate::session::lineage::Seed;

/// 派生的是什么。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SpawnKind {
    /// `task` 派的子代理（结果交回）。
    #[default]
    Subagent,
    /// 平级的独立会话（`detach`）。
    Independent,
}

impl SpawnKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Subagent => "subagent",
            Self::Independent => "independent",
        }
    }
}

/// 一次派生的事实 + 策略的决定。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SpawnPlan {
    pub kind: SpawnKind,
    /// 派它的会话 id。
    pub parent: String,
    /// 新 agent 的身份（子代理的 agent id；独立会话还没有 id 时是空串）。
    pub identity: String,
    /// `self` 或角色名。
    pub agent: String,
    pub context: Seed,
    /// 只读角色（探索、审查……）。
    pub read_only: bool,
    /// 它要在哪个目录干活（默认 = 父会话的）。
    pub cwd: PathBuf,
    /// `cwd` 在 git 仓库里。
    pub git: bool,
    /// 决定：隔离进自己的工作树（只在 `git` 时有效）。
    pub isolate: bool,
    /// 决定：追加给它的一段系统提醒。
    pub reminder: Option<String>,
}

/// 跑一遍 `session/spawn`，回策略的决定。
pub fn plan(ctx: &Context, plan: SpawnPlan) -> SpawnPlan {
    let fallback = plan.clone();
    ctx.waterfall(SESSION_SPAWN, plan, move || fallback)
}

/// `dir` 在不在一个有提交的 git 仓库里（没有 git、不是仓库、还没提交都算不在）。
pub fn in_git_repo(dir: &Path) -> bool {
    std::process::Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["rev-parse", "--verify", "--quiet", "HEAD"])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

/// 照决定建好的隔离：工作树、它里面对应的当前目录、要告诉新 agent 的一段提醒。
#[derive(Clone, Debug)]
pub struct Isolation {
    pub iso: dock_sandbox::space::Isolated,
    pub cwd: PathBuf,
    pub reminder: String,
}

/// 从 `space` 此刻的工作区（父会话在哪棵树里干活就从哪棵建，带上它没提交的改动）给新 agent
/// 隔离出一棵工作树，放在 `$DOCK_HOME/worktrees/<tag>-<随机>/` 下，分支 `dock/<tag>-<随机>`。
pub fn isolate(
    space: &dock_sandbox::space::Space,
    cwd: &Path,
    tag: &str,
) -> Result<Isolation, String> {
    use dock_sandbox::space::{create_isolated, STORE_DIR};
    let suffix: String = crate::session::persist::new_id()
        .chars()
        .rev()
        .take(8)
        .collect();
    let store = dock_base::config::dock_home().join(STORE_DIR);
    let iso = create_isolated(&space.root, &store, &format!("{tag}-{suffix}"))?;
    let from = space
        .root
        .canonicalize()
        .unwrap_or_else(|_| space.root.clone());
    let here = cwd.canonicalize().unwrap_or_else(|_| cwd.to_path_buf());
    let mapped = iso.space.translate(&here);
    let cwd = if mapped.is_dir() && iso.space.contains(&mapped) {
        mapped
    } else {
        iso.space.root.clone()
    };
    let reminder = format!(
        "Workspace: you work in an isolated git worktree {root} (branch {branch}), created from {from} \
         including its uncommitted changes. Read, edit and run commands only there; any path under {from} \
         mentioned earlier maps to the same place under {root}. Do not modify files under {from}: your \
         changes are reported back as a diff against the starting point and merged by whoever asked for them. \
         Current directory: {cwd}",
        root = iso.space.root.display(),
        branch = iso.space.branch().unwrap_or_default(),
        from = from.display(),
        cwd = cwd.display(),
    );
    Ok(Isolation { iso, cwd, reminder })
}

/// 一轮结束时交回去的工作树报告：改了什么、在哪、怎么合回去。没改动回 `None`。
pub fn report(iso: &dock_sandbox::space::Isolated, message: &str) -> Option<String> {
    match dock_sandbox::space::isolated_report(iso, message) {
        Ok(r) if r.changed => Some(format!(
            "[worktree] Changes are in branch {branch} ({tree}), not in {home}:\n{stat}\n\
             Merge into the working tree: git -C {home} diff {base} {branch} | git -C {home} apply --3way",
            branch = r.branch,
            tree = r.tree.display(),
            home = iso.space.home.display(),
            stat = r.stat.trim_end(),
            base = iso.base,
        )),
        Ok(_) => None,
        Err(e) => Some(format!("[worktree] 没算出工作树的改动：{e}")),
    }
}
