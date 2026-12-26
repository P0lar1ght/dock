//! Manages multiple LSP servers, routes by file extension, collects diagnostics.

#![allow(dead_code)] // Grok-copied API kept for later wiring.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use async_lsp::lsp_types::{Diagnostic, DiagnosticSeverity, Url};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

use super::client::LspClient;
use super::config::LspServerConfig;
use super::pending::{PendingEdits, PendingPolicy};
use super::process::ProcessScope;
use super::{file_uri, DiagnosticsNotify};

#[cfg(test)]
use super::format::{format_locations_labeled, format_symbols};

pub struct DiagnosticsSummary {
    pub text: String,
    pub file_count: usize,
    pub diagnostic_count: usize,
}

/// How many diagnostics one file may contribute to a summary.
///
/// A file with forty errors is usually one mistake seen forty times, and the
/// fortieth line teaches the reader nothing the first ten did not.
const MAX_PER_FILE: usize = 10;

/// How many a whole summary may carry.
///
/// A refresh re-opens every document at once, so without a ceiling the first
/// one on a large solution could put every problem in the workspace into a
/// single tool result.
const MAX_PER_SUMMARY: usize = 30;

/// What a drain found: the lines to show, and the counts that go with them.
#[derive(Default)]
struct CollectedDiagnostics {
    lines: Vec<String>,
    file_count: usize,
    /// Reportable diagnostics found, including any the caps left out — the
    /// counts describe what the servers said, not what survived the trim.
    diagnostic_count: usize,
    shown: usize,
}

/// One server's open documents, to be asked about again after it said its
/// answers were out of date.
struct Reopened {
    server_name: String,
    lifecycle_id: u64,
    documents: Vec<(String, i32)>,
}

impl CollectedDiagnostics {
    /// Add the reportable diagnostics for one file. A file with nothing worth
    /// showing — clean, or only hints and information — adds no header.
    ///
    /// Errors come before warnings, and both are capped, so what survives a
    /// trim is the part worth reading. The line each was reported on breaks
    /// ties, so the order does not depend on how the server happened to sort
    /// them.
    fn append_file(&mut self, uri: &str, items: Vec<Diagnostic>) {
        let mut reportable: Vec<(&str, &Diagnostic)> = items
            .iter()
            .filter_map(|d| match d.severity {
                Some(DiagnosticSeverity::ERROR) => Some(("error", d)),
                Some(DiagnosticSeverity::WARNING) => Some(("warn", d)),
                _ => None,
            })
            .collect();
        reportable.sort_by_key(|(label, d)| (*label != "error", d.range.start.line));
        self.diagnostic_count += reportable.len();

        // How many this file may contribute, given what the summary has room
        // for. Applying it here rather than counting inside the loop means the
        // header is only written when something follows it.
        let room = MAX_PER_FILE.min(MAX_PER_SUMMARY.saturating_sub(self.shown));
        let showing: Vec<_> = reportable.into_iter().take(room).collect();
        if showing.is_empty() {
            return;
        }

        let display_path = uri.strip_prefix("file://").unwrap_or(uri); // Unix-only
        self.lines.push(format!("{display_path}:"));
        self.file_count += 1;
        self.shown += showing.len();

        for (label, d) in showing {
            let msg = d
                .message
                .replace("</lsp-diagnostics>", "&lt;/lsp-diagnostics&gt;")
                .replace("</system-reminder>", "&lt;/system-reminder&gt;");
            self.lines
                .push(format!("  {label}[L{}]: {msg}", d.range.start.line + 1));
        }
    }

    /// The line that tells the reader something was left out, if anything was.
    ///
    /// Silently truncating would be worse than not reporting at all: the reader
    /// would take a partial list for the whole truth and conclude the rest of
    /// the file was fine.
    fn trimmed_note(&self) -> Option<String> {
        let hidden = self.diagnostic_count.saturating_sub(self.shown);
        (hidden > 0).then(|| format!("… and {hidden} more not shown"))
    }
}

