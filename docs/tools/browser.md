# 浏览器（BUA）

> 属于 [TOOLS.md](../../TOOLS.md) 的一部分。改这一块只需要读本文件。

浏览器工具不在 Dock 进程里。
它们是内置 MCP 服务 `browser` 暴露的工具。
服务就是 `dock` 自己：`dock mcp browser`（crate `dock-browser`）。

## 内置 MCP `browser`

- **怎么接上**：`dock` 二进制启动时登记自己的路径。
- 登记后 `load_mcp_servers` 注入一条内置行 `[mcp_servers.browser]`。
- 这条行是 `<dock 绝对路径> mcp browser`，stdio，NDJSON 帧。
- 零配置；配置文件里的同名行整条覆盖它。
- `DOCK_BROWSER_MCP=off` 关掉内置行（测试与 CI 用）。
- 测试进程、嵌进别的宿主时不登记，所以不会凭空拉起子进程。
- 连不上照样 fail-open：`mcp-client` 保持 `Active`。
- 服务进程启动很轻：Chromium 等到第一次 `browser_open` 才拉起。

## 工具

- 公名 `mcp_browser__browser_*`，精简后 14 颗（`browser_js` + 13 颗常用原子/只读诊断工具；`browser_resize` 仅保留作网关视图缩放内部调用，不在模型 `tools/list` 暴露）：
  - `browser_js`（一次跑一段 Playwright 脚本，见下）
  - `browser_open` `browser_snapshot` `browser_click` `browser_type`
  - `browser_press_key` `browser_fill_form`（同时支持 `<select>` 与 checkbox/radio） `browser_handle_dialog`
  - `browser_file_upload` `browser_console_messages` `browser_network_requests`
  - `browser_screenshot` `browser_tabs` `browser_close`
- 内置完整 MCP Server 握手与发现：返回 `instructions`、MCP Resources（`skill://browser-mcp/SKILL.md` 与 `skill://browser-mcp/references/atomic-tools.md`）以及 MCP Prompts（`browse-task` / `read-pages`）。
- 和其它 MCP 一样：默认不进 sampler，经 `search_tool` / `use_tool`。
- 想让某个预设直接看见：`resident_tools: [mcp_browser__*]`（见 [agent-presets](agent-presets.md)）。
- MCP 工具绕过预设允许名单；预设 yml 里不再列 `browser_*`。
- `tools/list` 带 `annotations.readOnlyHint`（`browser_snapshot` / `browser_screenshot` / `browser_console_messages` / `browser_network_requests`）。
- 失败回 `isError: true`；Dock 客户端据此标 `ToolResult.is_error`，不靠猜文本。
- `browser_screenshot` 存到 `$DOCK_HOME/browser/screenshots/`，同时回 MCP `image` 内容。

## 跳转（`browser_open`）

- 到 DOMContentLoaded 就返回，`load` 最多再等 1 秒（`LOAD_GRACE`）。
  - 图片、广告、统计脚本常把 `load` 拖上好几秒，页面早就能读能点。本地测：一张 4 秒的图，以前等 4 秒，现在 1 秒。
- 跳转命令不经 chromiumoxide 发：它每页只有一个「进行中的跳转」，新跳转要排在上一次的 `load` 后面。
  - 另开一条到这一页的 CDP 连接发 `Page.navigate`（`session.rs` 的 `navigate_direct`，`async-tungstenite`，和 chromiumoxide 同一个版本）。
  - 它在跳转提交时就回话：带 `errorText`（`net::ERR_*`）就当场报错；没有 `loaderId` 是页内锚点跳转，马上返回。
  - 之后按 chromiumoxide 收到的 lifecycle 事件认**这一次**的文档（主框架 + 新的 loaderId）；中途重定向就改等最新提交的那份。
  - 以前：连不上的地址等满 chromiumoxide 的 30 秒请求超时报 `Request timed out`；紧接着的跳转被上一页的慢图拖住。
- 返回的网址读页里的 `location.href`（锚点跳转后 chromiumoxide 记的网址跟不上）。
- 本会话第一次开页：先开空白页、挂好对话框和 console / network 监听，再走同一条跳转路。
  - 第一页加载时弹的框会让调用当场返回（以前等到 45 秒超时），第一页的日志和请求也收得到。
  - 拉起 / 连上 Chromium 加开页这一段也在 90 秒上限里。

## JS 对话框与卡住的页

