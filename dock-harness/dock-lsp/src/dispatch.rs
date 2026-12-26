//! Bridges xai-grok-tools LspBackend trait to LspManager.
//!
//! `dispatch_on_sockets` is a thin router; each LSP operation has its own helper.

use std::path::PathBuf;
use std::sync::Arc;

use tokio::sync::Mutex as TokioMutex;

use async_lsp::lsp_types::{
    self, DocumentSymbolParams, DocumentSymbolResponse, GotoDefinitionParams,
    GotoDefinitionResponse, HoverParams, Location, ReferenceContext, ReferenceParams,
    SymbolInformation, TextDocumentIdentifier, TextDocumentPositionParams, WorkspaceSymbolParams,
};
use async_lsp::LanguageServer;

use super::{LspToolInput, LspToolResult};

use super::config::REQUEST_TIMEOUT;
use super::format::{
    flatten_document_symbols, format_locations_labeled, format_symbols, markup_string_to_text,
};
use super::manager::LspManager;
use super::track::Tracker;
use super::{file_uri, text_document_position, LspError};

// ── Public adapter ──────────────────────────────────────────────────────

pub struct LspBackendAdapter {
    lsp_manager: Arc<TokioMutex<LspManager>>,
    tracker: Tracker,
}

impl LspBackendAdapter {
    pub fn new(lsp_manager: Arc<TokioMutex<LspManager>>) -> Self {
        Self {
            tracker: Tracker::new(lsp_manager.clone()),
            lsp_manager,
        }
    }

    /// 这份 LSP 绑定的项目根。
    pub async fn workspace_root(&self) -> PathBuf {
        self.lsp_manager.lock().await.workspace_root.clone()
    }

    /// `/lsp` 写完 lsp.json：重读配置，之前没起来的允许马上再试。
    pub fn apply_disk_config_background(&self) {
        let lsp_manager = self.lsp_manager.clone();
        tokio::spawn(async move { lsp_manager.lock().await.reload() });
    }

    /// `who` 这段会话刚改了 `path`（绝对路径）；`before` 是改之前的内容，新文件没有。
    /// 管它的服务器没起就在后台起。立刻返回，结果用 [`Self::news`] 取。
    pub fn edited(&self, who: &str, path: &std::path::Path, before: Option<String>) {
        self.tracker.edited(who, path, before);
    }

    /// 读过 `path`：之后改动牵连到它时看得见。不起服务器。
    pub fn seen(&self, path: &std::path::Path) {
        self.tracker.seen(path);
    }

    /// `who` 的改动带出来、它还不知道的错误，按文件排，只有 error 一级。`all` 连没改的文件
    /// 一起看。最多等 `limit`；服务器还在起、还在建索引就不等，下次再取。
    pub async fn news(
        &self,
        who: &str,
        all: bool,
        limit: std::time::Duration,
    ) -> Vec<(PathBuf, Vec<super::Problem>)> {
        self.tracker.news(who, all, limit).await
    }

    /// 备好这次查询要问的服务器（一般一台，按符号名搜是全部）。
    async fn sockets(&self, input: &LspToolInput) -> Result<DispatchSockets, String> {
        if matches!(input.operation, super::LspOperation::WorkspaceSymbol) {
            let mut last = Err(self.nothing_configured().await);
            for name in super::start::all_servers(&self.lsp_manager).await {
                last = match super::start::ensure(&self.lsp_manager, &name).await {
                    Err(e) if last.is_err() => Err(e),
                    _ => Ok(()),
                };
            }
            last?;
            let mut mgr = self.lsp_manager.lock().await;
            for name in mgr.clients.keys().cloned().collect::<Vec<_>>() {
                mgr.resync(&name);
            }
            return Ok(DispatchSockets::All(mgr.all_sockets()));
        }
        let path = match input.file_path.as_deref() {
            Some(fp) => super::config::resolve_tool_path(fp),
            None => return Err("Required: file_path.".into()),
        };
        let Some((server, _)) = super::start::server_for(&self.lsp_manager, &path).await else {
            return Err(if self.lsp_manager.lock().await.servers.is_empty() {
                self.nothing_configured().await
            } else {
                format!("No LSP server configured for {}", path.display())
            });
        };
        super::start::ensure(&self.lsp_manager, &server)
            .await
            .map_err(|e| format!("LSP startup failed: {e}"))?;
        let mut mgr = self.lsp_manager.lock().await;
        mgr.socket_for_file(&path)
            .map(DispatchSockets::One)
            .ok_or_else(|| format!("No LSP server running for {}", path.display()))
    }

