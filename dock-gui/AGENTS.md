# AGENTS.md（dock-gui）

根 `AGENTS.md` 仍然适用；本文件只补 `dock-gui/` 的约束。

## 现状

- 已接真 Dock（`dock serve` + dock.1）。
- 进度看 `docs/PROGRESS.md`。

## 设计

- 外观以 `wonder-ui/` 为准（按组件分目录）。
- `wonder-ui/` 只读：不 import、不手改。
- 对齐情况记在 `docs/DESIGN-MAP.md`。
- 动效按 `docs/MOTION.md`，不要生硬切换。
- 玻璃材质只写在 styles.css 的 `[data-material="glass"]` 下；平面模式必须与设计稿一致。
- 主窗口和拖出的独立窗都是透明窗口（原生玻璃用）：平面靠 body / `.glass-window` 的不透底；新的全窗覆盖层要自带不透背景。
- 独立窗的最外层也挂 glass-window（原生玻璃时放透明）；偏好靠 storage 事件跨窗口同步。
- 原生材质只在 `[data-native-glass]` 下放透明（prefs.ts 的 syncNativeGlass 成功才挂）。
- 玻璃层的白色透明度都写成 `calc(var(--glass-alpha) * …)`（设置里的透明度滑块）；浮层、对话框、输入框用固定值。
- 玻璃类：glass-sidebar / glass-backdrop / glass-bar（原生时透明）、glass-pane（阅读面，白 42%；里面的块用 md-surface / md-surface-head / md-quote / md-inline-code / glass-bubble，不加模糊）、glass-tile / glass-card（玻璃边）、glass-popover / glass-dialog（带模糊）。
- 带 backdrop-filter 的元素里不要放 position: fixed 的后代（会被它当包含块，位置跑偏）。
- glass-pane / glass-sidebar 里手写的浅色底按色系统一换玻璃（styles.css「玻璃面…手写的浅色底」）。
- 新用的浅色底色值，加进那里对应的色系；不用组件里一个个写。
- 主题（设置 › 外观：浅色 / 深色 / 跟随系统）挂在 `<html data-theme>` + color-scheme（prefs.ts 的 applyAppearance）。
- 深色值：主题变量在 styles.css「深色主题」；组件里手写的色值由 scripts/dark-colors.mjs 扫 src/ 自动生成换色表。
- 新写的颜色用主题变量（text-ink、bg-fill…）最省事；手写色值也行，换色表会带上（按用途：底 / 填充 / 线 / 字）。
- 内联样式、SVG 属性里的颜色用 `ld(浅, 深)`（dock/colors.ts，CSS light-dark()）；拼透明度用 `withAlpha`，别拼字符串。
- canvas 2D、xterm 这类不认 CSS 的：按 `effectiveTheme` / `useDarkTheme` 取两套色，换主题时重画（memory-graph、终端）。
- 内容本身是浅色的（网页画面、PDF 页、HTML 画布、主题示意图、开关圆钮）挂 `theme-keep`：换色表不碰它和它里面的。
- 玻璃的白和细线写成 `oklch(var(--gw) / …)`、`oklch(var(--gs) / …)`：两套主题共用一份玻璃规则。
- 浮着的要带 absolute / fixed；要保持不透的（开关圆钮、PDF 页、表格、画布）加 glass-keep。
- 新面板 / 整页的根节点带 glass-pane；盖在会话区上的整页再加 glass-page（藏起后面的兄弟）。
- 折起的长内容别用白渐变盖：加 glass-fold（正文淡出）+ glass-fade（去掉渐变）。
- 主窗口在 lib.rs 的 setup 里按 tauri.conf 的 main 配置建（"create": false）：新开窗口都要带 webkit::configuration，否则掉回 60 帧。
- enter-fade / enter-up / pop-in 不和 animate-* 写在同一元素：都占 animation，进场类不在 layer 里会赢。
- 未做的入口保留外观，提示「即将推出」。
- 红绿灯中心在 y=22（`tauri.conf.json` y=24），左上角那一行也要居中在 22。
- 红绿灯占位 62px（`chrome.tsx` 的 TrafficLights，真窗口和浏览器预览各一处）。
- 窄栏的窗口按钮由 App 固定画（FloatingWindowControls）；头栏里只放透明占位，别再画一份。
- 对话流和输入区同一列宽：Transcript.tsx 的 READING_WIDTH / COMPOSER_WIDTH。
- 排队、Pending 卡、目标条和输入框在同一个容器里，合计最多占会话区 75%（SessionPane）：会变高的卡要 min-h-0 + 卡内滚动，头和提交钉住（Pending.tsx 的问答卡）；别把输入框拆出这个容器。
- 输入框固定在会话区底部：Transcript 根节点是 flex-1（basis 0）。别改回按内容高度的 basis——flex 按「shrink × basis」分摊超出的高度，对话越长，可压矮的输入区被挤得越多，最后掉出窗口。
- 左边消息导航在 TurnNav.tsx：按轮次根节点的 data-nav-turn 找位置，别删这个属性。
- 对话流只画最近 INITIAL_TURNS 轮（Transcript.tsx）：翻到顶附近自动补；别改回整段全画。
- 导航跳到没画出来的轮次：先补到它再滚（toTurn）；TurnNav 按 data-nav-turn 的值对回下标。
- 折起来的过程（「用时 ›」）没点开过不挂（TurnView 的 processMounted）。
- 贴底跟随靠 ResizeObserver：内容怎么长都跟到底。
- 只有用户往上翻（滚轮、按住指针、按键）才放手：别按 scroll 事件里的距离判（事件异步，会误判）。
- 点了带 rotate-open 的展开按钮：动画期间按它对齐，不为追底部把它顶出视口。
- 滚动区 overflow-anchor: none：WebKit 没有滚动锚定，往前补轮次自己按高度差挪回去。
- 回复渲染在 Markdown.tsx + components/markdown/（Shiki 高亮、Mermaid、KaTeX）。
- Shiki / Mermaid 第一次用到才 import：别在启动路径上静态引入。
- 对话字体 / 代码字体 / 高亮配色是 GUI 偏好（prefs.ts），走 CSS 变量 --font-chat / --font-mono。
- 回复里的 `![说明](路径)` 按类型画成图 / 视频 / 语音 / 表格：认类型、排版在 markdown/media.ts，画法在 features/chat-media。
- 外部地址（图、Mermaid 里引的）点了才加载，只放行那一个地址：地址是模型写的，自动加载等于能把会话内容带出去。
- 所以回复里别直接写 `<img src>`；新的渲染器先想清楚它会不会自己联网（Mermaid 见 mermaidGuard.ts）。
- 媒体的字节走 `fs/read { raw }` 拼 Blob（chat-media/load.ts）：本机远程同一条路；读出来会变高的块用 useHoldScroll。
- 回复里路径可点要有 PathLinkContext（Transcript / 子代理面板给）；没给就是普通行内代码。
- 工具卡画法在 components/tools/specs.tsx：按 Dock 实际输出写，认不出就退回原文，别丢信息。
- 工作流分两处画，别再共用一张图：
  - 流程图（components/workflow/，插件页 + 右侧面板 `flow:<runId>`）说「它会做什么」：节点来自 rhai/outline，GUI 只排版；
  - 运行卡（features/workflows/WorkflowCard.tsx）说「到哪了、得出了什么」：只用 run 的数据，分步在 dock-core 的 workflowSteps。
