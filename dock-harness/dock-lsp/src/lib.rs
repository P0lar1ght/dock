//! LSP 客户端引擎：按项目根起 language server（rust-analyzer 等）、跟踪打开的文档、
//! 收诊断、转发 goToDefinition / findReferences 等请求。从 Grok `LspTool` 抄来后在 Dock 里改。
//!
//! 只是库：不含插件、不知道「会话」。Dock 里把它接成 `lsp` 工具的是 dock-spine 的
//! `tools/lsp.rs`（named service `"lsp"` 挂一个 [`LspHub`]，相对路径按调用方会话的 cwd
//! 展开后再交给这里）。

pub mod capabilities;
pub mod client;
pub mod config;
pub mod config_source;
pub mod diagnostics;
pub mod dispatch;
pub mod documents;
#[cfg(any(test, feature = "test-util"))]
pub mod fake;
pub mod format;
pub mod hub;
pub mod loading;
pub mod manager;
pub mod notify;
pub mod pending;
mod process;
pub mod pull;
pub mod refresh;
pub mod restart;
pub mod setup;
pub mod start;
pub mod track;
mod types;
pub mod watch;
pub mod workspace_open;

pub use dispatch::LspBackendAdapter;
pub use hub::LspHub;
#[allow(unused_imports)]
pub use manager::{drain_lsp_diagnostics, DiagnosticsSummary, LspManager};
pub use restart::restart_monitor;
pub use setup::{
    auto_setup as lsp_auto_setup, composer_fill as lsp_composer_fill,
    status_report as lsp_status_report, LspSetupReport, LspSetupScope,
};
#[allow(unused_imports)]
pub use types::{
    DiagnosticEntry, DiagnosticSeverityLevel, FileDiagnosticEntry, LspBackend, LspConfig,
    LspOperation, LspToolInput, LspToolResult,
};
pub use watch::{EditWatch, Errors, Problem};

// ── Shared types used across submodules ─────────────────────────────────

use std::path::Path;
use std::sync::Arc;

use async_lsp::lsp_types::{Position, TextDocumentIdentifier, TextDocumentPositionParams, Url};

/// How long a reader will wait for diagnostics to arrive after an edit before
/// reporting what it has.
///
/// This is the budget the whole after-edit diagnostics path is sized against:
/// anything scheduled to happen later than this — a pull retry, say — answers
/// after the reader has already given up. Kept here, next to the pieces that
/// have to agree on it, rather than as a number at the call site.
pub const DIAGNOSTICS_DRAIN_TIMEOUT: std::time::Duration = std::time::Duration::from_millis(500);

#[derive(Debug, thiserror::Error)]
pub enum LspError {
    #[error("failed to spawn LSP server: {0}")]
    SpawnFailed(String),
    #[error("LSP server '{0}' timed out after {1:?}")]
    Timeout(String, std::time::Duration),
    #[error("LSP initialization failed: {0}")]
    InitFailed(String),
    #[error("LSP request failed: {0}")]
    RequestFailed(String),
    #[error("invalid file path")]
    InvalidPath,
}

pub type DiagnosticsNotify = Arc<tokio::sync::Notify>;
pub type LspMainLoop = async_lsp::MainLoop<async_lsp::router::Router<()>>;

pub fn file_uri(path: &Path) -> Result<Url, LspError> {
    Url::from_file_path(path).map_err(|_| LspError::InvalidPath)
}

pub fn text_document_position(
    path: &Path,
    line: u32,
    column: u32,
) -> Result<TextDocumentPositionParams, LspError> {
    Ok(TextDocumentPositionParams {
        text_document: TextDocumentIdentifier {
            uri: file_uri(path)?,
        },
        position: Position {
            line,
            character: column,
        },
    })
}