    async fn nothing_configured(&self) -> String {
        let root = self.workspace_root().await;
        format!(
            "No LSP servers configured. Install the language server for this project \
             (rust-analyzer, typescript-language-server, gopls, clangd, …) on PATH, or add it to \
             {} or {} (see docs/tools/lsp.md).",
            dock_base::config::dock_home().join("lsp.json").display(),
            root.join(".dock").join("lsp.json").display(),
        )
    }

    /// 这次问到的服务器里，还在看项目的那台在忙什么；都看完了是 `None`。
    async fn loading(&self, input: &LspToolInput) -> Option<String> {
        let mgr = self.lsp_manager.lock().await;
        let asked = input.file_path.as_deref().and_then(|fp| {
            super::config::resolve_server(&mgr.servers, &super::config::resolve_tool_path(fp))
        });
        let mut clients = mgr.clients.iter().filter(|(name, _)| match &asked {
            Some((server, _)) => *name == server,
            None => true,
        });
        clients.find_map(|(_, c)| c.loading.busy())
    }
}

impl Drop for LspBackendAdapter {
    fn drop(&mut self) {
        tracing::debug!("LspBackendAdapter dropping, initiating LSP shutdown");
        let mgr = self.lsp_manager.clone();
        let _ = tokio::runtime::Handle::try_current().map(|handle| {
            handle.spawn(async move {
                mgr.lock().await.shutdown().await;
            })
        });
    }
}

/// 服务器自己回的错（不是参数写错）。
const SERVER_ERROR: &str = "LSP error: ";
/// 「内容刚变过」「我先取消了」：协议里的意思是请重问，不是真出错。
const ASK_AGAIN: [&str; 2] = ["-32801", "-32802"];
/// 建索引期间查不到东西时，最多再等多久。
const LOADING_LIMIT: std::time::Duration = std::time::Duration::from_secs(15);

#[async_trait::async_trait]
impl super::LspBackend for LspBackendAdapter {
    async fn dispatch(&self, input: &LspToolInput) -> LspToolResult {
        let deadline = std::time::Instant::now() + LOADING_LIMIT;
        loop {
            let sockets = match self.sockets(input).await {
                Ok(sockets) => sockets,
                Err(e) => return err_result(e),
            };
            // Lock dropped — dispatch on cloned socket(s).
            let result = dispatch_on_sockets(input, sockets).await;
            // 项目还没看完时，「没有」不算数，服务器报错也多半是因为没看完。参数写错的直接回。
            let unsure = match result.is_error {
                true => result.text.starts_with(SERVER_ERROR),
                false => super::format::is_empty_answer(&result.text),
            };
            if !unsure {
                return result;
            }
            let expired = std::time::Instant::now() >= deadline;
            let ask_again = ASK_AGAIN.iter().any(|code| result.text.contains(code));
            let Some(doing) = self.loading(input).await else {
                if ask_again && !expired {
                    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                    continue;
                }
                return result;
            };
            if expired {
                let doing = match doing.as_str() {
                    "" => String::new(),
                    what => format!(" ({what})"),
                };
                return err_result(format!(
                    "The language server is still loading the project{doing}, so an empty answer \
                     does not mean there is nothing. Ask again later, or use grep for now."
                ));
            }
            tokio::time::sleep(std::time::Duration::from_millis(250)).await;
        }
    }

    async fn drain_diagnostics(
        &self,
        timeout: std::time::Duration,
    ) -> Option<super::manager::DiagnosticsSummary> {
        super::manager::drain_lsp_diagnostics(&self.lsp_manager, timeout).await
    }

