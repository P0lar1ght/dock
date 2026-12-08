//! Standalone MCP stdio entrypoint for the Excalidraw Whiteboard MCP App.
//!
//! Can be launched directly by any MCP-compatible harness (Claude Desktop, Cursor,
//! Codex, VS Code, or Dock) without depending on Dock internals:
//!   dock-whiteboard-mcp [--data-dir <DIR>] [--cwd <WORKSPACE_DIR>]

use std::path::PathBuf;
use std::sync::Arc;

use dock_mcp_apps::stdio::serve_stdio;
use dock_mcp_apps::whiteboard::{scene, Whiteboard};

#[tokio::main(flavor = "current_thread")]
async fn main() -> std::io::Result<()> {
    let mut data_dir: Option<PathBuf> = None;
    let mut default_cwd: Option<String> = None;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--data-dir" => {
                data_dir = args.next().map(PathBuf::from);
            }
            "--cwd" => {
                default_cwd = args.next();
            }
            "--help" | "-h" => {
                eprintln!("Usage: dock-whiteboard-mcp [--data-dir <DIR>] [--cwd <WORKSPACE>]");
                return Ok(());
            }
            other => {
                eprintln!("Unknown option: {other}");
                std::process::exit(2);
            }
        }
    }
    let root = data_dir.unwrap_or_else(scene::default_data_root);
    let board = Whiteboard::with_default_cwd(root, default_cwd);
    serve_stdio(Arc::new(board)).await
}