/// 一台服务器同时开着的文件数。TypeScript 这类只看开着的文件，开多了又占内存又慢。
const MAX_OPEN: usize = 40;
/// 再大的文件不送。
pub(crate) const MAX_DOCUMENT: u64 = 1024 * 1024;

/// 送出去的那一版在盘上长什么样（修改时间、大小）。
pub type Stamp = Option<(std::time::SystemTime, u64)>;

fn stamp(path: &Path) -> Stamp {
    let meta = std::fs::metadata(path).ok()?;
    Some((meta.modified().ok()?, meta.len()))
}

pub struct LspManager {
    pub servers: BTreeMap<String, LspServerConfig>,
    pub clients: HashMap<String, LspClient>,
    pub workspace_root: PathBuf,
    /// 读过 `lsp.json` 没有。
    pub loaded: bool,
    /// `servers` 里哪些是没配过、按项目标志认出来的。
    pub detected: HashSet<String>,
    /// 正在起（或崩了正在重启）的。
    pub starting: HashSet<String>,
    /// 起不来的：原因、什么时候。
    pub failed: HashMap<String, (String, Instant)>,
    /// 有一台起好了、或者没起来。
    pub changed: tokio::sync::watch::Sender<()>,
    pub last_used: HashMap<String, Instant>,
    /// 服务器 → 开着的文件和送过去的那一版，最近用过的在后。
    pub open: HashMap<String, Vec<(PathBuf, Stamp)>>,
    /// 几个项目一共最多开几台（[`crate::LspHub`] 给的），和每台占着的名额。
    pub slots: Option<Arc<Semaphore>>,
    pub permits: HashMap<String, OwnedSemaphorePermit>,
    pub tools_enabled: bool,
    pub pending_diagnostics_by_server: HashMap<String, PendingEdits>,
    /// How long a file is held waiting for a verdict, and how long a silent
    /// server is blocked on. Configurable so a test can exercise the real drain
    /// without spending the production durations waiting.
    pub pending_policy: PendingPolicy,
    pub diagnostics_ready: DiagnosticsNotify,
    pub shutting_down: bool,
    pub next_lifecycle_id: u64,
    pub notification_handle: crate::notify::ToolNotificationHandle,
    /// When set, each spawned server's process group is registered here so the
    /// agent can reap the language-server trees on session close. `None` outside
    /// an agent session.
    pub process_scope: Option<ProcessScope>,
}

impl Default for LspManager {
    fn default() -> Self {
        Self {
            servers: BTreeMap::new(),
            clients: HashMap::new(),
            workspace_root: PathBuf::from("/tmp"),
            loaded: false,
            detected: HashSet::new(),
            starting: HashSet::new(),
            failed: HashMap::new(),
            changed: tokio::sync::watch::Sender::new(()),
            last_used: HashMap::new(),
            open: HashMap::new(),
            slots: None,
            permits: HashMap::new(),
            tools_enabled: false,
            pending_diagnostics_by_server: HashMap::new(),
            pending_policy: PendingPolicy::default(),
            diagnostics_ready: Arc::new(tokio::sync::Notify::new()),
            shutting_down: false,
            next_lifecycle_id: 1,
            notification_handle: crate::notify::ToolNotificationHandle::noop(),
            process_scope: None,
        }
    }
}

impl LspManager {
    pub fn new(
        servers: BTreeMap<String, LspServerConfig>,
        workspace_root: PathBuf,
        tools_enabled: bool,
        notification_handle: crate::notify::ToolNotificationHandle,
    ) -> Self {
        let workspace_root = match workspace_root.canonicalize() {
            Ok(p) => p,
            Err(_) => workspace_root,
        };
        Self {
            servers,
            workspace_root,
            tools_enabled,
            notification_handle,
            ..Self::default()
        }
    }

    /// Attach the session process scope so spawned servers are enrolled for
    /// reclaim.
    pub fn with_process_scope(mut self, scope: Option<ProcessScope>) -> Self {
        self.process_scope = scope;
        self
    }

    pub fn alloc_lifecycle_id(&mut self) -> u64 {
        let lifecycle_id = self.next_lifecycle_id;
        self.next_lifecycle_id = self.next_lifecycle_id.saturating_add(1);
        lifecycle_id
    }