    async fn read_diagnostics(
        &self,
        paths: &[std::path::PathBuf],
    ) -> Vec<super::FileDiagnosticEntry> {
        // Open files that aren't tracked yet so the LSP can analyze them.
        for path in paths {
            if let Some((server, _)) = super::start::server_for(&self.lsp_manager, path).await {
                if super::start::ensure(&self.lsp_manager, &server)
                    .await
                    .is_ok()
                {
                    let _ = self.lsp_manager.lock().await.socket_for_file(path);
                }
            }
        }

        // Wait briefly after opening files. This is the native-LSP analogue of
        // the IDE wait between TrackModel and the second diagnostics call:
        // opening/tracking a file starts analysis, while diagnostics arrive
        // later through publishDiagnostics.
        let notify = {
            let mgr = self.lsp_manager.lock().await;
            mgr.diagnostics_ready.clone()
        };
        let notified = notify.notified();
        let _ = tokio::time::timeout(std::time::Duration::from_millis(1000), notified).await;

        // Collect diagnostics from all clients for the requested paths.
        let mgr = self.lsp_manager.lock().await;
        let mut results = Vec::new();
        for path in paths {
            let uri = match super::file_uri(path) {
                Ok(u) => u,
                Err(_) => continue,
            };
            let uri_str = uri.to_string();
            let mut file_diagnostics = Vec::new();

            for client in mgr.clients.values() {
                for d in client.diagnostics.items(&uri_str) {
                    let severity = match d.severity {
                        Some(async_lsp::lsp_types::DiagnosticSeverity::ERROR) => {
                            super::DiagnosticSeverityLevel::Error
                        }
                        Some(async_lsp::lsp_types::DiagnosticSeverity::WARNING) => {
                            super::DiagnosticSeverityLevel::Warning
                        }
                        _ => continue,
                    };
                    file_diagnostics.push(super::DiagnosticEntry {
                        severity,
                        // LSP uses 0-based positions; convert to 1-based
                        // for display (L{line}:{column}).
                        line: d.range.start.line + 1,
                        column: d.range.start.character + 1,
                        message: d.message.clone(),
                        source: d.source.clone(),
                        code: None,
                        is_stale: false,
                    });
                }
            }

            results.push(super::FileDiagnosticEntry {
                path: path.display().to_string(),
                diagnostics: file_diagnostics,
            });
        }
        results
    }
}

// ── Internal types ──────────────────────────────────────────────────────

enum DispatchSockets {
    One(async_lsp::ServerSocket),
    All(Vec<async_lsp::ServerSocket>),
}

fn err_result(msg: String) -> LspToolResult {
    LspToolResult {
        text: msg,
        is_error: true,
    }
}

fn ok_result(text: String) -> LspToolResult {
    LspToolResult {
        text,
        is_error: false,
    }
}

fn require_position(input: &LspToolInput) -> Result<(PathBuf, TextDocumentPositionParams), String> {
    let (Some(fp), Some(line), Some(character)) = (&input.file_path, input.line, input.character)
    else {
        return Err("Required: file_path, line, character.".into());
    };
    let path = super::config::resolve_tool_path(fp);
    let params = text_document_position(&path, line, character).map_err(|e| format!("{e}"))?;
    Ok((path, params))
}

/// Awaits an LSP request future with a standard timeout and error mapping.
async fn timed_request<F, T, E>(fut: F) -> Result<T, LspError>
where
    F: std::future::Future<Output = Result<T, E>>,
    E: std::fmt::Display,
{
    tokio::time::timeout(REQUEST_TIMEOUT, fut)
        .await
        .map_err(|_| LspError::RequestFailed("request timed out".into()))?
        .map_err(|e| LspError::RequestFailed(format!("{e}")))
}

/// Distinguishes validation errors (missing params) from LSP protocol errors.
enum DispatchError {
    /// Missing or invalid input parameters.
    Validation(String),
    /// LSP request failed or timed out.
    Lsp(LspError),
}

impl From<String> for DispatchError {
    fn from(msg: String) -> Self {
        Self::Validation(msg)
    }
}

impl From<LspError> for DispatchError {
    fn from(e: LspError) -> Self {
        Self::Lsp(e)
    }
}

// ── Router ──────────────────────────────────────────────────────────────

async fn dispatch_on_sockets(input: &LspToolInput, sockets: DispatchSockets) -> LspToolResult {
    use super::LspOperation;

    match sockets {
        DispatchSockets::One(mut socket) => {
            let result = match input.operation {
                LspOperation::GoToDefinition => dispatch_goto(input, &mut socket, true).await,
                LspOperation::GoToImplementation => dispatch_goto(input, &mut socket, false).await,
                LspOperation::FindReferences => dispatch_references(input, &mut socket).await,
                LspOperation::Hover => dispatch_hover(input, &mut socket).await,
                LspOperation::DocumentSymbol => dispatch_document_symbols(input, &mut socket).await,
                LspOperation::WorkspaceSymbol => unreachable!(),
            };
            match result {
                Ok(text) => ok_result(text),
                Err(DispatchError::Validation(msg)) => err_result(msg),
                Err(DispatchError::Lsp(e)) => {
                    tracing::warn!(error = %e, "LSP tool failed");
                    err_result(format!("{SERVER_ERROR}{e}"))
                }
            }
        }
        DispatchSockets::All(sockets) => dispatch_workspace_symbols(input, sockets).await,
    }
}

// ── Per-operation helpers ───────────────────────────────────────────────