- 点击 / 按键 / 跑脚本弹出 `alert` / `confirm` / `prompt` / `beforeunload` 时，CDP 命令要等对话框关掉才返回。
  - 对话框一弹出，这次调用就先返回（不算失败）：写明弹的是什么，叫模型调 `browser_handle_dialog`。
  - 以前这一下会把调用一直挂着（实测 10 分钟没回），同组后面的调用全排在它后面。
- 对话框没关之前，除了 `browser_handle_dialog`（和 `browser_close`），本组别的调用立刻报错指路，不去碰被挡住的页。
- 人在面板里把对话框点掉也算关了（`Page.javascriptDialogClosed`）。
- `browser_handle_dialog` 处理对话框所在的那一页，不一定是活动页。
- 每次调用最多等 90 秒，到点报错说清是哪一步卡住。

## browser_js（Playwright 脚本）

参考 Codex 的浏览器做法（`node_repl` 的 `js(title, code)`：模型写一段脚本、一次做好几步）。
Codex 那套是闭源插件，这里用开源的 playwright-core 自己实现。

- 参数：`code`（async 函数体；只有一个表达式时直接当返回值；模型写成 `script` / `expression` / `js` / `source` 也认）、`title`（给人看的一句话）、`timeout_ms`（默认 60 秒，最长 300 秒）。
- 脚本里有：
  - `page`：本会话活动标签页的 Playwright Page。`context` / `browser` 也在。
  - `state`：本会话跨调用保留的对象（局部变量不保留）。
  - `log(...)`：收进输出。`screenshot(opts)`：存 PNG，最后一张随结果回传。
  - `snapshot(selector = 'body', page?)`：ARIA 快照文本。看整页时带上 iframe 里面（`locator.ariaSnapshot()` 不进 iframe，只给一行 `- iframe`）：
    每个 iframe 一段 `- frame "<网址>" name=…:`，最多 10 个、每个最多等 2 秒。
  - `settle({ quietMs = 500, timeoutMs = 5000, page })`：等页面安静下来——脚本开始后发出的请求都回来了（推送流、媒体不算），
    DOM 内容（增删节点、改文字）`quietMs` 没变。到点照常返回 `{ settled: false, pendingRequests }`，不抛错。用来代替固定 sleep。
  - `onDialog('accept' | 'dismiss' | { accept, text } | fn)`：在会弹框的动作**之前**声明，脚本里就地处理、记进 log，一次调用跑完。
  - `tabs`：`list()` / `get(i)` / `new(url)` / `select(页或序号)` / `close(页或序号)`（本会话最后一页不关，那是 `browser_close`）。`tabs.new` 开的页由 Rust 侧登记进本会话（`ConnectedSession::adopt`），
    `select` 指定跑完后的活动页；跑完再 `sync_targets` 收下点链接弹出的页、重写名册，GUI 画面跟着走。直接 `context.newPage()` 开的页不收（分不清是哪个会话的）。
  - `readPages(urls, { selector, mode, maxChars, concurrency, timeoutMs })`：参考 Codex 的 `tabs.content`。
    临时标签页里同时打开几个网址（默认并发 4、每页 20 秒）、读出 `selector` 区域的文字或 ARIA 快照（每页截到 4000 字）、关掉；
    按输入顺序回 `{ url, title, text }`，打不开的那项回 `{ url, error }`。临时页共用登录态、不进会话、对话框直接关，临时页弹出的新页也关。
    - 总截止时间：默认脚本时限减 3 秒（`deadlineMs` 可再收紧）；没轮到的标 `skipped: deadline reached`，已读的照常返回，不拖到执行器超时重启。
    - `urls` 可以是单个字符串；`mode` 只认 `text` / `snapshot`，写错报错；按字符截断。
  - `docs()`：用法指南（`src/js/guide.md`，启动时和执行器写在同一目录）。工具描述里只放最关键的几条规则。
- 默认超时（参考 Codex 的浏览器插件：日常动作不手写超时，慢的那一步再给）：
  - 动作 / 等待 10 秒（Playwright 默认 30 秒：定位不到时每次白等 30 秒），跳转 30 秒。写了 `timeout` 照写的来。
  - `page.goto` 没写 `waitUntil` 时到 DOMContentLoaded 就返回，`load` 最多再等 1 秒（和 `browser_navigate` 一致）；写了照写的来。