- 流程图平时只出人话；条件原文、日志、行号放在「判断细节」里。没写说明的给通用说法（model.ts，有测试），不显示变量名。
- 流程图缺语义（新的步骤、变量跟不回来）先改 dock-harness/dock-scripting 的 src/flow.rs，别在 GUI 里扫脚本文本。
- 输入框命令：桌面端自己登记（`registerCommand`，基本的一套在 features/commands），做桌面端的动作。
  - 终端的命令（`slash/list` 里 `kind: command` 的）不列、不跑，也不当 API 用：缺方法就去网关加一个，别发 `/sandbox on` 这种文字。
  - 技能 / 工作流 / 插件的命令走 `store.runExtension`；回 `submitted` 就是开了一轮，新对话页要跟着进会话。
  - 归谁管在 components/composerCommands.ts（纯函数，有测试）；要主窗口做的事用 `askApp("dock:…")`，没人接要给提示。
- 图标用 lucide；没有合适的画在 components/icons.ts（同样 24 网格、圆头、2px）。代表插件一律用那里的 PluginIcon。
- 新工具卡先录真实输出（docs/TOOL-CARDS.md「重跑实测」），样本放 src/preview/fixtures/。
- MCP App 界面只经 AppFrame（官方 AppBridge）：server 由宿主按实例定死，不信 iframe 传来的。
- MCP App iframe 只给 allow-scripts；CSP 用 dock-core appCsp，权限只照给写剪贴板。
- 桥要先 connect 再给 srcDoc：界面一加载就发 ui/initialize。
- 界面的动画帧由主窗口借（mcp-apps/frames.ts）：WebKit 把没点过的跨源 iframe 减半，别删这段垫片。
- 测试脚本的 addInitScript 会进所有 frame：只在 window.top 里塞假桥。
- 会话 / 面板组件调 Dock 用 `useDockStore()` / `useDockClient()`，不用模块级 `store` / `dock`（那两个只认前台）。
- Spatial 画别的主机的会话时外面包 `<GatewayScope host>`：里面的 hook 都连那台，不切前台网关。
- 模块级的推送 / 缓存（工具表、卡片）按 `DockClient` 各存一份，别只挂在前台那台上。