/// Handles both GoToDefinition and GoToImplementation (same params/response shape).
async fn dispatch_goto(
    input: &LspToolInput,
    socket: &mut async_lsp::ServerSocket,
    is_definition: bool,
) -> Result<String, DispatchError> {
    let (_path, pos) = require_position(input)?;
    let params = GotoDefinitionParams {
        text_document_position_params: pos,
        work_done_progress_params: Default::default(),
        partial_result_params: Default::default(),
    };
    let label = if is_definition {
        "Definition"
    } else {
        "Implementations"
    };
    let fut = if is_definition {
        socket.definition(params)
    } else {
        socket.implementation(params)
    };
    let response = timed_request(fut).await?;
    let locs = parse_goto_response(response);
    Ok(format_locations_labeled(label, &locs))
}

async fn dispatch_references(
    input: &LspToolInput,
    socket: &mut async_lsp::ServerSocket,
) -> Result<String, DispatchError> {
    let (_path, pos) = require_position(input)?;
    let params = ReferenceParams {
        text_document_position: pos,
        context: ReferenceContext {
            include_declaration: true,
        },
        work_done_progress_params: Default::default(),
        partial_result_params: Default::default(),
    };
    let result = timed_request(socket.references(params)).await?;
    Ok(format_locations_labeled(
        "References",
        &result.unwrap_or_default(),
    ))
}

async fn dispatch_hover(
    input: &LspToolInput,
    socket: &mut async_lsp::ServerSocket,
) -> Result<String, DispatchError> {
    let (_path, pos) = require_position(input)?;
    let params = HoverParams {
        text_document_position_params: pos,
        work_done_progress_params: Default::default(),
    };
    let result = timed_request(socket.hover(params)).await?;
    Ok(result
        .map(|h| match h.contents {
            lsp_types::HoverContents::Scalar(ms) => markup_string_to_text(ms),
            lsp_types::HoverContents::Array(arr) => arr
                .into_iter()
                .map(markup_string_to_text)
                .collect::<Vec<_>>()
                .join("\n"),
            lsp_types::HoverContents::Markup(mc) => mc.value,
        })
        .unwrap_or_else(|| super::format::NO_HOVER.to_string()))
}

async fn dispatch_document_symbols(
    input: &LspToolInput,
    socket: &mut async_lsp::ServerSocket,
) -> Result<String, DispatchError> {
    let Some(ref fp) = input.file_path else {
        return Err(DispatchError::Validation("Required: file_path.".into()));
    };
    let uri = file_uri(&super::config::resolve_tool_path(fp))?;
    let params = DocumentSymbolParams {
        text_document: TextDocumentIdentifier { uri: uri.clone() },
        work_done_progress_params: Default::default(),
        partial_result_params: Default::default(),
    };
    let result = timed_request(socket.document_symbol(params)).await?;
    Ok(match result {
        Some(DocumentSymbolResponse::Flat(s)) => format_symbols(&s),
        Some(DocumentSymbolResponse::Nested(n)) => {
            let mut flat = Vec::new();
            flatten_document_symbols(&n, &uri, &mut flat);
            format_symbols(&flat)
        }
        None => format_symbols(&[]),
    })
}

async fn dispatch_workspace_symbols(
    input: &LspToolInput,
    sockets: Vec<async_lsp::ServerSocket>,
) -> LspToolResult {
    let Some(ref query) = input.query else {
        return err_result("Required: query (string).".into());
    };
    let mut all_symbols = Vec::new();
    let mut last_err: Option<String> = None;
    for mut s in sockets {
        let params = WorkspaceSymbolParams {
            query: query.to_string(),
            work_done_progress_params: Default::default(),
            partial_result_params: Default::default(),
        };
        match tokio::time::timeout(REQUEST_TIMEOUT, s.symbol(params)).await {
            Ok(Ok(Some(lsp_types::WorkspaceSymbolResponse::Flat(symbols)))) => {
                all_symbols.extend(symbols)
            }
            Ok(Ok(Some(lsp_types::WorkspaceSymbolResponse::Nested(ws)))) => {
                all_symbols.extend(ws.into_iter().map(workspace_symbol_to_info));
            }
            Ok(Ok(None)) => {}
            Ok(Err(e)) => last_err = Some(format!("{e}")),
            Err(_) => last_err = Some("request timed out".into()),
        }
    }
    if all_symbols.is_empty() {
        match last_err {
            Some(msg) => err_result(format!("{SERVER_ERROR}{msg}")),
            None => ok_result(format_symbols(&[])),
        }
    } else {
        ok_result(format_symbols(&all_symbols))
    }
}

// ── Response converters ─────────────────────────────────────────────────

