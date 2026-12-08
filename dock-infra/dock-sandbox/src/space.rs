//! 沙箱的工作区：会话在哪里干活。
//!
//! 会话属于一个工作区，cwd 只是工作区里的「当前目录」，像 shell 一样随时可以换，不决定
//! 会话归属。工作区有两种：
//!
//! - **原地**（默认）：就是选定的项目目录，和以前一样。
//! - **工作树**：从项目所在的 git 仓库 `git worktree` 出一份独立副本（新分支、从 `HEAD`
//!   检出），改动不碰原项目，几个任务并行也不会互相踩。做完由人用 git 合回去。
//!
//! 两种都按 [`Space::home`]（选定的项目目录）归档会话，所以历史列表、按项目分组都不变。
//!
//! 本模块不认识会话和配置：放哪、叫什么都由调用方传进来。

use std::path::{Path, PathBuf};
use std::process::Command;

use serde::{Deserialize, Serialize};

/// `$DOCK_HOME` 下放工作树的目录：`<它>/<id>/<仓库名>/`。限制模式下 `$DOCK_HOME` 整个护住，
/// 只有工作区自己落在这里时放开它（见 [`crate::Policy::for_space`]）。
pub const STORE_DIR: &str = "worktrees";

/// 工作区怎么来的。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum Mode {
    /// 原地：就是选定的项目目录。
    InPlace,
    /// 工作树：项目仓库的一份 `git worktree`。
    Worktree {
        /// 工作树检出的分支（`dock/<id>`）。
        branch: String,
        /// 原仓库的 git 目录（`--git-common-dir`）：在工作树里提交要写它的 objects / refs。
        git_dir: PathBuf,
    },
}

/// 一个会话的工作区。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Space {
    /// 在这里干活：命令的默认目录、限制模式下的可写根。
    pub root: PathBuf,
    /// 选定的项目目录：会话按它归档。原地模式下和 `root` 相同。
    pub home: PathBuf,
    #[serde(flatten)]
    pub mode: Mode,
}

impl Space {
    /// 原地工作区：就在 `dir` 里。
    pub fn in_place(dir: impl Into<PathBuf>) -> Self {
        let dir = dir.into();
        Self {
            root: dir.clone(),
            home: dir,
            mode: Mode::InPlace,
        }
    }

    /// 就是选定目录本身（原地、没换过根）：落盘时不用另记。
    pub fn is_in_place(&self) -> bool {
        self.mode == Mode::InPlace && self.root == self.home
    }

    /// `path` 在不在工作区里。两边都按调用方给的写法比，调用方负责先规范化。
    pub fn contains(&self, path: &Path) -> bool {
        path.starts_with(&self.root)
    }

    /// 原项目里的路径换到工作区里的同一位置（工作树模式）；不在原项目里的原样返回。
    pub fn translate(&self, path: &Path) -> PathBuf {
        match path.strip_prefix(&self.home) {
            Ok(rel) if self.root != self.home => self.root.join(rel),
            _ => path.to_path_buf(),
        }
    }

    /// 反过来：工作区里的路径换回原项目里的同一位置。
    pub fn untranslate(&self, path: &Path) -> PathBuf {
        match path.strip_prefix(&self.root) {
            Ok(rel) if self.root != self.home => self.home.join(rel),
            _ => path.to_path_buf(),
        }
    }

    /// 工作树的分支；原地是 `None`。
    pub fn branch(&self) -> Option<&str> {
        match &self.mode {
            Mode::Worktree { branch, .. } => Some(branch),
            Mode::InPlace => None,
        }
    }

    /// 工作树要额外可写的原仓库 git 目录；原地是 `None`。
    pub fn git_dir(&self) -> Option<&Path> {
        match &self.mode {
            Mode::Worktree { git_dir, .. } => Some(git_dir),
            Mode::InPlace => None,
        }
    }

    /// 给人看的一句：「原地」或「工作树（分支 …）」。
    pub fn describe_mode(&self) -> String {
        match &self.mode {
            Mode::InPlace => "原地".into(),
            Mode::Worktree { branch, .. } => format!("工作树（分支 {branch}）"),
        }
    }
}