    /// Start waiting for the server's verdict on `uri`.
    ///
    /// `version` is the document version the change was sent as — a verdict on
    /// that version or a later one settles it, and one on an earlier version
    /// does not. See [`PendingEdits`].
    pub fn mark_uri_pending_diagnostics(
        &mut self,
        server_name: &str,
        lifecycle_id: u64,
        uri: Url,
        version: i32,
    ) {
        let policy = self.pending_policy;
        self.pending_diagnostics_by_server
            .entry(server_name.to_string())
            .or_insert_with(|| PendingEdits::new(policy))
            .mark(lifecycle_id, uri.as_str(), version, Instant::now());
    }

    /// 把这几个文件盘上的内容送给 `server`；不在了的、太大的关掉。
    pub fn sync(&mut self, server: &str, paths: &[PathBuf]) {
        for path in paths {
            // 先记时间再读：读完又被改，下次对不上会重新送。
            let at = stamp(path);
            let text = match at {
                Some((_, len)) if len <= MAX_DOCUMENT => std::fs::read_to_string(path).ok(),
                _ => None,
            };
            match text {
                Some(text) => self.show(server, path, &text, at),
                None => self.close(server, path),
            }
        }
    }

    /// 给 `server` 看 `path` 的内容是 `text`。`at` 是这份内容在盘上的样子，不是盘上那份就是
    /// `None`。
    pub fn show(&mut self, server: &str, path: &Path, text: &str, at: Stamp) {
        let Some((_, lang)) = super::config::resolve_server(&self.servers, path) else {
            return;
        };
        let Some(client) = self.clients.get_mut(server) else {
            return;
        };
        match at {
            Some(_) => client.notify_file_change(path, text, &lang),
            None => client.notify_unsaved(path, text, &lang),
        };
        let open = self.open.entry(server.to_string()).or_default();
        open.retain(|(p, _)| p != path);
        open.push((path.to_path_buf(), at));
        if open.len() > MAX_OPEN {
            let oldest = open[0].0.clone();
            self.close(server, &oldest);
        }
    }

    fn close(&mut self, server: &str, path: &Path) {
        if let Some(open) = self.open.get_mut(server) {
            open.retain(|(p, _)| p != path);
        }
        if let (Some(client), Ok(uri)) = (self.clients.get_mut(server), file_uri(path)) {
            client.close_document(&uri);
        }
    }

    /// 开着的文件里，盘上已经不是送过去的那一版的重新送：被命令（`sed`、`cargo fmt`、切分支）
    /// 改过，服务器还拿着旧内容，报的行号和错误都是假的。
    pub fn resync(&mut self, server: &str) {
        let open = self.open.get(server);
        let moved: Vec<PathBuf> = open
            .into_iter()
            .flatten()
            // 正拿改之前的内容记底的（没有对应的盘上版本）不动，记完自己会送新的。
            .filter(|(path, sent)| sent.is_some() && stamp(path) != *sent)
            .map(|(path, _)| path.clone())
            .collect();
        self.sync(server, &moved);
    }

    /// 第一次用到时读 `lsp.json`。
    pub fn load(&mut self) {
        if !std::mem::replace(&mut self.loaded, true) {
            for (name, cfg) in super::config::configured(&self.workspace_root) {
                self.servers.entry(name).or_insert(cfg);
            }
        }
    }

    /// 配置变了：重读，之前没起来的允许马上再试。正在跑的不动。
    pub fn reload(&mut self) {
        self.servers.clear();
        self.detected.clear();
        self.failed.clear();
        self.loaded = false;
        self.load();
    }

    /// 刚用过它：闲置从这里重新数。
    pub fn touch(&mut self, server: &str) {
        self.last_used.insert(server.to_string(), Instant::now());
    }

    pub fn idle_for(&self, server: &str) -> std::time::Duration {
        self.last_used
            .get(server)
            .map(Instant::elapsed)
            .unwrap_or_default()
    }