fn parse_goto_response(response: Option<GotoDefinitionResponse>) -> Vec<Location> {
    match response {
        Some(GotoDefinitionResponse::Scalar(l)) => vec![l],
        Some(GotoDefinitionResponse::Array(l)) => l,
        Some(GotoDefinitionResponse::Link(links)) => links
            .into_iter()
            .map(|link| Location {
                uri: link.target_uri,
                range: link.target_selection_range,
            })
            .collect(),
        None => vec![],
    }
}

fn workspace_symbol_to_info(ws: lsp_types::WorkspaceSymbol) -> SymbolInformation {
    let loc = match ws.location {
        lsp_types::OneOf::Left(l) => l,
        lsp_types::OneOf::Right(d) => Location {
            uri: d.uri,
            range: Default::default(),
        },
    };
    #[allow(deprecated)]
    SymbolInformation {
        name: ws.name,
        kind: ws.kind,
        tags: ws.tags,
        deprecated: None,
        location: loc,
        container_name: ws.container_name,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{command_on_path, LspServerConfig};
    use crate::notify::ToolNotificationHandle;
    use crate::{LspBackend, LspOperation, LspToolInput};
    use std::collections::{BTreeMap, HashMap};
    use std::sync::Arc;

    #[tokio::test]
    #[ignore = "needs rust-analyzer on PATH; starts a real language server"]
    async fn rust_analyzer_hover_when_on_path() {
        assert!(
            command_on_path("rust-analyzer"),
            "rust-analyzer must be on PATH"
        );
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("Cargo.toml"),
            "[package]\nname = \"lsp_smoke\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
        )
        .unwrap();
        std::fs::create_dir_all(dir.path().join("src")).unwrap();
        let src = dir.path().join("src/lib.rs");
        std::fs::write(&src, "pub fn hello() -> i32 { 1 }\n").unwrap();

        let mut extensions = HashMap::new();
        extensions.insert(".rs".into(), "rust".into());
        let mut servers = BTreeMap::new();
        servers.insert(
            "rust-analyzer".into(),
            LspServerConfig {
                command: "rust-analyzer".into(),
                extensions,
                startup_timeout: Some(20_000),
                ..Default::default()
            },
        );
        let mgr = Arc::new(tokio::sync::Mutex::new(crate::LspManager::new(
            servers,
            dir.path().canonicalize().unwrap(),
            true,
            ToolNotificationHandle::noop(),
        )));
        let adapter = LspBackendAdapter::new(mgr);
        let input = LspToolInput {
            operation: LspOperation::Hover,
            file_path: Some(src.display().to_string()),
            line: Some(0),
            character: Some(7),
            query: None,
        };
        // 刚起来、还在建索引就问：等它看完再答，不回「没有」。
        let result = adapter.dispatch(&input).await;
        assert!(
            !result.is_error && result.text.contains("hello"),
            "{}",
            result.text
        );
    }

    /// 还在建索引时查不到：等它看完，拿那时的回答；不把「还没看完」说成「没有」。
    #[tokio::test]
    async fn an_answer_while_indexing_is_not_final() {
        use std::sync::atomic::Ordering;
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().canonicalize().unwrap().join("a.x");
        std::fs::write(&file, "DEF a\n").unwrap();
        let fake = Arc::new(crate::fake::Fake::default());
        fake.loading.store(true, Ordering::Relaxed);
        let config: LspServerConfig = serde_json::from_value(serde_json::json!({
            "command": fake.serve().await,
            "transport": "socket",
            "extensionToLanguage": { ".x": "x" },
        }))
        .unwrap();
        let adapter =
            LspBackendAdapter::new(Arc::new(tokio::sync::Mutex::new(crate::LspManager::new(
                BTreeMap::from([("fake".to_string(), config)]),
                dir.path().to_path_buf(),
                true,
                ToolNotificationHandle::noop(),
            ))));
        // 参数不全直接回，不等它看完。
        let from = std::time::Instant::now();
        let bad = serde_json::json!({ "operation": "hover", "file_path": file });
        let bad = serde_json::from_value(bad).unwrap();
        assert!(adapter.dispatch(&bad).await.text.contains("Required"));
        assert!(from.elapsed() < std::time::Duration::from_millis(300));

        let from = std::time::Instant::now();
        tokio::spawn({
            let fake = fake.clone();
            async move {
                tokio::time::sleep(std::time::Duration::from_millis(400)).await;
                fake.hover.store(true, Ordering::Relaxed);
                fake.loading.store(false, Ordering::Relaxed);
            }
        });
        let input = serde_json::from_value(serde_json::json!({
            "operation": "hover", "file_path": file, "line": 0, "character": 0
        }))
        .unwrap();
        let result = adapter.dispatch(&input).await;
        assert_eq!(result.text, "found it");
        assert!(from.elapsed() >= std::time::Duration::from_millis(400));
    }
}
