//! 按需起语言服务器：用到哪种文件，才起管它的那一台。
//!
//! 起一台要几百毫秒到一两分钟（jdtls），期间不占 manager 的锁——别的语言照常用。
//! 起不来的记下原因，过一阵再试；闲久了自己停，把内存还回去。

use std::path::Path;
use std::sync::{Arc, Weak};
use std::time::Duration;

use tokio::sync::{Mutex, OwnedSemaphorePermit};

use super::client::LspClient;
use super::config::{self, LspServerConfig};
use super::manager::LspManager;

/// 起不来（没装、崩了）之后多久再试。
const RETRY_AFTER: Duration = Duration::from_secs(300);
/// 这么久没人用就停。rust-analyzer 看大项目要占几个 GB。
const IDLE_LIMIT: Duration = Duration::from_secs(600);
const IDLE_POLL: Duration = Duration::from_secs(60);

type Shared = Arc<Mutex<LspManager>>;

/// 管 `path` 的服务器名和语言 id。先看 `lsp.json`，没配就按文件找自带的。
pub async fn server_for(manager: &Shared, path: &Path) -> Option<(String, String)> {
    let mut mgr = manager.lock().await;
    mgr.load();
    if let Some(hit) = config::resolve_server(&mgr.servers, path) {
        // 自带的只管有项目标志的文件：为别的文件认出来的，不能顺手管上旁边的散文件。
        if !mgr.detected.contains(&hit.0) {
            return Some(hit);
        }
    }
    let (name, cfg) = config::default_for(&mgr.workspace_root, path)?;
    mgr.detected.insert(name.clone());
    mgr.servers.entry(name).or_insert(cfg);
    config::resolve_server(&mgr.servers, path)
}

/// 这个项目认得出来的所有服务器（按符号名全项目搜时用）。
pub async fn all_servers(manager: &Shared) -> Vec<String> {
    let root = manager.lock().await.workspace_root.clone();
    // 要往下翻几层目录，放到阻塞线程上，也不占锁。
    let found = tokio::task::spawn_blocking(move || config::detect_defaults(&root))
        .await
        .unwrap_or_default();
    let mut mgr = manager.lock().await;
    mgr.load();
    for (name, cfg) in found {
        let taken = |ext: &String| mgr.servers.values().any(|c| c.extensions.contains_key(ext));
        if !cfg.extensions.keys().any(taken) {
            mgr.detected.insert(name.clone());
            mgr.servers.insert(name, cfg);
        }
    }
    mgr.servers.keys().cloned().collect()
}

/// 确保 `name` 在跑；正在起就等它。
pub async fn ensure(manager: &Shared, name: &str) -> Result<(), String> {
    loop {
        let mut changed = {
            let mut mgr = manager.lock().await;
            if mgr.shutting_down {
                return Err("the project was closed".into());
            }
            if let Some(client) = mgr.clients.get(name) {
                if !client.main_loop.is_finished() {
                    mgr.touch(name);
                    return Ok(());
                }
                // 开了 restartOnCrash 的归 restart_monitor 管，一秒内会接手。
                if mgr.servers.get(name).is_some_and(|c| c.restart_on_crash()) {
                    return Err(format!("{name} crashed and is being restarted"));
                }
                mgr.drop_client(name);
                mgr.fail(name, format!("{name} exited unexpectedly"));
            }
            if let Some((error, at)) = mgr.failed.get(name) {
                if at.elapsed() < RETRY_AFTER {
                    return Err(error.clone());
                }
            }
            if !mgr.starting.contains(name) {
                let config = mgr
                    .servers
                    .get(name)
                    .cloned()
                    .ok_or_else(|| format!("{name} is not configured"))?;
                let permit = mgr.reserve_slot()?;
                mgr.starting.insert(name.to_string());
                tokio::spawn(start_one(
                    Arc::downgrade(manager),
                    name.to_string(),
                    config,
                    mgr.workspace_root.clone(),
                    mgr.alloc_lifecycle_id(),
                    mgr.diagnostics_ready.clone(),
                    permit,
                ));
            }
            mgr.changed.subscribe()
        };
        if changed.changed().await.is_err() {
            return Err("the project was closed".into());
        }
    }
}