- 结果末尾一行 `page: <网址> (<标题>)`：跑完时活动页在哪（确认跳转不用再截图）。页卡住时标题最多等 1 秒。
- 定位超时、而且根本没找到元素（call log 里没有 `resolved to`）：报错后附上当时整页的 ARIA 快照（截到 3000 字），省一次「先看一眼」。
- 脚本里开了又关掉的页：执行器只报还开着的新页，Rust 侧收页时先问 Chrome 还在不在（以前白等 3 秒）。
- 指南参考 Codex 浏览器插件文档的主题（API 用法、截图、确认、安全），内容按实测问题自己写：
  先看（`snapshot()`）再动、语义定位、等条件不等时长、读要读的元素而不是 `body.innerText` + `indexOf`、
  一个脚本做完一段流程、付款 / 发送 / 删除先问、登录和验证码请用户在浏览器面板里接手。
- 实现（`dock-integrations/dock-browser/src/js.rs` + `src/js/runner.mjs`）：
  - 每个 `dock mcp browser` 进程一个常驻 Node 执行器，stdin / stdout 一行一个 JSON；死了下一次调用重起。
  - 执行器用 `chromium.connectOverCDP` 连同一个 Chromium（和 chromiumoxide 并存），按 target id 找本会话的活动页。
  - 本会话还没有页就先开一个空白页。跑完旧快照的 refs 作废。
- 依赖：Node 18+（`DOCK_NODE` 可指定）+ playwright-core。
  - 第一次用时 `npm install playwright-core@1.64.0` 到 `$DOCK_HOME/browser/js/`（只是驱动，不下载浏览器）。
  - 离线时用 `DOCK_PLAYWRIGHT_CORE` 指到已有的包目录。
- 对话框：Playwright 默认会自动关掉对话框，执行器给每页挂一个空监听让它留着。
  - 脚本先 `onDialog(…)`：就地处理，脚本接着跑。
  - 没声明：调用提前返回（由执行器判断，hub 不替 `browser_js` 盯对话框），交给 `browser_handle_dialog`。
  - 盯的是本会话的每一页：开始时的活动页、`tabs.get` / `new` / `select` 拿到的页、它们点出来的弹出页。
    对话框弹在这次脚本才开的页上时，执行器回报它在哪一页，hub 记成待处理（`ConnectedSession::note_dialog`），之后照常被挡、`browser_handle_dialog` 对准那一页。
  - 提前返回后脚本还卡在 CDP 上，对话框关掉后**接着跑完剩下的部分**；跑完之前同一会话的新脚本直接报错（「上一段脚本还在跑」），不让两段同时动一页。
- 超时：脚本取消不了，执行器回完话整个退出，下一次调用重起；所有会话的 `state` 随之清空（报错里写明）。执行器连话都没回时，Rust 侧同样杀掉它。
- 执行器起不来时，报错里带它 stderr 的最后几行；`npm install` 带 `--ignore-scripts`。
- 权限：和 bash 同级（询问）。
- 测试：`cargo test -p dock-browser --test real_chrome -- --ignored browser_js`（要 Chrome、Node、npm）。
- 本机实测能用的（2026-11，Chrome + playwright-core 1.64，`connectOverCDP`）：下载（`waitForEvent('download')` + `saveAs`）、
  `setInputFiles` 与 `filechooser`、`ControlOrMeta+A` 这类快捷键、跨域 iframe（`frameLocator`）、剪贴板（先 `grantPermissions`）、
  `page.pdf()`（无头）、`page.route` 拦截、`waitForResponse`。

## 请用户接手：`handoff_to_user`

参考 Codex 的 `requestManualHandoff`。登录、验证码、二次验证、只该本人做的确认，模型不硬闯，请用户来。

- spine 侧工具（`dock-harness/dock-spine/src/tools/ask_user/handoff.rs`，挂在 `tool-ask-user` 上），不是浏览器 MCP 的工具：
  它就是一道两选项的提问（「已完成」/「做不到」），走 `"ask"` 队列，TUI / GUI 都能答。
  - 名字不带 `browser_` 前缀：进程内不许有 `browser_*` 工具（那是退役的旧浏览器工具名）。
- 问题 id 是 `browser_handoff`：网关在 `interaction/requested` 上带 `browserHandoff: true`（`kind` 不变，嵌入 SDK 只认 `user_input`）。
- GUI：正在看这个会话就打开浏览器面板（画面跟着这个会话的活动标签页，用户直接在同一页上操作）；
  别的会话发来的不抢焦点，切过去时再打开。