    pub fn fail(&mut self, server: &str, error: String) {
        self.failed
            .insert(server.to_string(), (error, Instant::now()));
    }

    /// 摘下一台，连它占的名额一起放掉。
    pub fn drop_client(&mut self, server: &str) -> Option<LspClient> {
        self.permits.remove(server);
        self.open.remove(server);
        self.pending_diagnostics_by_server.remove(server);
        self.clients.remove(server)
    }

    /// 再起一台要占的名额；没设上限是 `None`。
    pub fn reserve_slot(&self) -> Result<Option<OwnedSemaphorePermit>, String> {
        let Some(slots) = &self.slots else {
            return Ok(None);
        };
        slots.clone().try_acquire_owned().map(Some).map_err(|_| {
            "too many language servers are running across projects; \
             idle ones stop after 10 minutes"
                .to_string()
        })
    }

    pub async fn shutdown(&mut self) {
        self.shutting_down = true;
        self.permits.clear();
        self.changed.send_replace(());
        for (name, client) in self.clients.drain() {
            tracing::info!(server = %name, "shutting down LSP server");
            client.shutdown().await;
        }
    }

    pub fn tools_enabled(&self) -> bool {
        self.tools_enabled && !self.clients.is_empty()
    }

    /// Only called after `search_replace`; other mutations (bash, git) are not tracked.
    pub fn notify_file_changed(&mut self, path: &Path, content: &str) {
        let (server_name, lang_id) = match super::config::resolve_server(&self.servers, path) {
            Some(pair) => pair,
            None => return,
        };
        let Ok(uri) = file_uri(path) else {
            return;
        };
        let client = match self.clients.get_mut(&server_name) {
            Some(c) => c,
            None => return,
        };
        let lifecycle_id = client.lifecycle_id;
        // No version means the server was never told about the edit, so there
        // is no verdict on it to wait for.
        let Some(version) = client.notify_file_change(path, content, &lang_id) else {
            return;
        };
        self.mark_uri_pending_diagnostics(&server_name, lifecycle_id, uri, version);
    }

    pub fn has_pending_diagnostics(&self) -> bool {
        self.pending_diagnostics_by_server
            .values()
            .any(|pending| !pending.is_empty())
    }

    /// Whether any pending server is still expected to answer. False once every
    /// server owing us one has been silent for longer than
    /// [`super::pending::SERVER_PATIENCE`], which lets the drain return immediately
    /// instead of blocking for its whole timeout.
    fn worth_blocking_for_diagnostics(&self) -> bool {
        let now = Instant::now();
        self.pending_diagnostics_by_server
            .values()
            .any(|pending| pending.worth_blocking(now))
    }

    /// Ask again about every open document of any server that has told us its
    /// answers are out of date.
    ///
    /// The re-pull is already under way — [`super::refresh`] starts it — but a
    /// document nobody is waiting on has nowhere to report to, so the questions
    /// have to be re-opened as well. Without this, the truth a server arrives
    /// at *after* answering too early would sit in the store until the next
    /// time that file happened to be edited.
    fn reopen_refreshed_questions(&mut self) {
        let mut reopened = Vec::new();
        for (name, client) in &self.clients {
            if client.refresh.take_invalidated() {
                reopened.push(Reopened {
                    server_name: name.clone(),
                    lifecycle_id: client.lifecycle_id,
                    documents: client.documents.versions(),
                });
            }
        }

        let now = Instant::now();
        let policy = self.pending_policy;
        for Reopened {
            server_name,
            lifecycle_id,
            documents,
        } in reopened
        {
            if documents.is_empty() {
                continue;
            }
            tracing::debug!(
                server = %server_name, documents = documents.len(),
                "server's answers were invalidated; waiting on all of its open documents again"
            );
            let pending = self
                .pending_diagnostics_by_server
                .entry(server_name)
                .or_insert_with(|| PendingEdits::new(policy));
            // Asking for a refresh is the server speaking. A server that spent
            // a long time loading has been written off as silent by now, and
            // this is the moment it is least true.
            pending.note_server_spoke();
            for (uri, version) in documents {
                pending.mark(lifecycle_id, &uri, version, now);
            }
        }
    }

