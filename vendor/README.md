# vendor

冻结副本。不 path-dep `grok-build/`；升级时整棵替换后再改 path。包名保持上游 / Grok 原名。同类收进一个子目录，后续追加也往对应入口里放。

| 目录 | 干什么 |
|---|---|
| [`xai/`](xai/) | Grok 拷贝：`grok-tools` 只作对照源（工作流引擎已收回成 `dock-orchestration/dock-workflow`）（模糊搜文件已迁至 `dock-surfaces/dock-tui/fuzzy-file-search`） |

Mermaid 布局栈已迁至 [`dock-surfaces/dock-render/third_party/`](../dock-surfaces/dock-render/third_party/)。