/// 从 `home` 所在的 git 仓库建一棵工作树：放在 `store/<id>/<仓库名>/`，新分支 `dock/<id>`，
/// 从 `HEAD` 检出。`home` 是仓库里的子目录时，工作区落在工作树里的同一个子目录。
///
/// 没提交的改动不带过去（工作树从 `HEAD` 检出）。
pub fn create_worktree(home: &Path, store: &Path, id: &str) -> Result<Space, String> {
    let home = home
        .canonicalize()
        .map_err(|e| format!("找不到 {}：{e}", home.display()))?;
    let top = git(&home, &["rev-parse", "--show-toplevel"])
        .map_err(|e| format!("{} 不在 git 仓库里，建不了工作树（{e}）", home.display()))?;
    let top = PathBuf::from(top)
        .canonicalize()
        .map_err(|e| format!("找不到仓库根：{e}"))?;
    git(&home, &["rev-parse", "--verify", "--quiet", "HEAD"])
        .map_err(|_| "仓库还没有提交，建不了工作树".to_string())?;
    let common = PathBuf::from(git(&home, &["rev-parse", "--git-common-dir"])?);
    let git_dir = if common.is_absolute() {
        common
    } else {
        home.join(common)
    };
    let git_dir = git_dir.canonicalize().unwrap_or(git_dir);
    let rel = home
        .strip_prefix(&top)
        .unwrap_or(Path::new(""))
        .to_path_buf();
    let name = top
        .file_name()
        .map(|n| n.to_os_string())
        .unwrap_or_else(|| "repo".into());
    let tree = store.join(id).join(name);
    if tree.exists() {
        return Err(format!("{} 已经存在", tree.display()));
    }
    if let Some(parent) = tree.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("建 {}：{e}", parent.display()))?;
    }
    let branch = format!("dock/{id}");
    let out = Command::new("git")
        .arg("-C")
        .arg(&top)
        .args(["worktree", "add", "--quiet", "-b", &branch])
        .arg(&tree)
        .arg("HEAD")
        .output()
        .map_err(|e| format!("跑不了 git：{e}"))?;
    if !out.status.success() {
        return Err(format!(
            "git worktree add 失败：{}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    let tree = tree.canonicalize().unwrap_or(tree);
    let root = tree.join(rel);
    // `home` 是没进版本库的子目录时，工作树里没有它。
    std::fs::create_dir_all(&root).map_err(|e| format!("建 {}：{e}", root.display()))?;
    Ok(Space {
        root,
        home,
        mode: Mode::Worktree { branch, git_dir },
    })
}

/// 给分出来的 agent 隔离出的工作树（docs/SUBAGENT-FORK.md 7.4）：从 `home` 的仓库建一棵，
/// **带上 `home` 现在没提交的改动**（已跟踪的经 `git stash create` 拍下应用进去，不动原工作区；
/// 没跟踪的文件原样拷过去），再把它们提交成一个基线提交。之后这棵树里的提交就只是 agent
/// 自己的改动，[`isolated_report`] 按基线算 diff。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Isolated {
    pub space: Space,
    /// 基线提交：agent 开工时这棵树的样子（父会话的 HEAD + 当时没提交的改动）。
    pub base: String,
}

pub fn create_isolated(home: &Path, store: &Path, id: &str) -> Result<Isolated, String> {
    let space = create_worktree(home, store, id)?;
    let Mode::Worktree { .. } = &space.mode else {
        return Err("没建出工作树".into());
    };
    let top = git(&space.home, &["rev-parse", "--show-toplevel"])?;
    let top = PathBuf::from(top);
    let tree_top = git(&space.root, &["rev-parse", "--show-toplevel"])?;
    let tree_top = PathBuf::from(tree_top);
    // 已跟踪文件的改动：`stash create` 只造一个提交、不碰工作区。
    let stash = git(&top, &["stash", "create"]).unwrap_or_default();
    if !stash.is_empty() {
        git(&tree_top, &["stash", "apply", "--quiet", &stash])
            .map_err(|e| format!("把没提交的改动带进工作树失败：{e}"))?;
    }
    // 没跟踪的文件（不在 .gitignore 里的）原样拷过去。
    let untracked =
        git(&top, &["ls-files", "--others", "--exclude-standard", "-z"]).unwrap_or_default();
    for rel in untracked.split('\0').filter(|r| !r.is_empty()) {
        let from = top.join(rel);
        let to = tree_top.join(rel);
        if let Some(parent) = to.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let _ = std::fs::copy(&from, &to);
    }
    commit_all(&tree_top, "dock: 开工时父会话没提交的改动（基线）")?;
    let base = git(&tree_top, &["rev-parse", "HEAD"])?;
    Ok(Isolated { space, base })
}

/// 这棵树里 agent 做过什么：先把没提交的改动提交进它的分支，再按基线算。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IsolatedReport {
    pub branch: String,
    /// 工作树目录。
    pub tree: PathBuf,
    /// 相对基线改了东西没有。
    pub changed: bool,
    /// `git diff --stat` 的结果（没改动是空串）。
    pub stat: String,
}