    fn pending_file_count(&self) -> usize {
        self.pending_diagnostics_by_server
            .values()
            .map(PendingEdits::len)
            .sum()
    }

    #[cfg(test)]
    pub fn pending_count(&self) -> usize {
        self.pending_file_count()
    }

    #[cfg(test)]
    pub fn is_uri_pending(&self, path: &Path) -> bool {
        file_uri(path)
            .map(|uri| {
                self.pending_diagnostics_by_server
                    .values()
                    .any(|pending| pending.contains(uri.as_str()))
            })
            .unwrap_or(false)
    }

    /// Take the verdicts the servers have given on the files we are waiting on,
    /// and report the problems among them.
    ///
    /// Every file this settles leaves the pending set, whether or not it
    /// produced a line to show: "no problems" is a verdict, and a file that
    /// keeps waiting for one it has already had is what makes the set grow
    /// without bound.
    fn take_answered_diagnostics(&mut self) -> Option<DiagnosticsSummary> {
        let now = Instant::now();
        let mut collected = CollectedDiagnostics::default();

        // In server-name order, so what the reader sees does not depend on how
        // a hash map happened to lay itself out.
        let mut servers: Vec<&String> = self.pending_diagnostics_by_server.keys().collect();
        servers.sort_unstable();
        let servers: Vec<String> = servers.into_iter().cloned().collect();

        for server_name in servers {
            let Some(pending) = self.pending_diagnostics_by_server.get_mut(&server_name) else {
                continue;
            };
            // The questions were put to a server that is gone, or that has been
            // replaced. Either way nobody is going to answer them.
            let Some(client) = self.clients.get(&server_name) else {
                pending.clear();
                continue;
            };
            if client.lifecycle_id != pending.lifecycle_id() {
                pending.clear();
                continue;
            }

            for uri in pending.take_answered(&server_name, &client.diagnostics, now) {
                collected.append_file(&uri, client.diagnostics.items(&uri));
            }
        }

        if collected.lines.is_empty() {
            return None;
        }
        if let Some(note) = collected.trimmed_note() {
            collected.lines.push(note);
        }

        Some(DiagnosticsSummary {
            text: format!(
                "<lsp-diagnostics>\n{}\n</lsp-diagnostics>",
                collected.lines.join("\n")
            ),
            file_count: collected.file_count,
            diagnostic_count: collected.diagnostic_count,
        })
    }

    /// 要问 `path` 的事：没开着就打开，开着的都对齐到盘上最新的，再交出连接。
    pub fn socket_for_file(&mut self, path: &Path) -> Option<async_lsp::ServerSocket> {
        let (server, _) = super::config::resolve_server(&self.servers, path)?;
        let open = |client: &LspClient| {
            file_uri(path).is_ok_and(|uri| client.documents.contains(uri.as_str()))
        };
        if !open(self.clients.get(&server)?) {
            self.sync(&server, &[path.to_path_buf()]);
        }
        self.resync(&server);
        self.clients.get(&server).map(|c| c.socket.clone())
    }

    pub fn all_sockets(&self) -> Vec<async_lsp::ServerSocket> {
        self.clients.values().map(|c| c.socket.clone()).collect()
    }

    #[cfg(test)]
    pub fn client_for_file_mut(&mut self, path: &Path) -> Option<&mut LspClient> {
        let (server_name, _) = super::config::resolve_server(&self.servers, path)?;
        self.clients.get_mut(&server_name)
    }

