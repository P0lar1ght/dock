// 工作区策略（Dock 自带，docs/SUBAGENT-FORK.md 7.4）。
// 分出一个 agent（子代理 / 独立会话）之前，Dock 把事实交给 `session/spawn`；这里回决定：
//   - git 项目里能写的：隔离进自己的工作树（Dock 建树、带上没提交的改动、按基线报 diff）
//   - 只读的：共用当前目录，不提醒（它不改文件）
//   - 不是 git 项目、能写的：共用当前目录，提醒别和别人改同一个文件
// 想换策略：在 ~/.dock/plugins/workspace/ 放一份同名插件盖住它，或在设置里停用它。
#{
    inject: [],
    apply: |host| {
        host.on("session/spawn", |p| {
            if p.read_only {
                return ();
            }
            if p.git {
                return #{ isolate: true };
            }
            #{
                reminder: "Workspace: you share the working directory " + p.cwd +
                    " with the agent that started you and possibly other agents. This is not a git repository, so there is no isolated copy: before editing a file, re-read it, keep edits small and focused, and do not rewrite files you were not asked to touch."
            }
        });
    }
}