- 回话：做完了提醒模型先看一眼页面再继续；没做完让它别再试这一步、告诉用户卡在哪。
  - 按整对「题面 = 已完成」判断（理由、用户备注里出现「已完成」不算）。
  - 走提问的计时：默认 30 分钟没人答算「没完成」（`GROK_ASK_USER_QUESTION_TIMEOUT_SECS` 可改）；GUI 不会一直等。
  - 没有用户能接手（非交互会话）：回「不要自己尝试登录或绕过验证」，不用提问那句「按你的判断继续」。
- 不过权限门（只是问用户）；能力档位算元工具。`code` / `cordis` 预设里按需。

## 单步工具为什么留着（2026-12 精简后）

模型拿到 `browser_js` 后大多用它；裁剪掉 8 颗高度重复或低频工具（`browser_navigate`、`browser_navigate_back`、`browser_hover`、`browser_select_option`、`browser_wait_for`、`browser_drag`、`browser_evaluate`，以及仅保留作网关内部缩放的 `browser_resize`），只保留高频且无法被 `browser_js` 完全取代的 13 颗单步/只读工具：

| 维度 | `browser_js` | 保留的 13 颗单步 / 只读工具（open / snapshot / click / type / press_key / fill_form / console / network / screenshot / tabs / close…） |
|---|---|---|
| 权限门 | 和 bash 同级（默认「询问」模式下每次都问） | 不过门（`file_upload` 除外：它把本机文件发给网站，过门） |
| 子代理能力档位 | 执行 | `snapshot` / `console` / `network` / `screenshot` 等是检索，只读子代理也能用 |
| 没装 Node / 简单查询 | 用不了 | 照样能用（chromiumoxide 直连）；`<select>` 与勾选合并进 `browser_fill_form` |

- `console_messages` / `network_requests` 读的是开页以来 Rust 侧一直在收的记录，Playwright 中途连上看不到之前的。
- `browser_open` 已统一承担「新建或跳转标签页」职责，无需再与 `browser_navigate` 并存；`browser_fill_form` 支持文本、`checkbox`/`radio` 及 `<select>`（匹配 value 或可见 label）。
- `press_key` 认常见别名（`Return` → `Enter`、`Esc`、`Del`、`Up/Down/Left/Right`、`PgUp/PgDn`）。

## 权限

- `mcp_browser__browser_js`、`mcp_browser__browser_file_upload` 与 bash 同级：`needs_permission`（`acp.rs` 中保留 `BROWSER_EVALUATE_MCP` 常量兼容性）。
  - 上传是把本机文件发给网站，弹窗摘要里列出要传的文件（`paths`，最多三个，多的写「等 N 个」）。
- 其余 `mcp_browser__*` 不过门（和以前进程内的划分一致）。
- 子代理能力档位按本名归类：看页面的算检索，动页面 / 跑 JS 的算执行。

## 会话与进程

- **一个 Chromium，共用 profile**：`$DOCK_HOME/browser/user-data`，登录态所有会话共享。
- **按会话分标签页**：每个会话一组自己的标签页、快照 refs、对话框、network / console。
- `browser_tabs` 只列本会话的页；`browser_close` 只关本会话的页。
- 本会话的页自己开的新页（`target=_blank` 链接、`window.open`）也算本会话的：
  - 每次调用前和 Chrome 对一遍，收进来、插在打开它的页右边并成为活动页（和真浏览器一样）。
  - 所以点了新开标签页的链接之后，下一步就在新页上；`browser_tabs` 列得到它。
  - 别的会话的页开的不收。
- **Chromium 不归任何一个 Dock**：谁最后一个走谁关。
  - 本进程最后一组关掉（或 stdin 关了）时看名册：别的 Dock 进程还有页开在这个 Chromium 里，就只断开自己的连接；没有了才发 `Browser.close`。
  - 名册里的页要在 Chromium 里真有才算（别的进程可能还记着上一个 Chromium 的页），进程已经不在的那份不算（`kill -9` 留下的）；读不了名册（没权限……）或问不到 Chromium 时当有人在用，不关。
  - 所以先开的 TUI 关了，GUI 里会话的标签页还在；最后一个也走了，不留孤儿 Chromium。
  - 关的时候先经 `SystemInfo.getProcessInfo` 记下浏览器进程的 pid，等它真退了才返回（最多 10 秒）：不然紧跟着的 `browser_open` 会按还没删的 `DevToolsActivePort` 连上正在退出的那个，开页报 `Failed to open a new tab`。
  - hub 没走 `shutdown` 就被丢掉（测试中途 panic、服务读 stdin 出错提前返回）：自己拉起的、名册里也没人在用就直接杀掉（以前 `kill_on_drop` 管的就是这个），别人在用的照样留着。