pub fn isolated_report(iso: &Isolated, message: &str) -> Result<IsolatedReport, String> {
    let Mode::Worktree { branch, .. } = &iso.space.mode else {
        return Err("不是工作树".into());
    };
    let tree_top = PathBuf::from(git(&iso.space.root, &["rev-parse", "--show-toplevel"])?);
    commit_all(&tree_top, message)?;
    let stat = git(&tree_top, &["diff", "--stat", &iso.base, "HEAD"])?;
    Ok(IsolatedReport {
        branch: branch.clone(),
        tree: tree_top,
        changed: !stat.trim().is_empty(),
        stat,
    })
}

/// 收掉隔离出的工作树：删目录（`git worktree remove --force`），分支相对基线没有提交时一并删掉；
/// 有提交的分支留着（还没合回去的改动在那上面）。
pub fn remove_isolated(iso: &Isolated) -> Result<(), String> {
    let Mode::Worktree { branch, .. } = &iso.space.mode else {
        return Ok(());
    };
    let tree_top = PathBuf::from(git(&iso.space.root, &["rev-parse", "--show-toplevel"])?);
    let empty = git(
        &tree_top,
        &["rev-list", "--count", &format!("{}..HEAD", iso.base)],
    )
    .map(|n| n.trim() == "0")
    .unwrap_or(false);
    let home_top = git(&iso.space.home, &["rev-parse", "--show-toplevel"])?;
    git(
        Path::new(&home_top),
        &[
            "worktree",
            "remove",
            "--force",
            &tree_top.display().to_string(),
        ],
    )?;
    if empty {
        let _ = git(Path::new(&home_top), &["branch", "-D", branch]);
    }
    Ok(())
}

/// 收尾时怎么处理的（[`settle_isolated`]）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Settled {
    /// 工作树删掉了（没改动，或改动已经在原工作区里了）。
    pub removed: bool,
    pub changed: bool,
    pub branch: String,
}

/// agent 收掉时：没改动、或它的改动已经进了原工作区（照合回命令 `git diff 基线 分支 | git apply`
/// 合进去的，分支不会是 HEAD 的祖先，所以看这份改动能不能从原工作区反向打回去）→ 删工作树；
/// 还有没合进去的改动就留着（分支和工作树都在）。
pub fn settle_isolated(iso: &Isolated) -> Result<Settled, String> {
    let Mode::Worktree { branch, .. } = &iso.space.mode else {
        return Err("不是工作树".into());
    };
    let report = isolated_report(iso, "dock: agent 收尾时还没提交的改动")?;
    let merged = report.changed && {
        let patch = git(&report.tree, &["diff", "--binary", &iso.base, "HEAD"])?;
        let home_top = git(&iso.space.home, &["rev-parse", "--show-toplevel"])?;
        apply_check_reverse(Path::new(&home_top), &patch)
    };
    let removed = !report.changed || merged;
    if removed {
        remove_isolated(iso)?;
    }
    Ok(Settled {
        removed,
        changed: report.changed,
        branch: branch.clone(),
    })
}