## 功能目录

- 新功能放 `src/features/<name>/`，在自己的 index.ts 往 `features/registry.ts` 登记。
- 宿主（App、Composer、ToolCard、设置页…）只调登记表，不 import 功能目录。
- 加一种扩展：registry 加一张表 + 宿主加一个插槽。
- 工具卡插槽：useIcon（图标）、Body（展开后的正文）、Attachment（标题行下、不用展开）、isArtifact（不随过程折起）、keepMounted（跑着时也不挪，只给含 iframe 的）。
- 轮次脚注插槽（registerTurnFooter）：一轮结束后、回复操作行上面；每轮改动卡用它（features/turn-changes）。
- 会话后台插槽（registerThreadWatcher）：跟着当前会话、不画东西；MCP App 面板跟着流式参数走用它（features/mcp-apps/LiveInputs.tsx）。
- 侧栏整页插槽（registerNavPage）：导航里多一项，key 是 `feature:<id>`；记忆页用它（features/memory-graph）。
- 独立窗口插槽（registerWindowRoute）：按 URL 查询参数认领一扇窗；CUA 画中画用它（features/cua-pip）。
- `overlay` = 整窗透明的浮窗：不套原生玻璃、不发系统通知。
- 主窗口后台插槽（registerAppWatcher）：主窗口挂上时跑、看所有网关；回一个清理函数。
- 桌面画面的订阅和操作在 components/desktopFeed.ts、desktopInput.ts：桌面面板和画中画共用，别各写一份。
- 工作区模式插槽（registerWorkspaceMode）：窗口右上角的模式开关（components/ModeSwitch）多一项，选中的模式存在偏好 `workspaceMode`。
- 模式开关在经典界面跟着 sideToggle 走（挨在「侧边面板」按钮左边），模式里画在同一个位置；切换时盖层从开关圆形展开 / 收回（App 的 revealFrom）。
- 模式画面盖住整个窗口（含侧栏），经典界面照旧挂着、设成 inert，切回来什么都不丢。
- 模式里侧栏去别处（会话、整页、新对话、通知）先回经典界面（App 的 `leaving`）。
- 模式要的会话区零件由宿主画好递进来（新对话输入框、会话输入区、完整会话区）：功能目录不认识 App 的状态。
- 会话输入区是 SessionPane.tsx 的 `SessionInput`（经典和模式共用）；新对话输入框是 `NewChat bare`。
- Spatial Workspace 用它（features/spatial-workspace）：React Flow 画布 + roughjs 手绘线，Excalidraw 观感。
- 不画主机框：会话标 `@本机:s1` / `@vps:s2`（短名按主机编号，存 localStorage，编过不变）。
- 画布上放哪些会话空间自己记（成员），和经典界面开着哪些页无关；在跑 / 等你 / 刚跑完的自动上来。
- 数据只来自 gateways.ts（`gatewayStore` 取每台的 store），不改 dock.1。
- 分层：2D 会话节点（小人 + 名字 + 一个最新的气泡，不套卡片；能拉大小，拉大了气泡多露几行）→ 点它进 1D 聊天（直接画在画布上），Esc 退回。
- 分叉：子代理（小一号的小孩 + 气泡，虚线牵着，线上写发给它的话）在会话下面，TODO + 桌面 / 通用 MCP 卡在右边一列
  （会话右边固定留着），浏览器卡再右一列；应用卡能在连线中点折叠成小标签；
- 浏览器卡是画布自己的外壳（spatial-workspace/browser.tsx），机制和经典面板共用 `useBrowserView`；
  卡片里不放窗口拖手（经典的标签栏是拖手，挂进来一拖就拖动窗口）。
  分叉卡能拖、能拉大小、能关（位置 / 大小 / 关掉记在 localStorage 的 branches，进撤销栈）；新的分叉照这个样子。
- MCP App 界面在 Spatial 里画在画布卡片里：工具调用 → 面板 kind 走 registry 的 registerToolPanelResolver；
  同一扇窗里一个界面只能挂一份，所以它只进画布卡片，不进右侧栏（1D 里打开就并排摆出来、飞过去）。
