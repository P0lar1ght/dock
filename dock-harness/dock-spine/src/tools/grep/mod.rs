//! Thin `grep` name wrapper. Engine lives in `dock_base::grep`.

use dock_base::types::ToolSpec;

pub fn spec() -> ToolSpec {
    ToolSpec {
        name: "grep".into(),
        description: dock_base::grep::DESCRIPTION.into(),
        parameters_json: dock_base::grep::PARAMS.into(),
    }
}

pub async fn run(call_id: &str, args: &str) -> String {
    dock_base::grep::run(call_id, args, &crate::session::cwd::current_cwd()).await
}