async fn start_one(
    manager: Weak<Mutex<LspManager>>,
    name: String,
    config: LspServerConfig,
    root: std::path::PathBuf,
    lifecycle_id: u64,
    notify: super::DiagnosticsNotify,
    permit: Option<OwnedSemaphorePermit>,
) {
    let restart = config.restart_on_crash();
    let started = LspClient::start(name.clone(), lifecycle_id, config, &root, notify).await;
    // manager 没了就在这里把 client 丢掉（Drop 会杀掉进程）。
    let Some(manager) = manager.upgrade() else {
        return;
    };
    let mut mgr = manager.lock().await;
    mgr.starting.remove(&name);
    match started {
        Ok(mut client) => {
            let scope = mgr.process_scope.clone();
            // 会话那边已经收摊：刚起的子进程在登记时就被杀了，别装一台死的。
            if !client.enroll(scope.as_ref()) || scope.is_some_and(|s| s.is_closed()) {
                mgr.shutting_down = true;
            }
            if !mgr.shutting_down {
                tracing::info!(server = %name, "LSP server ready");
                mgr.clients.insert(name.clone(), client);
                mgr.permits.extend(permit.map(|p| (name.clone(), p)));
                mgr.failed.remove(&name);
                mgr.touch(&name);
                if restart {
                    tokio::spawn(crate::restart_monitor(
                        Arc::downgrade(&manager),
                        name.clone(),
                    ));
                }
                tokio::spawn(stop_when_idle(Arc::downgrade(&manager), name));
            }
        }
        Err(e) => {
            tracing::warn!(server = %name, error = %e, "failed to start LSP server");
            mgr.fail(&name, e.to_string());
        }
    }
    mgr.changed.send_replace(());
}

/// 闲够了就停。停掉之后下次用到会重新起。
async fn stop_when_idle(manager: Weak<Mutex<LspManager>>, name: String) {
    loop {
        tokio::time::sleep(IDLE_POLL).await;
        let Some(manager) = manager.upgrade() else {
            return;
        };
        let mut mgr = manager.lock().await;
        if mgr.starting.contains(&name) {
            continue; // 崩了正在重启
        }
        if !mgr.clients.contains_key(&name) {
            return;
        }
        if mgr.idle_for(&name) < IDLE_LIMIT {
            continue;
        }
        let client = mgr.drop_client(&name);
        drop(mgr);
        if let Some(client) = client {
            tracing::info!(server = %name, "stopping idle LSP server");
            client.shutdown().await;
        }
        return;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::notify::ToolNotificationHandle;
    use std::collections::BTreeMap;

    fn manager(command: &str) -> Shared {
        let config: LspServerConfig = serde_json::from_value(serde_json::json!({
            "command": command, "extensionToLanguage": { ".x": "x" }
        }))
        .unwrap();
        Arc::new(Mutex::new(LspManager::new(
            BTreeMap::from([("fake".to_string(), config)]),
            std::env::temp_dir(),
            true,
            ToolNotificationHandle::noop(),
        )))
    }

    /// 起不来：同时来问的都拿到原因，不会各起一次；过一阵之前不再试。
    #[tokio::test]
    async fn a_failed_start_answers_everyone_and_is_not_retried_at_once() {
        let mgr = manager("/nonexistent/language-server");
        let (a, b) = tokio::join!(ensure(&mgr, "fake"), ensure(&mgr, "fake"));
        assert!(a.unwrap_err().contains("nonexistent"));
        assert!(b.is_err());
        let started = mgr.lock().await.next_lifecycle_id;
        assert!(ensure(&mgr, "fake").await.is_err());
        assert_eq!(mgr.lock().await.next_lifecycle_id, started, "没有再起");
        assert!(ensure(&mgr, "nope").await.is_err());
    }

    /// 起一台慢的不占锁：这期间照样能问别的。
    #[tokio::test]
    async fn starting_a_server_does_not_hold_the_manager() {
        let mgr = manager("sleep");
        mgr.lock().await.servers.get_mut("fake").unwrap().args = vec!["1".into()];
        let waiting = tokio::spawn({
            let mgr = mgr.clone();
            async move { ensure(&mgr, "fake").await }
        });
        tokio::time::sleep(Duration::from_millis(100)).await;
        let got = tokio::time::timeout(Duration::from_millis(500), mgr.lock()).await;
        assert!(got.expect("锁拿得到").starting.contains("fake"));
        waiting.abort();
    }

    /// 在项目目录里起，不跟着 Dock 的进程目录：jdtls 按它决定缓存放哪，共用一份会串。
    #[tokio::test]
    async fn servers_run_in_the_project_directory() {
        let dir = tempfile::tempdir().unwrap();
        let mgr = manager("sh");
        {
            let mut mgr = mgr.lock().await;
            mgr.workspace_root = dir.path().canonicalize().unwrap();
            mgr.servers.get_mut("fake").unwrap().args = vec!["-c".into(), "pwd > here".into()];
        }
        assert!(ensure(&mgr, "fake").await.is_err(), "它不会说 LSP");
        let here = std::fs::read_to_string(dir.path().join("here")).unwrap();
        assert_eq!(Path::new(here.trim()), dir.path().canonicalize().unwrap());
    }

    #[tokio::test]
    async fn no_more_servers_than_slots() {
        let mgr = manager("sleep");
        let slots = Arc::new(tokio::sync::Semaphore::new(1));
        let _taken = slots.clone().try_acquire_owned().unwrap();
        mgr.lock().await.slots = Some(slots);
        let e = ensure(&mgr, "fake").await.unwrap_err();
        assert!(e.contains("language servers"), "{e}");
        assert!(mgr.lock().await.failed.is_empty(), "腾出位置就能起");
    }
}