    #[cfg(test)]
    pub async fn dispatch_tool_typed(
        &mut self,
        input: &super::LspToolInput,
    ) -> super::LspToolResult {
        use super::{LspOperation, LspToolResult};

        let err = |msg: String| LspToolResult {
            text: msg,
            is_error: true,
        };

        let result = match input.operation {
            LspOperation::GoToDefinition
            | LspOperation::FindReferences
            | LspOperation::Hover
            | LspOperation::GoToImplementation => {
                let (Some(fp), Some(line), Some(col)) =
                    (&input.file_path, input.line, input.character)
                else {
                    return err("Required: file_path (string), line (int), character (int).".into());
                };
                let path = PathBuf::from(fp);
                let Some(client) = self.client_for_file_mut(&path) else {
                    return err(format!("No LSP server configured for {}", path.display()));
                };
                match input.operation {
                    LspOperation::GoToDefinition => client
                        .goto_definition(&path, line, col)
                        .await
                        .map(|l| format_locations_labeled("Definition", &l)),
                    LspOperation::FindReferences => client
                        .goto_references(&path, line, col)
                        .await
                        .map(|l| format_locations_labeled("References", &l)),
                    LspOperation::GoToImplementation => client
                        .goto_implementation(&path, line, col)
                        .await
                        .map(|l| format_locations_labeled("Implementations", &l)),
                    LspOperation::Hover => client
                        .hover(&path, line, col)
                        .await
                        .map(|opt| opt.unwrap_or_else(|| super::format::NO_HOVER.to_string())),
                    _ => unreachable!(),
                }
            }
            LspOperation::DocumentSymbol => {
                let Some(ref file_path) = input.file_path else {
                    return err("Required: file_path (string).".into());
                };
                let path = PathBuf::from(file_path);
                let Some(client) = self.client_for_file_mut(&path) else {
                    return err(format!("No LSP server configured for {}", path.display()));
                };
                client
                    .document_symbols(&path)
                    .await
                    .map(|s| format_symbols(&s))
            }
            LspOperation::WorkspaceSymbol => {
                let Some(ref query) = input.query else {
                    return err("Required: query (string).".into());
                };
                if self.clients.is_empty() {
                    return err("No LSP servers are running.".into());
                }
                let mut all_symbols = Vec::new();
                let mut last_err = None;
                for client in self.clients.values_mut() {
                    match client.workspace_symbols(query).await {
                        Ok(symbols) => all_symbols.extend(symbols),
                        Err(e) => {
                            last_err = Some(e);
                        }
                    }
                }
                if all_symbols.is_empty() {
                    match last_err {
                        Some(e) => Err(e),
                        None => Ok(format_symbols(&[])),
                    }
                } else {
                    Ok(format_symbols(&all_symbols))
                }
            }
        };

        match result {
            Ok(text) => LspToolResult {
                text,
                is_error: false,
            },
            Err(e) => {
                tracing::warn!(error = %e, "LSP tool failed");
                LspToolResult {
                    text: format!("LSP error: {e}"),
                    is_error: true,
                }
            }
        }
    }
}