- **会话身份**：Dock 在 `tools/call` 的 `_meta["dock/sessionId"]` 里带。
  - 取发起调用那一页的落盘会话 id（GUI 的 threadId）。
  - 还没落盘的用页身份（`main` / `main#2`）；子代理用自己的身份，所以有自己的标签页。
  - 别的 MCP 客户端不带这个键，全部归到默认组。
- **连已有的 Chromium**：先读 user-data 下的 `DevToolsActivePort`。
  - 连得上就直接用（比如 TUI 和 GUI 各起了一个 Dock）。
  - 连不上（文件过期）才自己拉起。
- **拉起的是脱开的进程**：不用 chromiumoxide 的 `Browser::launch`（它的子进程带 `kill_on_drop`，拉起方一丢句柄 Chromium 就被杀，连别人的页一起）。
  - 用 std `Command` 拉起，unix 上自成一个进程组（拉起它的终端挂断、Ctrl-C 不波及）；从 stderr 读出 `DevTools listening on ws://…`，再像连别人的一样连上去。
  - 一条线程把 stderr 读完（别让管道写满卡住 Chromium），另一条线程轮询 `try_wait` 收尸，不留僵尸进程。
  - 参数和以前交给 `BrowserConfig` 拼出来的一样（`launch_args`），视口同样不模拟。
- 拉起时不带 `--enable-automation`、关掉 `AutomationControlled`（`navigator.webdriver` 为 false）；
  无头时 UA 换成同版本普通 Chrome（不写 `HeadlessChrome`）。
  - 以前两样都露着，Google 搜索一直弹人机验证，人在面板里也过不去。
  - 只管自己拉起的；连上已有的 Chromium 时沿用它启动时的参数。
- Chromium 被关掉或崩了：下一次调用把各组作废，提示先 `browser_open`。
- stdin 关闭（Dock 退出）：关掉本进程的全部标签页，再按上面的规则离开 Chromium。

## 审计

- 调用页开着沙箱（`/sandbox on`，见 [SANDBOX](../SANDBOX.md)、[AUDIT](../AUDIT.md)）时，Dock 在 `tools/call` 的 `_meta["dock/audit"]` 里带上审计目录，`_meta["dock/policy"]` 里带上主机规则（`[{host, block}]`，按顺序；只给内置浏览器，不发给第三方 MCP）。
- 主机规则翻成 `Network.setBlockedURLs`，套在这个会话的每个标签页上（后开的页也套）：`deny` 的主机连不上，`allow` 的排在前面优先。`ask` 规则子请求问不了人，只在跳转时（`tools/pre-execute`）问。
- 浏览器服务把这个会话标签页的网络请求写进那个目录的 `browser.jsonl`：方法、网址、状态、头（`[sandbox] redact_secrets = true` 时凭据遮住，默认原样）、远端 IP、耗时；页面文档、XHR、fetch 的正文开头（`Network.getResponseBody`，大于 4MB 的不取）。
- WebSocket 不走普通请求那几个事件，单独听 `Network.webSocket*`：握手记一条（`ws` / `wss`、101），之后的帧按段记（格式见 [AUDIT](../AUDIT.md)「WebSocket」）。
  - 每种事件各走一条通道、跨通道的先后会丢：同时就绪的按生命周期从前往后取（请求先于响应、握手先于帧）；赶在握手回来之前到的帧先攒着，连上再按顺序补上。
  - 帧的时间用 CDP 的时间戳（从握手回来算）；标签页关了或服务退出时还开着的连接也补最后一段。
- 浏览器里看到的本来就是明文，`decrypted` 记成 true；`tag` 是 `browser:<标签页>`。
- 关了审计（不再带这个键）就不再记；没开时网络监听只看一眼就跳过。

## 运行时名册与网关画面

- MCP 服务把「会话 → 标签页」写到 `$DOCK_HOME/browser/sessions/<pid>.json`。
  - 标签页变了（开、关、切）就整份重写，先写临时文件再改名；都关了就删掉。
  - 一个 hub 一份（产品里一个进程一个 hub；测试里同进程的第二个 hub 写 `<pid>-<n>.json`），多个 Dock 共用 Chromium 时互不覆盖。
  - 离开 Chromium 时也读它，看别的 Dock 进程还在不在用（见上「会话与进程」）。
  - 运行时状态，不是会话数据。
