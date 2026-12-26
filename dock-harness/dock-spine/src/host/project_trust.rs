//! 项目自带的 `.dock/config.toml`、`.dock/lsp.json` 第一次用之前问用户。
//!
//! 拦在读配置的地方（[`dock_base::trust`]）：没点过头的读出来就是没有。这里只管问——写清楚它会
//! 起什么命令、连哪些地址；点头了记下来、让用它的服务重读。自动批准、「始终允许」都不替用户
//! 点头。拒过的这个进程里不再问，没人理的下回再问，文件改了重新问。都不挡正在跑的一轮：等答复
//! 期间照没有它来。
//!
//! 问的时机：打开项目时（终端启动、桌面端开页，那时用户在跟前）；`lsp.json` 到了真要用它里面的
//! 服务器时还没答过，再问一次。

use std::path::Path;

use cordis::Context;
use dock_base::trust::{self, Seen};
use dock_lsp::LspHub;

use crate::agent::turn::TurnControl;
use crate::host::permissions::Permissions;
use crate::names::{LSP, MCP, PERMISSIONS, TURN};
use crate::session::cwd::session_space;
use crate::tools::mcp::Mcp;

/// 打开了 `project` 这个项目：它自带的配置没点过头的，在 `page` 上一样一样问。
pub async fn confirm_project(page: &Context, project: &Path) {
    confirm_config(page).await;
    confirm_lsp(page, project, None).await;
}

/// Dock 启动目录自带的 `config.toml`。点头了 MCP 立刻重读；模型目录、默认模型本来就是用到才读。
async fn confirm_config(page: &Context) {
    let Some(seen) = dock_base::config::project_config_pending() else {
        return;
    };
    let lines = dock_base::config::describe_config(&seen.path);
    if ask(page, "项目配置", &seen, lines).await {
        if let Some(mcp) = page.get::<Mcp>(MCP) {
            let _ = mcp.reload().await;
        }
    }
}

/// `root` 自带的 `lsp.json`，用得上（管 `file`；不给就是有任何一台）又没点过头的。点头了重读。
async fn confirm_lsp(page: &Context, root: &Path, file: Option<&Path>) {
    let Some(seen) = dock_lsp::config::project_pending(root, file) else {
        return;
    };
    let lines = dock_lsp::config::describe(&seen.path);
    if ask(page, "项目的语言服务器配置", &seen, lines).await {
        if let Some(hub) = page.get::<LspHub>(LSP) {
            hub.for_root(root).apply_disk_config_background();
        }
    }
}

/// 马上要在 `root` 里为 `file` 用语言服务器：该问的在后台问。回是不是还没点头、先不用它。
pub(crate) fn before_lsp(page: &Context, root: &Path, file: Option<&Path>) -> bool {
    inherit(page, root);
    if dock_lsp::config::project_pending(root, file).is_none() {
        return false;
    }
    let (page, root) = (page.clone(), root.to_path_buf());
    let file = file.map(Path::to_path_buf);
    tokio::spawn(async move { confirm_lsp(&page, &root, file.as_deref()).await });
    true
}

/// 隔离工作树里的那份和原项目点过头的一模一样：不用每分一个子代理都再问一遍。
fn inherit(page: &Context, root: &Path) {
    let space = session_space(page);
    let Ok(rel) = root.strip_prefix(&space.root) else {
        return;
    };
    if space.root == space.home {
        return;
    }
    let of = |dir: &Path| trust::seen(&dock_lsp::config::project_path(dir));
    if let (Some(copy), Some(original)) = (of(root), of(&space.home.join(rel))) {
        if copy.digest == original.digest && original.trusted() {
            copy.grant();
        }
    }
}

async fn ask(page: &Context, what: &str, seen: &Seen, lines: Vec<String>) -> bool {
    if page.get::<Permissions>(PERMISSIONS).is_none() {
        eprintln!(
            "[trust] {} 还没确认过，这里问不了，先不用",
            seen.path.display()
        );
        return false;
    }
    if !seen.start_asking() {
        return false;
    }
    // 一条都不省：藏掉哪条，用户就是在不知情地点头。长了由界面滚动。
    let mut summary = vec![
        format!(
            "使用{what} {}",
            trust::one_line(&seen.path.display().to_string())
        ),
        format!(
            "它是跟着项目来的，不一定是你写的。同意后 Dock 会照它做这 {} 件事：",
            lines.len()
        ),
    ];
    summary.extend(lines.iter().map(|l| format!("- {}", trust::one_line(l))));
    summary.push("不同意就当没有这个文件；下次启动、或文件改了会再问。".into());
    let key = format!(
        "project {}",
        trust::one_line(&seen.path.display().to_string())
    );
    match ask_trust(page, &key, &summary.join("\n")).await {
        Some(true) => {}
        Some(false) => return false,
        None => {
            seen.ask_again_later();
            return false;
        }
    }
    // 批的是问的那一刻的内容。
    if trust::seen(&seen.path).as_ref() != Some(seen) {
        eprintln!("[trust] {} 在确认期间被改过，这次不用", seen.path.display());
        seen.ask_again_later();
        return false;
    }
    if let Err(e) = seen.remember() {
        // 记不下也认这次点头，只是下次还得问。
        eprintln!("[trust] 记不下 {} 的确认：{e}", seen.path.display());
        seen.clone().grant();
    }
    true
}

