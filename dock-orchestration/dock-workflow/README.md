# dock-workflow

Rhai 脚本驱动的工作流引擎：脚本里的 `agent()` / `parallel()` / `phase()` / `log()` / `pause()` 等
翻成宿主请求（`WorkflowHostRequest`），由 Dock 的工作流宿主（`dock-spine` 的 `tools/workflow`）执行。

## 来源

派生自 grok-build 的 `xai-workflow`（Apache-2.0），2026-09-10 拷进本仓库的 `vendor/xai/workflow`
作为冻结副本，2026-12 收回成第一方 crate，在本仓库维护，不再跟上游同步。许可证仍是
Apache-2.0（本目录的 `LICENSE`），见仓库根目录的 `NOTICE`。

## 相对上游的改动

按 Apache-2.0 第 4(b) 条，改过的文件在这里列出：

- 包名 `xai-workflow` 改为 `dock-workflow`（crate 名 `dock_workflow`），版本跟随工作区。
- `src/meta.rs` / `src/lib.rs`：`meta` 多认 `title`、`examples` 两个可选键（界面显示用），各有长度上限。
- `src/host.rs`：`AgentOpts` 多一个可选的 `title`（这个子代理在做什么）；没写时不进记录的哈希，旧记录照样认。
- 运行记录里的内部键名（`__xai_workflow_*`）保持上游原样，以兼容已有的记录格式。