- 任何「打开…」（面板、文件、子代理、别的会话）都先问 registry 的 `openInWorkspace(what)`：
  工作区模式开着就由模式打开（模式用 `setWorkspaceOpener` 登记），返回 `false` 才归经典界面。
  - 盖住的经典界面是 `inert` 的：东西开在那里，用户看不见、也关不掉。新加入口别绕过它。
  - 经典里有、模式里没有的（终端、侧栏）按了要给一句提示，不许在底下悄悄开。
  - 盖住的那层套了 `isolate`，里面的 z-index 钻不上来；新的全窗盖层照做。
- 右侧面板的画法只有一份：`components/SidePanels.tsx` + `panes.ts`，经典和 Spatial 共用；
  Spatial 那一栏开着什么在 `spatial-workspace/side.ts`（纯函数，测试 `test/side.test.ts`）。
- 浮在上面的东西（菜单、浮卡、对话框、设置页）的 Esc 一律用 `components/escape.ts` 的 `useEscape`：
  一次只退最上面一层。别各自往 window 上挂 Escape。
- 快捷键默认值按 Control / Alt / Shift / Meta 的顺序写（`Shift+Meta+C`），写反了永远按不出来（有测试守着）。
- 画布上的字、颜色、线都走 `theme.ts`，规则在 `features/spatial-workspace/STYLE.md`；不在组件里另写一套。
- 子代理（会话下面的小孩）也在画布的 1D 里开（`SubagentPage`），不切回经典。
- 1D 是「舞台」（spatial-workspace/one-d/）：经典对话流 + `TranscriptOptionsContext` 的 `stage` 换画法，规则见 STYLE.md「1D 舞台」。
  - 改对话流（Transcript / ToolCard / Pending）时两边都看一眼：舞台复用它们的正文和行为。
  - 每帧动的东西写进 `director.ts`，别放进 React state。
  - 还在写的参数、还在滚的输出从 `src/dock/liveTools.ts` 取（按 `DockClient` 存），跑完以时间线里那条为准。
- 1D 的「动画」（spatial-workspace/theater/）是另一种看法，对话那种 1D 不改；规则见 STYLE.md「1D 动画」。
  - 对话流的 `stage.Cover` 盖住它；多一种工具、多一种结果时，看一眼 `compile.ts` 认不认得。
- 画布上新出现的线条、图形、字都由全局的笔画出来（pen.tsx / handwrite.tsx），规则见 STYLE.md。
- 别的主机上的会话不切前台：输入区、1D、浏览器 / MCP App 卡都包 `GatewayScope`；
  离开 Spatial 回经典（`openClassic(id, host)`）、或别台会话要开经典面板时，宿主才切前台。
- 摆放、成员、移出一起进撤销栈（⌘Z）；快捷键照 Excalidraw（V / H / 空格 / ⇧1 / ⌘0 / ?）。
- 输入框复用经典的 Composer / NewChat，Spatial 里只换皮：spatial.css 认 `data-composer*` 钩子，手绘外框由 frames.tsx 挂进去；
  `@` 补全走 registry 的 `ComposerMentionsContext`（谁包了谁给候选，没包就没有）；
  选中的提及高亮留在输入框，发送时去掉提及、经那台的连接发过去（`send` 回没发出去的）。
- 画布初次铺全景要等视口就绪（onInit）+ 节点量完；用户拖过 / 缩放过就不再自动挪，视口存着下次还在那。
- 会话卡和分叉的位置只定一次（layout.ts 的 `settle`），不在重画时现算；规则见 STYLE.md「位置」。
- 摆放是纯函数，改它先跑 `npm test`（`test/spatial-layout.test.ts`、`test/one-d.test.ts`、`test/theater.test.ts`）。
- 登记都在启动时完成：工具卡的 `useIcon` 是 hook，宿主按固定顺序调。
- 老组件碰到再迁，不搬家式重构。
- 登记的面板 `poppable: true` 才能弹出：Rust 侧 open_panel_window 也要认那种 kind。
- `perSession: true` 的面板拖出后跟着会话（URL 带 session）；MCP App 面板就是这种。
- 跨窗口状态别只靠关窗那扇自己广播（pagehide 常发不出去）：听 Rust 的 `window/destroyed`。

## 与 Dock 的边界

- 独立工程：不进根 `Cargo.toml` members。
- 不 path-dep `cordis` / `dock-*` crate。
- 唯一接口是 dock.1（`src/dock/client.ts`）。
- 事件语义只用 `dock-core`（`file:../dock-core`，源码软链）。
- 不在 GUI 里解析事件、推导轮次或猜工具成败。
- 缺什么语义，先改网关投影 + dock-core，再改 GUI。
- 不复用 embed-sdk 的模型：它脱敏、截断，丢原始参数。
- Gateway 只连 loopback，不放宽鉴权。