/// 这份补丁能不能从 `top` 的工作区反向打回去（= 改动已经在里面了）。
fn apply_check_reverse(top: &Path, patch: &str) -> bool {
    use std::io::Write;
    let Ok(mut child) = Command::new("git")
        .arg("-C")
        .arg(top)
        .args(["apply", "--check", "-R", "-"])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
    else {
        return false;
    };
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(patch.as_bytes());
    }
    child.wait().is_ok_and(|s| s.success())
}

/// 把工作区里所有改动（含新文件、删除）提交掉；没东西可提交就什么也不做。没配 git 身份的机器
/// 用一个固定的身份，免得提交失败。
fn commit_all(top: &Path, message: &str) -> Result<(), String> {
    git(top, &["add", "-A"])?;
    if git(top, &["diff", "--cached", "--quiet"]).is_ok() {
        return Ok(());
    }
    git(
        top,
        &[
            "-c",
            "user.name=Dock",
            "-c",
            "user.email=dock@localhost",
            "commit",
            "--quiet",
            "--no-verify",
            "-m",
            message,
        ],
    )
    .map(|_| ())
}

fn git(dir: &Path, args: &[&str]) -> Result<String, String> {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .map_err(|e| format!("跑不了 git：{e}"))?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).trim().to_string());
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(dir: &Path, args: &[&str]) {
        let ok = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(args)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_AUTHOR_NAME", "t")
            .env("GIT_AUTHOR_EMAIL", "t@example.com")
            .env("GIT_COMMITTER_NAME", "t")
            .env("GIT_COMMITTER_EMAIL", "t@example.com")
            .status()
            .unwrap()
            .success();
        assert!(ok, "git {args:?}");
    }

    fn repo() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().canonicalize().unwrap().join("proj");
        std::fs::create_dir_all(repo.join("sub")).unwrap();
        std::fs::write(repo.join("sub/a.txt"), "a").unwrap();
        run(&repo, &["init", "--quiet"]);
        run(&repo, &["add", "."]);
        run(&repo, &["commit", "--quiet", "-m", "init"]);
        (dir, repo)
    }

    /// 隔离出的工作树带上父会话没提交的改动（已跟踪的、新文件）作基线；agent 的改动按基线算 diff；
    /// 没改动的收掉时连分支一起删，有改动的分支留着。原工作区一个字节不动。
    #[test]
    fn an_isolated_tree_carries_uncommitted_changes_and_reports_only_the_agents_own() {
        if Command::new("git").arg("--version").output().is_err() {
            return;
        }
        let (dir, repo) = repo();
        std::fs::write(repo.join("sub/a.txt"), "dirty").unwrap();
        std::fs::write(repo.join("new.txt"), "untracked").unwrap();
        let store = dir.path().join("trees");

        let iso = create_isolated(&repo, &store, "agent-1").unwrap();
        let tree = iso.space.root.clone();
        assert_eq!(
            std::fs::read_to_string(tree.join("sub/a.txt")).unwrap(),
            "dirty"
        );
        assert_eq!(
            std::fs::read_to_string(tree.join("new.txt")).unwrap(),
            "untracked"
        );
        assert_eq!(
            std::fs::read_to_string(repo.join("sub/a.txt")).unwrap(),
            "dirty",
            "原工作区不动"
        );

        let quiet = isolated_report(&iso, "nothing").unwrap();
        assert!(!quiet.changed, "基线之后没改：{}", quiet.stat);

        std::fs::write(tree.join("sub/b.txt"), "by agent").unwrap();
        let report = isolated_report(&iso, "agent work").unwrap();
        assert!(report.changed);
        assert!(report.stat.contains("sub/b.txt"), "{}", report.stat);
        assert!(
            !report.stat.contains("a.txt"),
            "父会话原有的改动不算 agent 的：{}",
            report.stat
        );
        assert!(report.branch.starts_with("dock/"));

        remove_isolated(&iso).unwrap();
        assert!(!tree.exists(), "工作树删了");
        let branches = git(&repo, &["branch", "--list", &report.branch]).unwrap();
        assert!(!branches.is_empty(), "有改动的分支留着");

        // 有改动但还没合：收尾时留着；照合回命令合进原工作区之后再收尾：删工作树。
        let kept = create_isolated(&repo, &store, "agent-3").unwrap();
        std::fs::write(kept.space.root.join("c.txt"), "agent").unwrap();
        let settled = settle_isolated(&kept).unwrap();
        assert!(settled.changed && !settled.removed, "{settled:?}");
        assert!(kept.space.root.exists());
        let tree_top =
            PathBuf::from(git(&kept.space.root, &["rev-parse", "--show-toplevel"]).unwrap());
        let patch = git(&tree_top, &["diff", "--binary", &kept.base, "HEAD"]).unwrap();
        let mut apply = Command::new("git")
            .arg("-C")
            .arg(&repo)
            .args(["apply", "-"])
            .stdin(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        {
            use std::io::Write;
            apply
                .stdin
                .take()
                .unwrap()
                .write_all(patch.as_bytes())
                .unwrap();
        }
        assert!(apply.wait().unwrap().success());
        let settled = settle_isolated(&kept).unwrap();
        assert!(settled.removed, "合进去之后删：{settled:?}");

        // 没改动的：收掉时分支也删。
        let idle = create_isolated(&repo, &store, "agent-2").unwrap();
        let Mode::Worktree { branch, .. } = idle.space.mode.clone() else {
            unreachable!()
        };
        remove_isolated(&idle).unwrap();
        assert!(git(&repo, &["branch", "--list", &branch])
            .unwrap()
            .is_empty());
    }

    #[test]
    fn in_place_round_trips_through_json_and_maps_paths_to_itself() {
        let space = Space::in_place("/work/proj");
        assert!(space.is_in_place());
        let json = serde_json::to_value(&space).unwrap();
        assert_eq!(json["mode"], "in_place");
        assert_eq!(serde_json::from_value::<Space>(json).unwrap(), space);
        let p = Path::new("/work/proj/src/a.rs");
        assert_eq!(space.translate(p), p);
        assert!(space.contains(p));
        assert!(!space.contains(Path::new("/work/other")));
    }

    #[test]
    fn a_worktree_checks_out_head_on_its_own_branch_and_keeps_the_subdir() {
        if Command::new("git").arg("--version").output().is_err() {
            return;
        }
        let (dir, repo) = repo();
        // 没提交的改动不带过去。
        std::fs::write(repo.join("sub/a.txt"), "dirty").unwrap();
        let store = dir.path().join("trees");
        let space = create_worktree(&repo.join("sub"), &store, "t1").unwrap();

        assert_eq!(space.home, repo.join("sub"));
        assert_eq!(space.branch(), Some("dock/t1"));
        assert!(
            space.root.ends_with("t1/proj/sub"),
            "{}",
            space.root.display()
        );
        assert_eq!(
            std::fs::read_to_string(space.root.join("a.txt")).unwrap(),
            "a"
        );
        assert_eq!(space.git_dir(), Some(repo.join(".git").as_path()));
        // 原项目里的位置换到工作树里的同一位置，再换回来。
        let inner = space.translate(&repo.join("sub/deep"));
        assert_eq!(inner, space.root.join("deep"));
        assert_eq!(space.untranslate(&inner), repo.join("sub/deep"));

        let json = serde_json::to_value(&space).unwrap();
        assert_eq!(json["mode"], "worktree");
        assert_eq!(serde_json::from_value::<Space>(json).unwrap(), space);

        // 同一个 id 不覆盖。
        assert!(create_worktree(&repo, &store, "t1").is_err());
    }

    #[test]
    fn outside_a_repo_there_is_no_worktree() {
        let dir = tempfile::tempdir().unwrap();
        let err = create_worktree(dir.path(), &dir.path().join("trees"), "x").unwrap_err();
        assert!(err.contains("不在 git 仓库里"), "{err}");
    }
}