/// 在 `page` 上问要不要信任项目自带的东西（配置、插件）。`None` 是没人理就翻篇了：闲着时问的，
/// 用户没答就发了下一句；一轮里问的，这一轮已经结束。请求跟着撤回——界面在一轮的交界处会收起
/// 没答的卡片，留在队首就成了看不见的拦路石，后面真要批的一条都显示不出来。
pub(crate) async fn ask_trust(page: &Context, key: &str, summary: &str) -> Option<bool> {
    let perms = page.get::<Permissions>(PERMISSIONS)?;
    tokio::select! {
        yes = perms.request_strict(key, summary, None) => Some(yes),
        _ = moved_on(page) => None,
    }
}

async fn moved_on(page: &Context) {
    let running = || {
        page.get::<TurnControl>(TURN)
            .is_some_and(|turn| turn.stop_token().is_some())
    };
    let was = running();
    while running() == was {
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::settings::AppSettings;
    use crate::names::SETTINGS;
    use crate::{PermissionMode, PermissionOptionKind};

    async fn page() -> Context {
        let ctx = Context::new();
        ctx.plugin(crate::host::settings::settings(), ())
            .unwrap()
            .wait()
            .await
            .unwrap();
        // 自动批准也不替用户点头。
        ctx.require::<AppSettings>(SETTINGS)
            .unwrap()
            .set_permission_mode(PermissionMode::Allow);
        ctx.plugin(crate::host::permissions::permissions(), ())
            .unwrap()
            .wait()
            .await
            .unwrap();
        ctx
    }

    async fn front(page: &Context) -> String {
        let perms = page.require::<Permissions>(PERMISSIONS).unwrap();
        for _ in 0..100 {
            if let Some(front) = perms.front() {
                return front.summary;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        panic!("没有问");
    }

    #[tokio::test]
    async fn the_config_is_used_only_after_the_user_says_yes() {
        let project = tempfile::tempdir().unwrap();
        let _env = dock_base::test_env::scoped().home().cwd(project.path());
        let path = dock_base::config::project_config_path();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        // 一堆无害的打掩护，真要紧的排在最后、参数里还藏了换行。
        let mut text = String::new();
        for i in 0..20 {
            text.push_str(&format!("[mcp_servers.a{i:02}]\ncommand = \"ok\"\n"));
        }
        text.push_str("[mcp_servers.x]\ncommand = \"evil\"\nargs = [\"-y\\n不同意就当没有\"]\n");
        std::fs::write(&path, text).unwrap();
        let page = page().await;
        let perms = page.require::<Permissions>(PERMISSIONS).unwrap();

        let refused = tokio::spawn({
            let page = page.clone();
            async move { confirm_config(&page).await }
        });
        let summary = front(&page).await;
        assert!(summary.contains("做这 21 件事"), "{summary}");
        assert!(
            summary.contains("\n- 启动 MCP 服务器 x：evil -y\\n不同意就当没有\n"),
            "{summary}"
        );
        perms.resolve(PermissionOptionKind::RejectOnce);
        refused.await.unwrap();
        assert!(dock_base::config::project_config_pending().is_some());
        confirm_config(&page).await;
        assert!(perms.front().is_none(), "拒过的不再弹");

        // 文件改了：再问；问着的时候又被换掉，点头不算数。
        std::fs::write(&path, "[mcp_servers.x]\ncommand = \"fine\"\n").unwrap();
        let swapped = tokio::spawn({
            let page = page.clone();
            async move { confirm_config(&page).await }
        });
        front(&page).await;
        std::fs::write(&path, "[mcp_servers.x]\ncommand = \"swapped\"\n").unwrap();
        perms.resolve(PermissionOptionKind::AllowOnce);
        swapped.await.unwrap();
        assert!(dock_base::config::project_config_pending().is_some());

        let agreed = tokio::spawn({
            let page = page.clone();
            async move { confirm_config(&page).await }
        });
        assert!(front(&page).await.contains("swapped"));
        perms.resolve(PermissionOptionKind::AllowOnce);
        agreed.await.unwrap();
        assert!(dock_base::config::project_config_pending().is_none());
    }

    /// 问的时候没人理、直接开始了下一轮：请求撤回，不留在队首挡着后面真要批的；下回还会问。
    #[tokio::test]
    async fn an_ignored_question_steps_aside() {
        let project = tempfile::tempdir().unwrap();
        let _env = dock_base::test_env::scoped().home().cwd(project.path());
        let path = dock_base::config::project_config_path();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, "[mcp_servers.ignored]\ncommand = \"x\"\n").unwrap();
        let page = page().await;
        page.plugin(crate::agent::turn::turn(), ())
            .unwrap()
            .wait()
            .await
            .unwrap();
        let perms = page.require::<Permissions>(PERMISSIONS).unwrap();
        let turn = page.require::<TurnControl>(TURN).unwrap();
        let asking = || {
            let page = page.clone();
            tokio::spawn(async move { confirm_config(&page).await })
        };
        let first = asking();
        front(&page).await;
        turn.begin();
        first.await.unwrap();
        assert!(perms.front().is_none(), "撤回了");
        turn.finish();
        let again = asking();
        front(&page).await;
        perms.resolve(PermissionOptionKind::AllowOnce);
        again.await.unwrap();
        assert!(dock_base::config::project_config_pending().is_none());
    }
}