/// Wait, up to `timeout`, for the servers to say something about the files we
/// have told them about, and report whatever they said.
///
/// Drops the lock across the wait so `notify_file_changed` isn't blocked.
pub async fn drain_lsp_diagnostics(
    lsp_manager: &tokio::sync::Mutex<LspManager>,
    timeout: std::time::Duration,
) -> Option<DiagnosticsSummary> {
    let deadline = tokio::time::Instant::now() + timeout;
    let mut lsp = lsp_manager.lock().await;
    // Set once the budget is spent. Checked only *after* collecting, so the
    // store is always read one final time before we conclude there was nothing:
    // a report can land between the wait's last poll and our re-taking the
    // lock, and it would otherwise sit unread.
    let mut out_of_time = false;

    loop {
        // A refresh can land at any point, including during the wait below.
        lsp.reopen_refreshed_questions();

        if !lsp.has_pending_diagnostics() {
            return None;
        }

        // The answer may already be in; on the first pass that saves the wait
        // entirely, and on later passes it is what the wait was for.
        if let Some(summary) = lsp.take_answered_diagnostics() {
            return Some(summary);
        }

        // Nothing to report, and either the budget is gone or every server
        // still owing us a verdict has stopped talking. Both mean stop.
        if out_of_time || !lsp.worth_blocking_for_diagnostics() {
            tracing::debug!(
                pending_file_count = lsp.pending_file_count(),
                timeout_ms = timeout.as_millis() as u64,
                timed_out = out_of_time,
                "no LSP diagnostics for pending files"
            );
            return None;
        }

        // Register the waiter before dropping the lock so a notify_one() that
        // lands in between is not lost.
        let notify = lsp.diagnostics_ready.clone();
        let notified = notify.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();
        drop(lsp);

        // Every document shares this notification, so being woken is not proof
        // that *our* files were answered — a publish for some other file wakes
        // us just the same. Go back and look, and if it was not for us, keep
        // waiting until it is or the budget runs out.
        out_of_time = tokio::time::timeout_at(deadline, notified).await.is_err();
        lsp = lsp_manager.lock().await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use async_lsp::lsp_types::{Position, Range};

    fn diagnostic(line: u32, severity: DiagnosticSeverity, message: &str) -> Diagnostic {
        Diagnostic {
            range: Range {
                start: Position { line, character: 0 },
                end: Position { line, character: 1 },
            },
            severity: Some(severity),
            message: message.to_string(),
            ..Default::default()
        }
    }

    fn errors(n: u32) -> Vec<Diagnostic> {
        (0..n)
            .map(|i| diagnostic(i, DiagnosticSeverity::ERROR, &format!("error {i}")))
            .collect()
    }

    /// A file with forty problems is usually one mistake seen forty times, and
    /// the reader is worse off for having all of them.
    #[test]
    fn one_file_cannot_fill_the_whole_summary() {
        let mut collected = CollectedDiagnostics::default();
        collected.append_file("file:///a.cs", errors(40));

        assert_eq!(collected.lines.len(), MAX_PER_FILE + 1, "plus the header");
        assert_eq!(
            collected.diagnostic_count, 40,
            "the count is what the server said, not what survived the trim"
        );
        assert_eq!(
            collected.trimmed_note().as_deref(),
            Some("… and 30 more not shown"),
            "silently truncating would let the reader take a partial list for the whole truth"
        );
    }

    /// A refresh re-opens every open document at once, so the ceiling has to
    /// hold across files and not just within one.
    #[test]
    fn a_refresh_over_many_files_cannot_flood_one_turn() {
        let mut collected = CollectedDiagnostics::default();
        for i in 0..20 {
            collected.append_file(&format!("file:///f{i}.cs"), errors(5));
        }

        let shown = collected
            .lines
            .iter()
            .filter(|l| l.starts_with("  "))
            .count();
        assert_eq!(shown, MAX_PER_SUMMARY);
        assert_eq!(collected.diagnostic_count, 100);
        assert_eq!(
            collected.trimmed_note().as_deref(),
            Some("… and 70 more not shown")
        );
    }

    /// When something has to go, warnings go first.
    #[test]
    fn errors_come_before_warnings() {
        let mut collected = CollectedDiagnostics::default();
        let mut items = vec![
            diagnostic(9, DiagnosticSeverity::WARNING, "a warning"),
            diagnostic(1, DiagnosticSeverity::ERROR, "an error"),
        ];
        items.extend(
            (0..MAX_PER_FILE as u32)
                .map(|i| diagnostic(20 + i, DiagnosticSeverity::WARNING, "filler")),
        );
        collected.append_file("file:///a.cs", items);

        assert!(
            collected.lines[1].contains("an error"),
            "{:?}",
            collected.lines
        );
        assert!(
            collected.lines[2].contains("a warning"),
            "{:?}",
            collected.lines
        );
    }

    #[test]
    fn nothing_worth_showing_adds_no_header() {
        let mut collected = CollectedDiagnostics::default();
        collected.append_file(
            "file:///a.cs",
            vec![diagnostic(0, DiagnosticSeverity::HINT, "just a hint")],
        );
        assert!(collected.lines.is_empty());
        assert_eq!(collected.file_count, 0);
        assert_eq!(collected.trimmed_note(), None);
    }

    #[test]
    fn a_summary_that_fits_says_nothing_about_trimming() {
        let mut collected = CollectedDiagnostics::default();
        collected.append_file("file:///a.cs", errors(3));
        assert_eq!(collected.trimmed_note(), None);
        assert_eq!(collected.file_count, 1);
    }
}
