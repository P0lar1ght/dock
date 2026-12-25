//! `lsp` 工具：把 dock-lsp 引擎接成插件（named service `"lsp"` 挂 [`LspHub`]）。
//! 引擎本身（client / manager / 诊断 / 配置）在 `dock-harness/dock-lsp`；改完文件自动报错在
//! [`feedback`]。

mod feedback;

pub use feedback::code_check_text;

pub use dock_lsp::*;

use crate::session::cwd::current_cwd;

/// Cordis plugin: Grok `LspTool::run` over `"tools"`. Fail-open if no servers.
const LSP_UNAVAILABLE: &str = "LSP tool is unavailable. Configure ~/.dock/lsp.json or <cwd>/.dock/lsp.json and ensure the language server can start.";

pub fn tool_lsp() -> cordis::Plugin {
    use crate::names::{LSP, TOOLS};
    use crate::tools::registry::{own_registered, ToolBody, Tools};
    use cordis::{plugin, Inject};
    use dock_base::types::ToolSpec;

    const DESC: &str = "Code intelligence via language servers. Prefer over grep/read_file for understanding code.\n\
Operations: goToDefinition (jump to where a symbol is defined), findReferences (all usages of a symbol), hover (type info/docs at a position), goToImplementation (trait/interface implementations), documentSymbol (list all symbols in a file), workspaceSymbol (search symbols by name across the workspace — requires query parameter, not file_path).\n\
Requires file_path + line + character for position-based operations. line/character are 0-based (read_file's N→ markers are 1-based: subtract 1). file_path may be relative to cwd.";
    const PARAMS: &str = r#"{"type":"object","properties":{"operation":{"type":"string","enum":["goToDefinition","findReferences","hover","goToImplementation","documentSymbol","workspaceSymbol"],"description":"LSP operation."},"file_path":{"type":"string","description":"Path to the file. Absolute, or relative to cwd."},"line":{"type":"integer","description":"0-based line. read_file N→ is 1-based: subtract 1."},"character":{"type":"integer","description":"0-based UTF-16 column."},"query":{"type":"string","description":"Symbol query for workspaceSymbol."}},"required":["operation"]}"#;

    plugin("tool-lsp", Inject::from([TOOLS]), |ctx, _: &()| {
        // 按项目根懒建（`LspHub::for_root`）；servers 在首次使用时加载
        // （lsp.json / PATH 默认）。
        ctx.provide(LSP, LspHub::default())?;
        feedback::mount(ctx)?;
        let tools = ctx.require::<Tools>(TOOLS)?;
        let body: ToolBody = {
            let ctx = ctx.clone();
            std::sync::Arc::new(move |call| {
                let ctx = ctx.clone();
                Box::pin(async move { lsp_run(&ctx, call).await })
            })
        };
        own_registered(
            ctx,
            vec![tools.register(
                ToolSpec {
                    name: "lsp".into(),
                    description: DESC.into(),
                    parameters_json: PARAMS.into(),
                },
                body,
            )?],
        )?;
        Ok(None)
    })
}

async fn lsp_run(
    ctx: &cordis::Context,
    call: dock_base::types::ToolCall,
) -> dock_base::types::ToolResult {
    use crate::names::LSP;
    use crate::tools::registry::tool_result;
    // Copied from Grok `LspTool::run`.
    let Some(hub) = ctx.get::<LspHub>(LSP) else {
        return tool_result(call, LSP_UNAVAILABLE);
    };
    let cwd = current_cwd();
    let handle = hub.for_root(&cwd);
    let mut input: LspToolInput = match serde_json::from_str(&call.arguments) {
        Ok(v) => v,
        Err(e) => return tool_result(call, format!("Error: {e}")),
    };
    absolutize(&mut input, &cwd);
    let file = input.file_path.as_deref().map(std::path::Path::new);
    // 在发起调用的那一页上问；`ctx` 是装这颗插件的根。
    let page = crate::tools::registry::exec_ctx().unwrap_or_else(|| ctx.clone());
    let waiting = crate::host::project_trust::before_lsp(&page, &cwd, file);
    let mut result = LspBackend::dispatch(&*handle, &input).await;
    if waiting && result.is_error {
        result.text.push_str(
            "\n(The project's own .dock/lsp.json is waiting for the user's approval and is not in use yet.)",
        );
    }
    tool_result(call, result.text)
}

/// `/lsp` 把认出来的服务器写进 `lsp.json`。项目那份原来没有、或点过头的，写完照样能用；原来就在
/// 又没点过头的（跟着仓库来的），不能借这一步蹭进来。
pub fn lsp_auto_setup(
    cwd: &std::path::Path,
    scope: LspSetupScope,
) -> Result<LspSetupReport, String> {
    let write = || dock_lsp::lsp_auto_setup(cwd, scope);
    match scope {
        LspSetupScope::Project => dock_base::trust::keep_trust(&scope.path(cwd), write),
        LspSetupScope::User => write(),
    }
}

/// 相对的 `file_path` 按调用方会话的 cwd 展开（多页可能在不同项目）；引擎不知道会话。
fn absolutize(input: &mut LspToolInput, cwd: &std::path::Path) {
    if let Some(fp) = input.file_path.take() {
        input.file_path = Some(
            config::resolve_tool_path_in(cwd, &fp)
                .to_string_lossy()
                .into_owned(),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input(path: &str) -> LspToolInput {
        serde_json::from_value(serde_json::json!({ "operation": "hover", "file_path": path }))
            .unwrap()
    }

    /// 相对路径按会话 cwd 展开，不按进程 cwd（引擎拆出去之前是在引擎里读会话 cwd）。
    #[test]
    fn relative_paths_follow_the_session_cwd() {
        let project = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(project.path().join("src")).unwrap();
        std::fs::write(project.path().join("src/lib.rs"), "").unwrap();
        let mut rel = input("src/lib.rs");
        absolutize(&mut rel, project.path());
        assert_eq!(
            rel.file_path.as_deref().map(std::path::PathBuf::from),
            Some(project.path().join("src/lib.rs").canonicalize().unwrap())
        );
        let abs = project.path().join("src/lib.rs").canonicalize().unwrap();
        let mut already = input(abs.to_str().unwrap());
        absolutize(&mut already, std::path::Path::new("/elsewhere"));
        assert_eq!(already.file_path.as_deref(), abs.to_str());
    }
}
