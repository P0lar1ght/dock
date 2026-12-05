//! 内置技能的嵌入清单：编译期把 `builtin/<skill>/…` 打进二进制，
//! 启动时由 `discover::materialize_bundled` 写到 `$DOCK_HOME/bundled/skills/`
//! （对齐 Grok 的 bundled 缓存：只写缓存目录，永不写 `~/.dock/skills/`；
//! 同名技能被仓库/用户/项目层覆盖）。
//!
//! 内置只收**产品自带**的一份：`dock-harness`——Dock 的实现、用法、配置，以及扩展它的
//! 施工手册（预设、子代理、工作流、插件、技能）。`workflow` 工具、`task` 的名册提示、
//! `cordis_*` 工具的描述都指着它的 `references/`，装了 dock 就得有。附属文件（`references/`、
//! `examples/`、`scripts/`）一并列在下表里物化。内容只依赖对外的产品面，不跟内部源码走。
//! 通用技能放仓库 `skills/` 目录，不进二进制。

/// `(builtin 内相对路径, 文件内容)`。路径即物化路径。
pub static BUILTIN_FILES: &[(&str, &str)] = &[
    (
        "dock-harness/SKILL.md",
        include_str!("builtin/dock-harness/SKILL.md"),
    ),
    (
        "dock-harness/examples/plugins/api-tool.rhai",
        include_str!("builtin/dock-harness/examples/plugins/api-tool.rhai"),
    ),
    (
        "dock-harness/examples/plugins/done-check.rhai",
        include_str!("builtin/dock-harness/examples/plugins/done-check.rhai"),
    ),
    (
        "dock-harness/examples/plugins/guard.rhai",
        include_str!("builtin/dock-harness/examples/plugins/guard.rhai"),
    ),
    (
        "dock-harness/examples/plugins/memo.rhai",
        include_str!("builtin/dock-harness/examples/plugins/memo.rhai"),
    ),
    (
        "dock-harness/examples/plugins/ping.rhai",
        include_str!("builtin/dock-harness/examples/plugins/ping.rhai"),
    ),
    (
        "dock-harness/examples/plugins/plugin.toml",
        include_str!("builtin/dock-harness/examples/plugins/plugin.toml"),
    ),
    (
        "dock-harness/examples/plugins/trim-output.rhai",
        include_str!("builtin/dock-harness/examples/plugins/trim-output.rhai"),
    ),
    (
        "dock-harness/references/architecture.md",
        include_str!("builtin/dock-harness/references/architecture.md"),
    ),
    (
        "dock-harness/references/config.md",
        include_str!("builtin/dock-harness/references/config.md"),
    ),
    (
        "dock-harness/references/plugins.md",
        include_str!("builtin/dock-harness/references/plugins.md"),
    ),
    (
        "dock-harness/references/plugins/hooks.md",
        include_str!("builtin/dock-harness/references/plugins/hooks.md"),
    ),
    (
        "dock-harness/references/plugins/host-api.md",
        include_str!("builtin/dock-harness/references/plugins/host-api.md"),
    ),
    (
        "dock-harness/references/plugins/http.md",
        include_str!("builtin/dock-harness/references/plugins/http.md"),
    ),
    (
        "dock-harness/references/plugins/lifecycle.md",
        include_str!("builtin/dock-harness/references/plugins/lifecycle.md"),
    ),
    (
        "dock-harness/references/plugins/package.md",
        include_str!("builtin/dock-harness/references/plugins/package.md"),
    ),
    (
        "dock-harness/references/plugins/rhai-pitfalls.md",
        include_str!("builtin/dock-harness/references/plugins/rhai-pitfalls.md"),
    ),
    (
        "dock-harness/references/plugins/troubleshooting.md",
        include_str!("builtin/dock-harness/references/plugins/troubleshooting.md"),
    ),
    (
        "dock-harness/references/plugins/ui.md",
        include_str!("builtin/dock-harness/references/plugins/ui.md"),
    ),
    (
        "dock-harness/references/presets.md",
        include_str!("builtin/dock-harness/references/presets.md"),
    ),
    (
        "dock-harness/references/skills.md",
        include_str!("builtin/dock-harness/references/skills.md"),
    ),
    (
        "dock-harness/references/subagents.md",
        include_str!("builtin/dock-harness/references/subagents.md"),
    ),
    (
        "dock-harness/references/usage.md",
        include_str!("builtin/dock-harness/references/usage.md"),
    ),
    (
        "dock-harness/references/workflows.md",
        include_str!("builtin/dock-harness/references/workflows.md"),
    ),
    (
        "dock-harness/scripts/check.sh",
        include_str!("builtin/dock-harness/scripts/check.sh"),
    ),
    (
        "dock-harness/scripts/dock-env.sh",
        include_str!("builtin/dock-harness/scripts/dock-env.sh"),
    ),
    (
        "dock-harness/scripts/scaffold.py",
        include_str!("builtin/dock-harness/scripts/scaffold.py"),
    ),
];

/// 内置技能目录名（去重自 BUILTIN_FILES 的首段）。测试用；物化直接遍历表。
#[cfg(test)]
pub fn builtin_skill_dirs() -> Vec<&'static str> {
    let mut dirs: Vec<&'static str> = BUILTIN_FILES
        .iter()
        .filter_map(|(p, _)| p.split('/').next())
        .collect();
    dirs.dedup(); // 表已按路径排序，同目录相邻
    dirs
}
