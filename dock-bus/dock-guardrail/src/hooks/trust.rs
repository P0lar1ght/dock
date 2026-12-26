//! 项目里的 hooks 文件第一次跑之前要用户点头：一个克隆来的仓库自带的 `.dock/hooks.json`
//! / `.claude/settings.json` 就是一串会在本机跑的 shell 命令。记录与指纹在
//! [`dock_base::trust`]（插件、项目配置共用），这里是 hooks 那一份。

use std::path::Path;

pub use dock_base::trust::{digest, is_trusted_at, one_line, remember_at, store_path};
pub use dock_base::trust::{HOOKS_FILE, PLUGINS_FILE};

pub fn is_trusted(path: &Path, digest: &str) -> bool {
    is_trusted_at(&store_path(HOOKS_FILE), path, digest)
}

pub fn remember(path: &Path, digest: &str) -> Result<(), String> {
    remember_at(&store_path(HOOKS_FILE), path, digest)
}
