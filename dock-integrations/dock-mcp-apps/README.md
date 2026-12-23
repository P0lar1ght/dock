# dock-mcp-apps

Dock 内置的 MCP Apps 服务（规范 `io.modelcontextprotocol/ui`）：stdio MCP，工具挂 `ui://` 界面。不含插件。

| App | 子命令 | 文档 |
|---|---|---|
| 画布（手绘人物边讲边演、出成片；Excalidraw 画板；交互式 HTML 卡片） | `dock mcp canvas`（独立二进制 `dock-canvas-mcp`） | [docs/tools/canvas.md](../../docs/tools/canvas.md) |

- `stdio`：共用的 stdio 服务（两代握手、`tools/*`、`resources/*`）；新 App 实现 `stdio::App`。
- 界面源码在 `web/<app>/`，构建成单文件 HTML 放进 `assets/`，`include_str!` 编进二进制——Rust 构建与 CI 不需要 Node。
- 给模型的技能在 `skills/<名字>/`（`SKILL.md` + `references/*.md`），同样编进二进制，作为 `skill://` 资源和 `canvas_guide` 的内容；
  里面的 JSON 示例由单测逐段跑过（`skill_examples_run_cleanly`：能执行、没有版面提示），改文档要跑 `cargo test -p dock-mcp-apps`。
  改界面后在 `web/<app>/` 跑 `npm ci && npm test && npm run build`，连同 `assets/` 一起提交。
- 画布里的人物、物件、布景和特效画在 `dock-core/src/sketch/`（纯 TS，无 DOM）；`npm run build` 时 `scripts/cast.mjs` 把名单写成
  `assets/cast.json`（服务器按它校验模型写的名字）和 `skills/canvas-mcp/references/cast.md`（给模型看的全表）。加角色 / 物件只改 `dock-core`，再重新构建。
- 出片（`canvas_film`，`src/canvas/film.rs`）：起一个只听回环、路径带随机串的小 HTTP 服务，用本机 Chrome 无头打开同一份 `canvas.html`，
  逐帧画、合成声音、编成 MP4 交回来；画法和播放时是同一份（`web/canvas/src/{show,stage,host}.ts`）。
- 画布的 HTML 卡片：场景里只放引用（`customData.dockCard`），页面与数据按版本落在项目目录的 `cards/<id>/`（`src/canvas/card.rs`）；
  界面里卡片是只开 `allow-scripts` 的子 iframe（`web/canvas/src/cards.tsx`、`cardDoc.ts`），外层按 `event.source` 只收桥的四种消息。
