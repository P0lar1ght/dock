# dock-gui

Dock 的桌面 GUI（Tauri 2 + React + Tailwind v4）。
已接真 Dock（`dock serve` + dock.1）。进度见 `docs/PROGRESS.md`。

## 与 Dock 的关系

- 独立工程，`src-tauri/` 自带 `[workspace]`。
- 启动时拉起一个 `dock serve`（headless）。
- ticket 经 Dock 的 stdout 交给 Tauri。
- 前端经 loopback WS 走 dock.1。
- 一个 Dock 进程，跨目录列会话。
- 每个会话用自己的 cwd。

## 目录

- `wonder-ui/`：设计稿源码，按组件分目录，只读。
- `docs/`：进度、设计对照、动效规范、设计任务书规则（`DESIGN-BRIEF.md`）。
- `src-tauri/src/dock.rs`：拉起并看管 Dock。
- `src/dock/client.ts`：dock.1 客户端。
- `src/dock/project.ts`：事件 → 界面条目。
- `src/dock/store.ts`：`useDock()` 全部状态。
- `src/components/`：界面组件。

## 开发

```bash
cd dock-gui
npm install
npm run tauri dev      # 起窗口
npm run build          # tsc + vite
```

先在仓库根 `cargo build -p cordis-app`。
开发构建默认用 `../target/debug/dock`。

可执行文件叫 `Dock`（`target/debug/Dock`）。

## 打包

```bash
npm run bundle                         # release：编 dock，装进 Dock.app，tauri build
npm run bundle -- --debug --bundles app  # 快速自测
```

- `Dock.app` 内置 dock（`Contents/MacOS/dock-cli`）：拖进「应用程序」就能用，不用另装。
- 不叫 `dock`：macOS 默认不分大小写，会和主程序 `Dock` 撞成同一个文件。
- 找 dock 的顺序：`DOCK_BIN` → 开发构建用 `../target/debug/dock` → 内置的 → PATH。
- 图标源文件是 `src-tauri/icons/Dock.icon`（Xcode 的 Icon Composer 打开改）：打包时 actool 编成 `Assets.car`，
  浅色 / 深色两套；App 开着时程序坞图标跟白天 / 黑夜换（`app_icon.rs`），没开着时由系统按「图标和小组件样式」定。改了它要重新导出 `icons/dev-light.png`、`dev-dark.png`
  （开发版用）和 `icon.icns` 等（`ictool … --rendition Default|Dark`，再 `npx tauri icon`）。
- 还没签名公证：别的机器上打开会被 Gatekeeper 拦（右键「打开」或 `xattr -dr com.apple.quarantine`）。

## 环境变量

- `DOCK_BIN`：Dock 可执行文件路径。
- `DOCK_GUI_CWD`：Dock 启动目录（开发用）。
- `DOCK_GUI_ORIGIN`：覆盖 webview Origin。
- `DOCK_HOME`：Dock 数据目录（测试用临时目录）。

## 快捷键

- `⌘B`：折叠侧栏。
- `` ^` ``：开关底部终端。
- 全部快捷键：设置 › 快捷键（定义在 `src/dock/shortcuts.ts`）。
