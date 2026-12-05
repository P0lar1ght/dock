# vendor/xai

从 grok-build 拷来的 crate。包名仍是 `xai-*`。

> 工作流引擎已于 2026-12 收回成第一方 crate [`dock-orchestration/dock-workflow/`](../../dock-orchestration/dock-workflow/)（包名 `dock-workflow`，在本仓库维护）。

| 子目录 | 干什么 | crate 名 | 在用 |
|---|---|---|---|
| [`grok-tools/`](grok-tools/) | Grok 工具库整棵拷贝 | `xai-grok-tools` | **否**。缺 `xai-grok-tools-api` 等，不能当 workspace 成员编；spine/tui 里相关逻辑是抄出来的，这里只对照 |

> `xai-fuzzy-file-search` 已迁至 [`dock-surfaces/dock-tui/fuzzy-file-search/`](../../dock-surfaces/dock-tui/fuzzy-file-search/)（仍为独立 crate，包名不变）。