- 网关 `browser/view/*` 按它找到会话的活动标签页，另开一条 CDP 连接推画面（`dock_browser::view`）。
  - 协议见 `dock-surfaces/dock-gateway/README.md`「浏览器画面」。
  - 关视图只断自己的连接，不关页、不改 agent 那页的视口。
- 为什么不让 GUI 直连 CDP：Dock 可能在远程机器上，调试端口只在那台机器的回环上，也不该暴露。

## 显示（有头 / 无头）

- `[browser].headed`，默认无头；`DOCK_BROWSER_HEADED`（任意非空）覆盖为有头。
- 服务拉起 Chromium 时读；已开的 Chromium 不重启。
- 连上已有的 Chromium 时沿用它原来的模式。
- GUI 浏览器面板跟着这个配置走：
  - 无头：面板就是浏览器（网关推画面、转发输入），见 `dock-surfaces/dock-gateway/README.md`「浏览器画面」。
  - 有头：页面跟着真窗口走，面板仍有画面，另有「在窗口中打开」把真窗口切到最前直接操作。

## `/browser` 驾驶舱（`tool-browser`）

- named `"browser"`，只看内置 MCP 的状态：未挂载 / 未启用 / 已禁用 / 已连接 / 未连上。
- 按 `h` 切换有头 / 无头偏好；显示待批的 `mcp_browser__*` 调用。
- 不渲染网页，也不再缓存标签页与截图（那些状态在 MCP 服务进程里）。

## 细节（沿用）

- CDP 由 chromiumoxide 驱动；无 Node / Playwright。
- 快照是精简 a11y 树，refs `@eN` 给 click / type / hover / select / fill。
  - refs 留到页面真的变了（跳转、换标签页、新快照）才作废；节点真没了才报错，说清要重拍。
  - 跳转包括点击 / 输入带走的：这一页主框架换了文档（`Page.frameNavigated`，按页记），下一次用 ref 前就清掉，不拿旧文档的节点号去点新文档。同文档内的跳转（SPA 路由、锚点）和别的标签页刷新不算。
  - 以前点击 / 选择 / 填表 / 拖拽 / 上传之后整份快照就作废，接着用同一份快照的下一个 ref 报 `unknown ref (have 0 refs)`。
- 同域 iframe：`frame` / `frame_selector`（CSS 选 iframe）。
  - 跨域或找不到直接报错，不静默落回主文档。
  - framed snapshot 的 refs 只对该 frame 有效。
- `LAUNCH_ARGS` 不带前导 `--`（`launch_args` 补上）。
- 有头启动给初始窗口大小、不模拟视口，避免默认 800×600 只画一角。
- 无头时每个进会话的标签页（第一页、新标签页、页面自己开的新页、脚本开的页）都套笔记本大小的视口 1440×900（`DEFAULT_VIEWPORT`）。
  - agent 和看画面的人（GUI 面板、Spatial 卡、独立窗口）默认是同一个尺寸，站点按桌面版排。以前无头窗口默认 800×600，页面只有 756×469。
  - 窗口也给 1440×900：还没收进会话的页按它排，不按 800×600。
  - 用户在画面里改尺寸经网关调 `browser_resize`（不对模型暴露），见 dock-gateway README「页面尺寸」。
- `browser_screenshot` 整页（`full_page`）按内容大小裁、`captureBeyondViewport` 截，不改视口。
  - 以前截完会清掉视口覆盖，页面回到窗口大小，画面里看着重排一次。
- CUA 像素点击不做；桌面操作走 cua-driver（见 [computer](computer.md)）。

## 测试

- `cargo test -p dock-browser`：工具清单、协议（两代握手、isError、未知方法、坏行）。
- `cargo test -p dock-cli --test browser_mcp`：真起 `dock mcp browser`，经 `search_tool` / `use_tool`。
- 真 Chrome 冒烟（`#[ignore]`）：`cargo test -p dock-browser --test real_chrome -- --ignored --test-threads=1`。
  - 覆盖按会话分页、第二个进程连上已有 Chromium、拉起方先走不带走别人的页、hub 被丢掉不留孤儿 Chromium、P0–P2、画面与用户输入。
- 网关画面端到端（`#[ignore]`）：`cargo test -p dock-gateway --test gateway -- --ignored browser_view_streams`。