## 状态层

- `src/dock/store.ts`：`DockStore` 在 React 外。
- 本机加每台打开的远程各一份 `DockClient` / `DockStore`（`src/dock/gateways.ts`）。`store` / `dock` 是前台代理。切走不关套接字、不拆别的隧道、不重载页面；本机 Dock 跟 GUI 同寿命。
- 组件用 `useApp` / `useThread(id)` / `useEnv(id)` 订阅。
- 流式增量只重渲染订阅那个会话的组件。
- 只有对话流订阅整个会话（SessionPane 的 SessionTranscript）；头栏、输入框只订派生值。
- 面板别用 useThread：用 useThreadSelector 只订派生的那一块，结果没变就不重渲染。
- 派生按轮次 / 条目缓存（WeakMap），没变的条目是同一个对象，比较用 sameItems。
- 点开已开着、已订阅的会话不重拉历史（store.select）；页被别处重开（seq 重编）由 apply 认出来重拉。
- web 面板的实时事件攒 BATCH_MS 一批发（WebPanel.tsx），页面里再逐条派给 dock.on("event")。
- 会话级集合（running / waiting）只在翻转时换新。
- 开页后网关 seq 重编：旧状态丢掉整份重拉。
- 断线重连：已加载的会话整份重拉。
- vite `server.fs.allow` 要含 `../dock-core`，否则开发时白屏。
- 「刚完成」只记实时推来的结束；`store.focus` 标记正在看的会话。
- 排队消息没有推送：一轮开始 / 结束时重拉 turn/queue/list。
- 删会话：开着的先 thread/close；空会话关掉即删（不落盘），不再调 delete。
- 点开会话即开页；开页不设上限（Dock 只限终端自己的 Ctrl+N）。
- 闲着的后台页超过 IDLE_PAGES_KEPT 张，开页后在后台关最久没看的（store.trimIdlePages）。
- 别关在跑 / 在等 / 在看 / 有子代理在跑 / 开着侧边聊天 / 目标进行中 / 空会话的页。
- 项目在 Dock 里不是实体：侧栏 + 建的空项目只存 GUI 的 localStorage。
- 侧栏「项目」按目录合成一行（store.mergeProjects）：置顶、改名、移除对合进来的各预设项目逐个做。
- 日常聊天（会话摘要 chat: true）不进「项目」，只在「最近」；同预设的收进一个虚拟项目（path 空），搜索里叫「日常聊天」。
- 新对话页发第一条才 thread/start：开出来先切过去，再 send。不选项目要网关能力 chatThreads。
- 品牌行的预设是新对话的默认值，同时筛侧栏「项目」和「最近」（`groupsForPreset`）。搜索跟这两列同一范围。PR 页的项目下拉仍是所有预设。
- 原生选文件夹面板是系统进程画的：cua 拿不到树，后台发不进键。
- 拖到窗口外别靠 WebView 的 pointer 事件：交给 Rust pop_out_drag 问系统鼠标状态。
- 在跑时三种发法：turn/enqueue 排队、turn/queue/steer 插话（步骤边界并进这一轮）、turn/start 停止并发送。
- 插话要看网关能力 `turnSteer`；旧版 Dock 的 turn/steer 是停掉再发。
- `turn/completed { steered }` 不是真的结束：别通知、别算刚完成。
- 用户消息的图：事件带尺寸 + 内容摘要 `digest`，像素用 `item/image { threadId, digest }` 取；本窗口刚发的用本地预览更快。历史里的图 Dock 侧按摘要存着（`$DOCK_HOME/user-images/`），刷新后照样能显示。
- 改 src-tauri 会让 tauri dev 重启整个 App：用户在用时先别改。
- 重连时订不上的旧订阅要丢掉，不能让它把连接拖死（client.ts open）。
- 删预设前看 builtin：改过的内置预设删掉是恢复内置，文案要说清楚。
- 预设编辑器整份写回（preset/update）；内置自带的子代理删不掉。
- 预设在侧栏「Agent 预设」整页里建和改（components/preset/PresetsPage.tsx）。
- 这一页没有标题行：左栏顶上是预设切换器（PresetSwitcher）+ 新建，下面接 PresetStudio 的分区导航（`sidebarTop`）。
- 别处要打开它发 `dock:open-presets { id?, create? }`，别往侧栏 / 新对话页加回调。
- 新建只在「创建预设」时写一次盘（`preset/create { preset }`）；之前都是界面里的草稿。
- 没保存就离开整页：草稿留在内存（PresetStudio 的 stashes），回来接着改。
- 技能 / MCP / 插件 / 开场示例那几步看网关能力 `presetScopes`，老 Dock 不画。
- 插件在侧栏「插件」整页（components/plugins/PluginsPage.tsx），不放回设置页。
- 技能页（settings/Skills.tsx）：按 个人 / 各项目 / Dock 自带 分组；点一行开详情，看全文、开关、卸载、立即试用。
- 个人 = `~/.dock/skills` + 各工具共用的 `~/.agents/skills`（行上 `shared`）；卸载共用的要说清别的工具也会没有。
- 开关和卸载都在 Dock 侧（`skill/enable`、`skill/delete`），回整张表就地换；自带的只能关。
- 「立即试用」发 `dock:new-chat { cwd, text }`：开新对话，命令放到输入框最前面，打了一半的字留着。
- 设置页「技能」「密钥」各一页：密钥页列全部名字，写明谁在用（模型供应商 / 插件）。单颗插件的设置卡在插件页，经 registry 的 pluginSettingsPanelEntry 挂上，宿主不 import features/plugins。
- 别处打开插件页发 `dock:open-plugins`。
- 插件源码按绝对路径走 fs/read、fs/write（components/plugins/files.ts），不绑会话。用户级 ~/.dock/plugins 也能在这一页改。
- 工具中文简介在 preset/toolGroups.ts；Dock 给的是英文。
- 工具的完整描述和参数表在 preset/ToolDetail.tsx（按 `tool/catalog` 的 `parameters` JSON Schema 画）。
- 设计稿按功能放在 wonder-ui/{shell,chat,preset,tools,pages}。
- 设置页写 Dock 配置走 dock.1 设置方法（dock/settingsApi.ts），只有 GUI 的受信 ticket 能调。
- 密钥只进不出：表单留空 = 不改，界面永远拿不到原值。
- GUI 自己的偏好（常规 / 外观 / 快捷键）在 dock/prefs.ts，不进 config.toml。
- 全局快捷键只从 dock/shortcuts.ts 取，别在组件里写死键位。
- 模型按供应商管（settings/Providers.tsx）：目录只用来填表，开了的模型以 config 为准。
- 供应商目录快照 src/dock/providerCatalog.snapshot.json 别手改：重跑 scripts/update-provider-catalog.mjs。
- 目录字段白名单和 Dock 的 dock-infra/dock-llm/src/catalog.rs 保持一致。
- 去设置某一页用 `dock:open-settings` 事件（ProfileMenu 就这么做），别往侧栏加回调。
- 用户名 / 头像是 GUI 偏好（prefs.profileName / avatar），用 Avatar 组件和 displayName 取。
- 侧栏会话下面的子代理行在 SubagentRows.tsx（Sidebar 只换了这一处调用）；整页在 SubagentPage.tsx，对话 / 输入框复用 SubagentPanel 的。
- 给结束了的子代理发消息 = 复活：store.sendToSubagent 会先开页，别在组件里自己开。
- 设置页分组一个文件：components/settings/<分组>.tsx；预览 preview.html#settings-<分组>。
- 实测：cua 前台打字才进得了 WKWebView；坐标用 AX frame 中心或元素 token。
- dock-core 链到仓库 checkout：Dock 切分支会影响 GUI 类型检查。
- 浏览器面板只走 dock.1 browser/view/*：不直连 CDP（WKWebView 没有，远程也连不到）。
- browser/view/open 连发时网关留最后收到的那个，顶掉的推 closed(replaced)。
- browser/view/input 网关按收到顺序处理（#158 起）；GUI 仍串行发，兼容旧网关。
- 首帧可能早于 open 的回包：推送按 threadId 收，不要只认 viewId。
- 文件面板只走 dock.1 fs/*：不读本机磁盘（远程 Dock 的文件不在本机）。
- 面板能改文件（能力 workspaceEdit）：调用都在 dock/fsEdit.ts。相对路径限在会话 cwd；绝对路径和 `~/` 不绑会话，进程打得开就能读、能改（能力 workspaceFilesOutside，只认受信连接）。
- 改名、移动、废纸篓、新建仍只对会话目录里的相对路径。
- 保存已有文件总带 baseModifiedMs：被 agent 改过回 conflict，让人选覆盖还是放弃。
- 有没保存的修改时，换文件 / 关面板 / 动它之前都要经 guarded 问一句。
- 树上拖动用 pointer 事件（files/TreeOps.tsx），别换成 HTML5 拖放（Tauri 会接管）。
- 表格（csv / xlsx）在预览里改：预览器登记 editable，宿主给 edit（保存、冲突、没保存的提示都是宿主的）。
- 预览器的 key 只在文件被别人改了 / 放弃修改时换：自己存的不重来，预览器的加载 effect 别依赖 size / 修改时间。
- xlsx 只改被改的格子的 XML（xlsxPatch.ts），别用 SheetJS 整份写回：社区版会丢样式、图表。
- 表格格子上盖着透明 textarea 拿焦点：div 拿焦点时中文输入法组不了字。
- 大文件按字节存走 saveBytes：分块 fs/upload，提交带 size。
- 只在 Worker 里或懒加载才用的依赖要进 vite.config.ts 的 optimizeDeps.include：不然开发时第一次用到会整页重载。
- 表格 / 文档预览在 features/file-preview，经 registerFilePreview 登记，宿主只调登记表。
- 大文件走 fs/read { raw } 分块（stream.ts）：首块小、后面加大、两个请求并行。
- 解析放 Worker（csv / xlsx），主线程不拼整份字节；行分批发、表格虚拟滚动。
- 预览器 / 编辑器别用 React.lazy + Suspense：React 19 显示 Suspense 内容会节流约 300 ms（用 features/deferred.tsx）。
- Word / PowerPoint 在沙箱 iframe（只 allow-scripts）+ CSP（nonce 脚本、不联网）里画：见 file-preview/frame.ts。
- PPTX 库预先打成 IIFE（scripts/bundle-frame-libs.mjs → file-preview/vendor/），升级后重跑。
- PDF 在主窗口画（pdf.js，isEvalSupported 关）：大文件按需取段，字体映射用 glob 成资源。
- 文本编辑器是 CodeMirror（features/file-edit，registerFileEditor）；看文件仍走只读视图。
- 编辑器根节点要撑满父级的定高（h-full + 父级 min-h-0 flex-1），滚动发生在 .cm-scroller。别让它按内容长高，整页 overflow 会把多出来的行裁掉。
- `.rhai` 用 file-edit/rhai.ts 高亮。插件源码这一页的无头检查是 preview.html，`node scripts/e2e-plugin-editor.mjs`（两者都只在本地）。
- 插件页里的 HTML 预览是沙箱 iframe（components/plugins/htmlPreview.tsx）：只 `allow-scripts`，注入 CSP。不接 `window.dock`，那是真正的 web 面板才有的桥。
- 同一页左栏的工作流来自 `workflow/catalog`。流程图和插件「作用」只画 `rhai/outline` 的结果（Rhai 语法树，界面不扫脚本）。编译深度和跑工作流、跑插件的引擎取更宽的那一档。无头检查的流程图是内置 deep-research 编出来的节点（`builtin_workflows_outline` 写到 public/real-outline.json），工具卡那一页仍是写好的节点。
- vite dev 第一次用到新依赖会整页重载：无头测之前先预热一遍。
- 无头测的 addInitScript 也在 iframe 里跑：碰 localStorage 前先判 window.top。
- 浏览器 / 文件 / 桌面 / 画布（MCP App 面板）在右侧排成一排（App 的 panes），每种最多一个；开着时不画快捷面板。
- 面板一排是兄弟节点、按种类做 key：别改成嵌套，否则加一栏会重挂别的面板（画布 iframe 重载）。
- 面板头栏控件在 PanelChrome.tsx（拖手 / 分屏 / 新窗口）；面板只留 lead / controls 插槽。
- 拖出的面板窗：`index.html?session=<id>&panel=<种类>`（PanelWindow），label `panel-*` 要在 capabilities 里。
- 关窗用 `getCurrentWindow().close()`（要 core:window:allow-close）：WKWebView 里 `window.close()` 关不掉 Tauri 开的窗。
- 「画布」（⌘⇧C、顶栏）就是内置画布 MCP App 的面板（`CANVAS_PANEL` = `mcp-app:canvas:<ui://canvas/board.html>`）：画板和 HTML 卡片的代码在 `dock-integrations/dock-mcp-apps/web/canvas/`，GUI 只当 MCP Apps 宿主，别在这里另写画布。
- 卡片页面跑在画布界面里的子 iframe（只开 allow-scripts）：宿主 AppBridge 按 `event.source` 只认界面那层 iframe，别放宽；MCP App 的 iframe 也别加 allow-same-origin 去碰 Tauri。
- 认工具项要用 toolCall.ts 的 calledTool：MCP 工具平时经 use_tool 调，本名在 tool_name 里。
- 写文件的命令只有 save_text_file / save_base64_file（Rust 侧弹存储对话框）：别加让前端指定路径的写盘命令。
- 真机测试：cua-driver 后台点击走 AX，不产生 pointer 事件；点浏览器画面要 delivery_mode foreground。
- 桌面面板实时画面走 desktop/view/*（网关经 cua-driver 只截图）；老网关只有 agent 截的图。
- 实时画面看 agent 最近操作的窗口，没有就看最前面的窗口；点击圈按 agent 截图的 size= 换算。
- 网关有 desktopControl 时：desktop/view/windows 列窗口，pin 钉住（空闲不追前台），input 把点击、滚动、打字送回那一帧的窗口。打字走画面下的输入条，按上次点击的位置送出。画面铺满面板。agent 在跑时先接手。
- 浏览器页面默认 1440×900（和 Dock 浏览器 MCP 一样），画面按帧的宽高整页缩进面板；开画面、拖面板不改页面尺寸。
- 只有菜单里明确改（自适应 / 固定尺寸）才发带宽高的 browser/view/resize，网关全局共用一份、最后改的算；面板大小变了只发 deviceScaleFactor。
- 同一窗口同一会话只开一个画面（BrowserPanel 的 useViewLease）：经典面板和 Spatial 卡排队，别各自重开互相顶掉。
- 空闲直接可操作，agent 跑时要「接手」；接手时的提醒放在画面外面（底栏 / 工具行），别盖住页面。
- 浏览器面板没标签页时地址栏能开页（browser/view/open 带 url，经浏览器 MCP，和 agent 共用）。

## 记忆图谱

- 只走 dock.1 `memory/*`（features/memory-graph/api.ts）：不读本机磁盘，远程 Dock 的记忆不在本机。
- 画布在 engine.ts（d3-force + Canvas 2D），不进 React 渲染循环；React 只交数据和选中状态。
- 整页按需加载（index.ts 用 features/deferred）：别在别处静态 import MemoryPage。
- 设置面板和抽屉都在 window 上听 Esc：先处理的 preventDefault，另一个看到就让出。
- 点的颜色只分三类（当前项目 / 全局 / 其他项目）：图上任意两点都可能挨着，颜色多了分不清。
- 按条件着色同理最多 3 组，用同一套三色；着色时没命中的变灰，不和范围色同时出现。
- 主题 / 观察用实心 / 空心区分，别再加颜色；别的项目靠聚簇位置和直接标注的项目名区分。
- 图上的文字用墨色，不跟点的颜色走。
- 换色先跑色板校验（三色两两在红绿色盲模拟下也要分得开）。
- 链接指向哪篇由 Dock 定（memory/note/get 的 targets）：前端只把 `[[…]]` 换成可点的链接，不自己解析。
- 笔记类型（kind / status / anchor / description / supersedes / sessions）用 Dock 给的 `meta`，前端不解析 YAML。
  frontmatter.ts 只拆正文，标签只给没有 `meta` 的老 Dock 兜底；类型相关的都在 noteMeta.ts。
- 类型不占填充色：负向在点外描红圈、认领琥珀虚线圈（不靠颜色也分得开），被推翻 / 被替代画淡。
- 抽屉里的弹窗放在抽屉外面：抽屉带模糊，里面的 fixed 元素会按抽屉定位。
- 零星多一篇笔记不动视野；换项目 / 范围才重新适应窗口。
- 画面没被平移 / 缩放过时，抽屉开合重新适应；动过就只挪半个抽屉宽。
- 相似建议默认只画悬停 / 选中那篇的，也不参与布局：看不见的线不该把点拉成一团。
- 整体围成一个圆（横竖拉力一样）：用户要的，别为了铺满宽画布压成椭圆。
- 指针坐标要按画布的视口宽 / 布局宽折算：设置里的「字号」给整窗加了 CSS zoom。
- 局部图谱和大图同一个引擎（`local`）：不记位置、不拖线，滚轮留给抽屉滚动。
- 图谱设置在 settings.ts（localStorage）；加设置项要同时加进 sanitize 和 RANGES。
- 列表视图是图的表格版，筛选和搜索两边要一致。

## 文档纪律

- 每完成一步，在 `docs/PROGRESS.md` 追加一行。
- 对齐一个组件，改 `docs/DESIGN-MAP.md` 一行。
- 一行只写一件事，行要短（便于小范围替换）。

## 检查

- 前端：`npx tsc --noEmit`、`npm run build`。
- 看样子：`preview.html`（假数据，不连 Dock）+ 无头 Chrome `--screenshot`。
- 走真链路：技能 `.agents/skills/dock-gui-e2e`（隔离 Dock + 假模型 + 无头 Chrome，约 5 秒）。
- 用户在用 GUI 窗口时别动它；截图走 preview。
- 协议核心：`cd ../dock-core && npm test`。
- Rust：在 `src-tauri/` 下 `cargo build`。
- 根目录的 fmt / clippy 门禁不覆盖本目录。
