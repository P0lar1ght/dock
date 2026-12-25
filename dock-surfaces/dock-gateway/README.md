# dock-gateway

回环 HTTP/WS Cordis 插件：把本地会话以 JSON-RPC **`dock.1`** 协议投影给宿主页面（`embed-sdk`）。

不是独立服务，是一颗插件：named service **`"gateway"`**（`GatewayHandle`），由 `dock-cli` 的 `install_app` 挂载。

## 核心不变式

| 不变式 | 实现位置 | 为什么 |
|---|---|---|
| **只绑 loopback** | `bind::parse_bind` 拒绝非回环地址；`bind_loopback` 绑定后二次校验 `local_addr()` 仍是 loopback | 网关不暴露到本机以外 |
| **默认挂载但不监听** | `gateway()` / `gateway_idle()` 只 mount，`start_listen` 由 TUI `/pair` 触发；唯一例外是 `gateway_serve`（`dock serve`，见下） | 没有配对就没有监听 |
| **CORS 反射 Origin** | `http.rs` | 有意为之：鉴权靠配对 + 一次性 ticket，不靠 Origin 白名单。**不要**改成白名单校验 |
| **不捕获长生命周期 `Arc`** | `mount` 的 `Inject` 只声明 service key | 调用点 live-lookup `Sessions` 等，不把 `Arc` 关进 HTTP 生命周期 |

> 上述任何一条都不只是约定——`parse_bind` 对非 loopback 直接返回 `Err`，`bind_loopback` 会因 `local_addr()` 非回环返回 `AddrNotAvailable`。改这些前先想清楚后果。

## 挂载方式

```rust
// 生产：挂载但不监听（/pair 时才 start_listen）
root.plugin(gateway(), ())?;
// 再挂 dock.1 的功能插件（vcs、定时任务……），各自往 "gateway.methods" 登记方法
for feature in features() { root.plugin(feature, ())?; }

// gateway_idle(bind_addr)：指定首选地址，仍不监听
// gateway_bind(bind_addr)：立即绑定（仅集成测试用）
```

- `DEFAULT_BIND` = `127.0.0.1:18991`
- `DOCK_GATEWAY_BIND` 覆盖首选地址；端口被占用时按 `PORT_SEARCH`（=32）向上找，`port 0` 交给 OS 分配
- `companion_listener` 在同一端口的另一族回环（`127.0.0.1` ↔ `::1`）上绑一个探针，绑定失败走 `CompanionStatus::Failed` 报给 UI，**从不静默**
- dispose 时 `stop_listen`（`ctx.effect("gateway-http", …)` 注册的 `Disposable`）

## 配对与鉴权（`pairing.rs`）

宿主页面先经 `/pair` 发起配对请求，用户在 TUI 确认后换得一次性 ticket，之后 WS 连接用 ticket 鉴权。

| 项 | 值 |
|---|---|
| `PAIRING_TTL` | 5 分钟（待确认的配对请求过期） |
| `TICKET_TTL` | 1 小时 |
| ticket | **一次性**，交换后即失效 |

`PairingStore` API：`request` / `poll` / `exchange` / `confirm` / `deny` / `revoke` / `issue_for_binding` / `authenticate`，状态变更经 `ctx.emit(GATEWAY_PAIRING, ())` 通知 UI 刷新。

## 无头模式（`serve.rs`，`dock serve`）

给桌面 GUI 当子进程用。`gateway_serve(bind)` 挂载即监听，config 是 `ServeConfig { application, origin }`（启动时就校验），另外 provide `"gateway.serve"`（`ServeControl`）。组合根拿它 `run(stdin, stdout)`：

| 方向 | 行 |
|---|---|
| 启动 → stdout | `{"event":"ready","protocol":"dock.1","version":…,"http":…,"ws":…,"ticket":…,"expiresAtMs":…}` |
| stdin `{"cmd":"ticket"}` → stdout | `{"event":"ticket","ticket":…,"expiresAtMs":…}` |
| 看不懂的行 → stdout | `{"event":"error","message":…}` |
| stdin EOF | `run` 返回，`dock serve` 退出 |

ticket 由 `PairingStore::issue_trusted` 签出：不要求绑定、不经 TUI 确认，但照样钉在 `origin` 上、照样一小时过期。**只经 stdout 交给父进程**，不留绑定——所以 `/v1/connection/tickets` 仍然 403，别的本机进程伪造同一个 Origin 也领不到。serve 模式下 stdout 只能写这些行，诊断走 stderr。

## 远程模式与设备令牌（`devices.rs`，`dock serve --remote`）

部署步骤见 [docs/REMOTE.md](../../docs/REMOTE.md)。这里只记网关的行为。

- `gateway_remote(bind)`：挂载即监听，**仍只绑回环**，端口占用直接报错（不顺延、不开 `[::1]`）。
- 路由只剩 `/api/ws`：配对与 ticket 的 HTTP 路由不挂。
- `connection/authenticate { token }`：设备令牌，任何模式都认；远程模式**只**认它。
  - `initialize.connection.application` 报 `device:<名字>`，`origin` 是这条连接的 Origin。
- `connection/authenticate { ticket }`：本机配对 / `dock serve`；远程模式回 `unauthenticated`。
- 同一条连接鉴权失败 5 次：服务端关连接，关闭码 `4429`。
- 连着的设备每 2 秒复查一次；被撤销就关连接，关闭码 `4401`。
- 设备令牌是受信连接：`trusted_only` 的方法（设置页、插件面板、`fs/dirs`）都能调。
  - 理由：令牌本来就能跑命令、读写工作区；远程 GUI 的设置页改的就是远端这台。
- 令牌名单：`$DOCK_HOME/devices.json`（只存 sha256，unix 0600，只有 `dock device add|revoke` 写）。
- 最后使用时间：`$DOCK_HOME/devices.seen.json`（只有网关写，和名单分开，不会覆盖新加的设备）。

## 协议（`protocol.rs` / `rpc.rs`）

- `PROTOCOL_VERSION` = `"dock.1"`，WS 路径 `WS_PATH` = `/api/ws`
- `CAPABILITIES`：`(name, supported)` 数组，`initialize` 时回给宿主
- 协议骨架（连接、线程、轮次、交互、斜杠……）写在 `rpc::dispatch` 里。
- **功能**是插件：挂载时往 `"gateway.methods"`（`GatewayMethods`）登记方法，
  随插件 fiber 注销。用 `register_methods` + `method`；给 GUI 加一页 = 再写一颗。
- 核心方法名（`rpc::CORE_METHODS`）登记不进来。
- 设置页命名空间（`config/` `secret/` `mcp/` `model/` `plugin/` `skill/` `pairing/` `device/`
  `cua/`、`browser/status`）只能登记成 `trusted_only`。
- `memory/`（记忆笔记）同样只能登记成 `trusted_only`。
- 每个方法带 `MethodPolicy`：
  - `detached`：放到连接锁外跑；
  - `trusted_only`：只认受信连接——`dock serve` 交给父进程的 ticket，或设备令牌；
    配对来的网页 `forbidden`；
  - `opens_thread`：关着的线程先开页。
- `features()` 是本 crate 自带的那几颗：
  - `gateway.settings`（设置页，全部 `trusted_only`）
  - `gateway.presets`（`preset/*`、`tool/catalog`）
  - `gateway.fs`（`fs/*`）、`gateway.mcpApps`（`mcp/app/*`）
  - `gateway.vcs`（`vcs/pr/*`）、`gateway.schedule`（`schedule/*`）
  - `gateway.surfaces`（`surface/*`）、`gateway.status`（`status/list`）
  - `gateway.toolViews`（`tool/views`、`tool/view`）、`gateway.pluginSettings`（`plugin/settings/*`）
  - `gateway.memory`（`memory/*`，全部 `trusted_only`）
- 功能插件推连接级通知用 `GatewayMethods::notify(method, params)`：
  `schedule/changed`、`surface/changed` 都是这么推的。
- 方法按域分在 `handlers/`：

| handler | 域 |
|---|---|
| `connection` | `connection/authenticate`；设置页用的 `mcp/list`、`mcp/reload`、`mcp/reconnect`、`model/list`（见下） |
| `settings` | 设置页写配置（只给受信连接，见下） |
| `thread` | 会话列表 / 启动 / 改名 / 归档 / 恢复 / 删除 / 历史 / 订阅；多线程：`thread/open` / `thread/close` / `thread/start {cwd}` / `thread/list {scope:"all"}` |
| `turn` | 发消息、流式回报 |
| `environment` | 环境信息、模型 / reasoning / approval / plan / memory / goal 设置 |
| `interaction` | `ask_user` 问答、权限请求 |
| `permission` | 权限授予状态 |
| `slash` | 斜杠命令远程执行 |
| `image_inputs` | 图片输入 |

### 设置页（MCP 与模型）

| 方法 | 作用 |
|---|---|
| `mcp/list` | 每台 MCP 服务器：`name` / `status`（`connected` / `failed` / `needs_auth` / `disabled`）/ `detail`（连着时是工具数说明，没连上时是原因）/ `toolCount` / `enabledToolCount`。不给启动命令（参数里可能带密钥） |
| `mcp/reload` | 重读 `[mcp_servers.*]`：新增的连上、删掉的断开、改过的和上次没连上的重连。回 `ok` / `serverCount`（老字段）、`summary`、`added` / `removed` / `reconnected` / `disabled` / `failed[]` 和 `servers` |
| `mcp/reconnect { name }` | 只重连这一台，不改配置；停用或认不得的回 `reconnect_failed`，连不上也是，状态里记着原因 |
| `model/list` | config.toml 模型目录：`id` / `label` / `description` / `apiBase` / `contextWindow` / `backends` / `auth`（`key` / `env` / `none`，不给密钥本身）/ `default`，外加当前全局默认 `default`。见下 |

`mcp/list` 与 `model/list` 加了只读字段（老客户端不受影响）：

- `mcp/list` 每台多出 `tools[]`（`name` / `description` / `enabled`）、`editable`、`builtin`。
- `model/list` 每条多出 `keyEnv` / `keyEnvSet`（读哪个环境变量、本进程里有没有）、`editable`。
  - `keyEnvSet` 也认 secrets.json 里同名的那项。
- `model/list` 每条多出 `provider`（连接继承自哪个 `[provider.<id>]`，没有就是 null）。
- `model/list` 顶层多出 `configDefault`（配置文件写的默认；`default` 是根页正在用的）。

### 设置页写配置（只给受信连接，`handlers/settings.rs`）

- 只认 `dock serve` 交给父进程的 ticket（`IssuedTicket.trusted`）。
- 配对来的网页、远程设备调这些一律 `forbidden`：能写 MCP 启动命令 = 能在本机跑程序。
- 读也挡：MCP 的环境变量、请求头里可能有密钥。
- 只写用户级 `~/.dock/config.toml`，经 `toml_edit` 就地改，注释和不认识的键都留着。
- 文件本身解析失败时拒绝写（`config/status` 报行号），免得覆盖掉手写的半截内容。
- 密钥只进不出：`model/get` 只回 `hasApiKey`，`secret/list` 只回名字。

| 方法 | 作用 |
|---|---|
| `config/status` | `dockHome` / `path` / `exists` / `error`（`message` + `line`） |
| `config/get` | 白名单键的值（`edit::SETTING_KEYS`）+ 盖掉它们的环境变量 + `memoryForcedOff` |
| `config/set { key, value }` | 写一个白名单键；`null` = 删掉回默认。改 `memory.*` 当场重载记忆。`sandbox.*` 校验到沙箱会认的程度：路径要绝对或 `~/` 开头，`network` 三档之一，`rules` 是 `[{ host \| command, action }]`（整份按顺序写回，空表删键） |
| `config/env { names }` | 这些环境变量在 Dock 进程里设了没有（只回布尔） |
| `model/get { id }` | 用户配置里这条模型的全部字段 |
| `model/save { model, originalId?, makeDefault? }` | 新建 / 保存；回 `model/list` |
| `model/delete { id }` | 删的是默认模型时默认改成目录里下一条 |
| `model/default { id }` | 写 `[models].default`，根页跟着换（新页从根页抄） |
| `model/test { model? \| id }` | 发一次最小请求；表单可以没保存。回 `ok` + `ms` 或 `error` |
| `profile/get` | `~/.dock/AGENTS.md`（自定义指令）与 `~/.dock/USER.md`（关于你）的路径和全文 |
| `profile/set { kind, text }` | `kind` = `instructions` / `about`，整份写回（上限 64 KB；清空写空文件） |
| `provider/list` | 用户配置里的 `[provider.*]`，每条带 `keySource`（见下），不回密钥 |
| `provider/save { provider, apiKey?, originalId? }` | 写 `[provider.<id>]`；见下 |
| `provider/delete { id }` | 连挂在下面的模型一起删；见下 |
| `provider/models { id } \| { provider, apiKey? }` | 上游 `GET {base}/models`。回 `ok` + `models[]` 或 `error` |
| `provider/catalog` | 拉 models.dev 供应商目录（精简过），只在设置页点「更新目录」时调 |
| `mcp/get` / `mcp/save` / `mcp/delete` | 编辑 `[mcp_servers.<name>]`，写完当场对账 |
| `mcp/enable` / `mcp/tool/enable` | 服务器 / 单个工具开关（同 `/mcps` 的 Space） |
| `mcp/login { name }` | HTTP 服务器的浏览器 OAuth，等授权完才回 |
| `cua/status` / `cua/action` | cua-driver 状态机；`install` / `grant` 在后台跑，进度靠轮询 `cua/status` |
| `browser/status` | 内置浏览器状态 + 有头偏好 |
| `plugin/list` | 插件目录（Dock 自带 + 用户级 + 每个已知项目，按根分组、按目录认；`scope` 是 `bundled` / `user` / `project`，`policy: true` = 这个 id 是 Dock 自带的策略，预设名单管不住它；顶层带 `bundledRoot`），带运行状态与最近的错误；在跑但回调出过错的带 `fault { hook, message, count, guard }`（`guard` = 是 `tools/pre-execute` 拦截钩子，没有就是 `null`，停掉或换版清零）；项目自带、还没点过头的插件 `untrusted: true`（`plugin/enable` 就是同意） |
| `plugin/enable` / `plugin/delete { path }` | 按插件目录启停 / 删除；启用 = 读最新文件重载，失败回到上一版；目录必须在某个插件根下。自带插件不能删；删的是盖住自带策略的那份时，自带的装回来 |
| `plugin/customize { path }` | 把 Dock 自带的插件复制到 `~/.dock/plugins/<id>/` 并换上它（自带的源码随 Dock 更新、启动时重写，要改就改这份）；回列表，外加 `path` = 复制出来的目录。用户级已有同名的报错；复制的那份跑不起来就换回自带的并报错 |
| `skill/list` | 每层发现的技能：关掉的也列（`enabled: false`），被同名盖住的标 `shadowed`，Dock 自带的标 `builtin`，`~/.agents/skills` 里的标 `shared` |
| `skill/enable { path, enabled }` | 开关一份技能（`path` 是 `skill/list` 给的 SKILL.md）；记在用户配置 `[skills] disabled`，所有会话立刻跟着变；回整张列表 |
| `skill/delete { path }` | 卸载：整个技能目录移到这台机器的废纸篓（没有废纸篓就报错，不硬删）。自带的、目录里还套着别的技能的、SKILL.md 直接摆在 `skills/` 里的不行；回整张列表 |
| `secret/list` / `secret/set` / `secret/delete` | `$DOCK_HOME/secrets.json`（0600） |
| `pairing/list` / `pairing/resolve` / `pairing/revoke` / `pairing/accept` | `dock serve` 没有 TUI：网页配对在 GUI 里批；`accept` 不落盘 |
| `device/list` / `device/add` / `device/revoke` | 同 `dock device`；令牌只在 `add` 的回包里出现一次 |

供应商（`[provider.<id>]`）：

- `apiKey` 存进 secrets.json，名字 = `envKey`；没写 `envKey` 就按 id 起（`moonshot-cn` → `MOONSHOT_CN_API_KEY`）。
- config.toml 只记名字，不写密钥。
- 改名（带 `originalId`）时，挂在下面的模型跟着改 `provider = ...`，模型 id 不动。
- `delete` 时没别的供应商 / 模型用着的密钥，从 secrets.json 一起删；删到默认模型，默认改成剩下的第一条。
- `keySource`：`secret` / `env`（环境变量，盖过 secrets.json）/ `inline` / `missing` / `none`。

会等外部的（`model/test`、`provider/models`、`provider/catalog`、`mcp/save|delete|enable|login`、`plugin/enable|customize|promote|discard`）不占连接锁。

开页（`thread/open` / `thread/start {cwd}`）时在后台加载那个项目的 `.dock/plugins`。

- `transcript.rs`：把会话事件流转成 `dock.1` 的增量报文
- `LIVE_THREAD_ID` = `"live"` 指代第 1 页（根）的会话；老客户端只用它

### MCP elicitation（`handlers/interaction.rs`）

MCP 服务器向用户要信息（表单 / URL）。网关把提问投影成 `elicit/requested` 事件，
客户端回 `elicit/resolve`；URL 模式另有 `elicit/open` 开浏览器。

| 方法 / 推送 | 作用 |
|---|---|
| `elicit/requested { elicitId, server, message, heading, url?, urlDomain?, urlWarning? }` | 服务器要用户答一件事。`url` / `urlDomain` / `urlWarning` 只有 URL 模式才有（老网关不带，客户端按 `null` 兜）：`urlDomain` 供客户端高亮防子域仿冒，`urlWarning` 是可疑地址的警告（Punycode / 明文 http） |
| `elicit/resolve { elicitId, action, content? }` | 回应。`action` 是 `accept` / `decline` / `cancel`；`content` 只有 accept 时的表单数据。解的是**这个线程那一页**队首的那条 |
| `elicit/open { elicitId }` | URL 模式：在**服务器那台机器**上开浏览器。回 `{ ok, consented }` —— `consented` 是网关有没有顺手把「用户同意」回给 MCP 服务器 |

`elicit/open` 里的 `consented` 由提问自己的 `reply_on_consent` 决定，不是客户端能选的：

- **server-initiated**（服务器发 `elicitation/create`）：回 —— 规范要求用户同意后客户端
  **MUST** 立刻回 `{"action":"accept"}`，不等 `notifications/elicitation/complete`（那是 MAY，
  服务器不发就一直挂）。
- **`-32042`**（服务器用错误码要 URL 交互）：**不回** —— 那里没有挂着的 JSON-RPC 请求要回，
  等 `complete` 通知到了才该重试原请求；提前 accept 会让服务器那边的交互还没做完就被重试。

### 多线程（能力 `openThreads`）

一个线程 = 一页（`threads.rs`）。`threadId` 是**落盘会话 id**，`live` 仍是第 1 页的别名；分页身份 `main#N` 只在网关内部用来路由事件。

| 方法 | 作用 |
|---|---|
| `thread/list { scope: "all" }` | 开着的页 + 所有目录的落盘会话（跨目录名册，不走 2 秒备忘），每项带 `cwd` / `open` / `presetId`（开着的页是它当前的预设，落盘的是 `meta.json` 记的，老会话为 `null`）；开着的页另带 `sandbox`（这一页的工作区：`root`、`home`、`mode` = `in_place` / `worktree`，工作树还有 `branch` / `git_dir`；`cwd` 是工作区里的当前目录），第 1 页另带 `alias: "live"`；子代理计数见下 |
| `thread/search { query, cwd?, limit? }` | 按标题和用户消息搜所有目录的落盘会话，回 `hits[]`：`threadId` / `title` / `cwd` / `snippet`（命中处前后一小段纯文本，只命中标题时为 `null`）/ `updatedAt`。空格分开的词都要命中；含中日韩文的查询按子串匹配，其余走 FTS 前缀匹配。还没落盘的内容搜不到 |
| `workspace/list { scope: "all" }` | 有会话的所有目录（`id` = 路径，`hasOpenThreads`） |
| `thread/start { cwd, title?, presetId? }` | 在 `cwd` 另开一页（不动第 1 页；`cwd` 是选定的项目目录，这一页的原地工作区就在它上面），回它的会话 id；预设在创建时定下：`presetId` 只切这一页并记进会话，不改全局默认；预设不存在就报 `invalid_params`、不开页；不带 `cwd` 是老语义。开出来的页一句没说、又没有连接订阅它满 10 分钟（每 60 秒扫一次，最多再晚一次扫描），网关就关掉（客户端重载 / 崩溃丢下的预开页兜底；推 `thread/closed`） |
| `thread/start { chat: true, title?, presetId? }`（能力 `chatThreads`） | 日常聊天：不选项目，网关在 `$DOCK_HOME/chats/<时间>-<短 id>` 新建一个空目录开页（远程 Dock 也一样）；预设先验、通过了才建目录；和 `cwd` 只能给一个。这种会话的摘要（`thread/start` / `thread/list` / `thread/open`）带 `chat: true` |
| `thread/open { threadId }` | 把落盘会话开成一页（在它自己的 cwd 下），预设、模型、推理强度切回会话记的那一份（`meta.json`；不改全局默认，模型已不在目录里就不切）；已开着就回那一页。`thread/model/set` / `thread/reasoning/set` 切完立刻写回 `meta.json` |
| `thread/close { threadId }` | 关页，会话留在磁盘上；第 1 页关不掉。没落盘的日常聊天（一句没说）连它的空目录一起收；`thread/delete` 删日常聊天时目录空着也收，里面有东西一律不动 |
| `thread/fork { threadId, turnId?, title? }`（能力 `threadFork`） | 把会话分叉成一份新会话，回 `{ thread }`（新会话摘要，`open: true`）；见下「分叉会话」 |
| 推送 `thread/closed { threadId }` | **连接级**：某一页关掉了，不管是谁关的（`thread/close`、终端 `/tab close`、定时任务驱动收闲页）。网关同时丢掉那一页的投影；界面把它当关着的，再发消息前先 `thread/open`。监听 `tabs/page-closed`（`PageClosed { identity, session }`） |
| `preset/list`（能力 `presets`） | 可选的 Agent 预设（顺序同 TUI `/preset`）：`id` / `label` / `description` / `icon`（客户端图标名，没写为 `null`）/ `builtin`（内置预设的 id；`origin` 为 user/project 时是改过的覆盖层，删掉即恢复内置）/ `origin`（`shipped`/`user`/`project`）/ `available`（坏掉的为 `false` 并带 `error`），外加 `defaultId`。只读：预设在 `thread/start` 时定下，没有中途切换的方法。每次现读盘（会话里写的预设下次列就在）。可选 `cwd`：列那个项目能选的（内置 + 用户层 + `cwd/.dock/presets`）；不给是进程 cwd 的项目层。`cwd` 不限定在已知项目里（任意路径的 `.dock/presets` 都会读；网关只听回环、要配对）。`thread/start` 按目标 `cwd` 的项目层校验 |
| `preset/create { preset }` | 新建用户层预设，一次写下整份定义（字段同 `preset/update`，见下）；校验不过回 `invalid_params`、盘上不留东西。**不改**默认预设。回 `preset`（同列表的一项） |
| `preset/create { name, icon?, description?, basedOn? }` | 旧写法：先建一份（`basedOn` 照它复制人设、工具名单和子代理），客户端再 `preset/update`。`icon` 只收小写字母、数字、`-` |
| `preset/get { id }` | 整份定义，编辑器用（见下） |
| `preset/update { id, preset }` | 整份写回（见下） |
| `tool/catalog { includeMcp? }` | 预设能选的工具（见下） |
| `preset/preview { id?, preset?, cwd?, role?, prompt? }`（能力 `presetPreview`，只认受信连接） | 第一次采样的完整请求，不发：在 `cwd`（不给 = 日常聊天）挂一张临时页套上预设（`preset` 给了就是这份草稿，字段同 `preset/update`，不写盘），照真实一轮拼系统提示、第 0 步提醒和工具表；`role` 给了看那个子代理被派活时的第一次采样。回 `{ presetId, role, cwd, model, system: { text, tokens, parts[] }, tools[], messages[{ kind: reminder\|user, text, tokens }], totals, notes[] }`，`tokens` 是估算。临时页不落会话、不进线程列表 |
| `preset/delete { id }` | 删用户 / 项目层预设；未改过的内置预设回错，改过的内置预设删掉覆盖层、恢复内置版本。已用它开过的会话不受影响 |

#### 预设编辑器（`preset/get` / `preset/update` / `tool/catalog`）

- `preset/get`：列表那几项，外加 `name` / `order` / `persona` / `replacePrompt`。
- `tools`：`null` = 全部已注册工具，`[]` = 不用工具，数组 = 允许名单。
- `agents[]`：`id` / `name` / `description` / `persona` / `tools` / `replacePrompt` / `listings` / `readOnly` / `keepAlive`。
- `skills` / `mcpServers` / `plugins`：`null` = 全部，数组 = 名单（能力 `presetScopes`）。
- `hooks`：`null` = 默认（跑），`false` = 不跑。
- `starters`：开场示例（最多 6 条，每条 ≤300 字）；`preset/list` 每项也带。
- `residentTools`（预设与 `agents[]` 各一份）：常驻工具，全名或以 `*` 结尾的前缀。
  - 让本来藏在 `search_tool` 后面的工具（MCP、按需、动态包）直接进模型工具表。
- `onDemandTools`（预设与 `agents[]` 各一份）：按需工具，写法同上，见 `docs/tools/agent-presets.md`。
  - `null` = 不设名单：覆盖内置预设时沿用内置名单，其余预设全部常驻；子代理继承预设的。`[]` = 全部常驻。
- `teams`：子代理分组 `[{ name, members, hub?, note? }]`；`sharedState`：共享状态 `[{ path | memory, owner?, note? }]`（能力 `presetPreview`，见 `docs/tools/agent-presets.md`）。不传 = 保持原样，`null` = 不写（覆盖内置时沿用内置的），`[]` = 不要；按名册校验，不过回 `invalid_params`。
- `agents[].builtin`：内置预设自带的角色。
- `path`：落盘的 `agent.yml`；内置没改过为 `null`。
- 损坏的预设照样回：`available: false` + `error`。
- `preset/update`：字段同 `preset/get`，整份写回。
- `residentTools` 不传（或 `null`）= 保持原样：老客户端整份写回不会把它清掉。
- `skills` / `mcpServers` / `plugins` / `hooks` / `starters` 不传 = 保持原样；传 `null` = 回到默认（全部 / 跑 / 没有）。
- `onDemandTools` 不传 = 保持原样；`null` = 清掉名单（改回不设）；数组 = 新名单。
- 按需工具写法不对同样回 `invalid_params`；另外不收会盖住 `search_tool` / `use_tool` 的条目。
- 内置预设写成 `~/.dock/presets/<id>/` 覆盖层。
- 名册里去掉的角色删掉它的文件；内置自带的角色删不掉。
- 损坏的预设整份重写。
- 校验不过回 `invalid_params`、不写盘：名为空、整份替换却没有提示词、角色 id 不合法或重复、图标名不合法。
- 常驻工具写法不对也回 `invalid_params`：单独的 `*`、中间带 `*`、含空白。
- `tool/catalog`：同 TUI `/preset` 画布左栏，默认不含 MCP。
- `includeMcp: true` 另带 MCP 行：`kind: "mcp"` + `server`（给常驻工具选）。
- 每项 `name` / `summary`（描述第一句）/ `kind`。
- 另带 `description`（发给模型的完整描述）和 `parameters`（参数的 JSON Schema，解析不了是 `null`）：配置预设时逐个看清。
- `kind`：`resident` 常驻、`deferred` 按需（按这一页当前预设的 `on_demand_tools` 与登记方式）、`dynamic` 运行中的动态包（不受允许名单限制）。

其它线程级方法（`turn/*`、`thread/environment/*` 与各种 `set`、`thread/subscribe`、`permission/resolve`、`interaction/respond`、`elicit/resolve`、`elicit/open`、`slash/execute`）接受任意线程的 id。关着的会话**按需开页**（同 `thread/open`，客户端不用先 open；同时来的请求只开一页）：`turn/start` / `enqueue` / `steer`、`thread/subscribe`、`thread/environment/*` 与各种 `set`、`slash/execute`。`turn/cancel` 与 `turn/queue/*` 对关着的会话回空结果（`cancelled: false`、空队列、`removed: false`），不开页；`permission/resolve`、`interaction/respond`、`elicit/resolve`、`elicit/open` 只对开着的页有意义，仍回 `thread_not_open`；认不得的 id 回 `not_found`。`thread/history` 例外：关着的会话也给，`events` 由落盘事件按真实时间回放（`Transcript::replay`，和重开会话重建投影同一条路），每轮都以 `turn/completed` 收尾（结果照落盘的 `turn-end` 行报，停止、出错也看得出；更早的会话没有这一行，一律补成完成，最后一次采样带错误的补成失败），客户端开着关着只要一条路径。开页走 `"tabs"` 的 `Tabs::open_at`（不切终端里正在看的页）；没挂分页服务时只有第 1 页。

`thread/history` / `subagent/history` 给整份历史时，同一轮里连着的流式增量并起来（`compact_stream_deltas`）：
- 开着的页投影里一个 token 一条 `item/message_delta` / `item/reasoning_delta`，原样给一轮就几千条。
- 连着的 N 条（N ≥ 3）留两条：前 N-1 条并成一条（正文接起来、时间用第一条的、`seq` 用第 N-1 条的），最后一条原样。
- 去重按「不大于已见最大 `seq` 就丢」（dock-core 就这样）：并过的那条带着好几个 `seq` 的正文，按 `seq` 查集合会重复。
- 起止时间都在；之后的推送照常一条条来，内存里的投影不动。

开页（`thread/open` / `thread/start`、定时任务到点开页、侧边聊天）不设页数上限。
- 终端自己开页（`Ctrl+N`、分叉、`/btw`）仍是 9 页：`Alt+1..9` 直达、标签栏一行放得下。
- 每页常驻内存（实测调试版约 26MB）：客户端可以自己关掉闲着的页（桌面端的做法见 dock-gui）。

投影每页一份（`handle.rs` 的 `transcripts`，共用一条 broadcast，事件带页身份）；订阅是「页 → 客户端订阅时用的 `threadId`」，推送时用那个 id。会话事件按 `session/page-event` 路由，`turn/completed` 只在那一页记下 `LogEvent::TurnEnd` 时发（一轮一次，流式中途不发；和其它会话事件一样按 `session/page-event` 路由），`status` 是 `completed` / `cancelled` / `failed`，失败带 `error`（错误文本，以前只回给 TUI）；`item/tool_completed` 的 `status` 照 Dock 落下的 `is_error` 报：`completed` / `failed`，停止时的中断结果（以「已中断。」开头，可能带运行时长和已产出的输出）为 `cancelled`，权限门拒绝的（以「权限被拒绝」开头，含无人值守时等审批超时的）为 `denied`；权限 / 提问 / 计划 / elicitation 的事件载荷是 `()`，挨页按队首序号（`front_seq`）对账——同一条不重报，换了一条先报旧的 resolved。elicitation 的 `elicit/requested` 另带 `server` / `message` / `heading`；URL 模式再带 `url`（完整地址）、`urlDomain`（域名，给客户端高亮）、`urlWarning`（可疑地址的警告：Punycode / 明文 http）——这三个字段老网关不带，客户端按 `null` 兜。提问（`interaction/requested`）每题带 `multiSelect`（多选题可以选多个）；`handoff_to_user` 的提问另带 `browserHandoff: true`（`kind` 仍是 `user_input`），客户端据此打开这个会话的浏览器面板；`interaction/respond` 的 `answers[]` 每题 `{questionId, values: [选项标签…], other?}`，`other` 是自己写的回答，既算答案也作为备注交给模型；旧形状 `{questionId, value, kind: option|other}` 仍收。线程级的斜杠命令用 `GatewayHandle::scoped(page)`，下面一串 `cmd_*` 读的 `gateway.ctx()` 就是那一页。

### 浏览器画面（能力 `browserView`，`handlers/browser_view.rs`）

看某个会话正在用的浏览器标签页，并能接手操作。本地、远程、网页端走同一条路。

| 方法 / 推送 | 作用 |
|---|---|
| `browser/view/open { threadId?, url?, viewport?, quality?, maxWidth?, maxHeight?, crisp? }` | 挂到这个会话的活动标签页，回 `viewId` / `targetId` / `url` / `title` / `tabs` / `headed` / `crisp`；见下 |
| `browser/view/resize { viewId, width?, height?, deviceScaleFactor? }` | 用户在画面里改页面尺寸（带宽高，能力 `browserViewport`）；只带 `deviceScaleFactor` = 只换这个画面的静止帧倍数。见「页面尺寸」 |
| `browser/view/input { viewId, event }` | 用户输入，回 `{ ok, select?, copied? }`；见下 |
| `browser/view/focus { viewId }` | 有头浏览器：把它的窗口切到最前 |
| `browser/view/navigate { viewId, url? \| action? }` | 地址栏；`action`：`back` / `forward` / `reload` / `hard_reload`（绕过缓存，能力 `browserHardReload`） |
| `browser/view/tab { viewId, action, targetId?, url? }` | 标签栏：`switch` / `close`（带 `targetId`）/ `new`（`url` 可省，默认空白页）；能力 `browserTabs` |
| `browser/view/close { viewId }` | 关视图（不关页）；连接断开时自动全关 |
| 推送 `browser/view/frame` | 一帧：`data`（base64 JPEG）、`mime`、`width` / `height`（视口 CSS 像素）等 |
| 推送 `browser/view/status` | 换了标签页，或地址 / 标题变了 |
| 推送 `browser/view/tabs` | 会话的标签页列表变了：`tabs` = `[{targetId, url, title, active}]`（能力 `browserTabs`） |
| 推送 `browser/view/closed` | 视图结束：`no_tab`（会话的标签页都关了）/ `browser_exited` |

- 标签页来源：浏览器 MCP 写的运行时名册 `$DOCK_HOME/browser/sessions/<pid>.json`。
- 按页的会话身份找（`dock_spine::mcp_session_key`，和 MCP 调用带的是同一个）。
- 会话还没开标签页：`no_tab`；浏览器没在跑：`browser_unavailable`。
- 名册里的页挂不上（崩了 / 被关了、名册还没改）：先经 MCP 调 `browser_tabs` 让它清掉死页。
  - 会话一页不剩：`no_tab`（推送里同样报 `no_tab`）；带了 `url` 就开新页。
  - MCP 回「这个会话还没有标签页」也算一页不剩：名册里剩的是被杀掉的 MCP 进程留下的旧文件
    （重启 GUI 后常见），那些页跟着旧 Chromium 没了，不报 `browser_unavailable`。
- `open` 带 `url`、会话又还没有标签页：经浏览器 MCP 替它开一页（能力 `browserViewport`）。
  - 走 `dock_spine::Mcp::call_as`：以那页的身份调 `browser_open`，不进对话流、不过权限门。
  - 开出来的页记在这个会话名下，agent 接着能用；已有标签页时 `url` 不起作用。
  - 浏览器 MCP 没连上 / 开页失败：`browser_unavailable`。
- 页面尺寸：默认是浏览器 MCP 给每页套的笔记本大小 1440×900（见 docs/tools/browser.md），agent 和
  所有画面看到的是同一页、同一尺寸。同一页常常同时有几个画面（GUI 面板、Spatial 卡、独立窗口、别的设备）：
  - 只有 `resize` 带宽高才改页面（用户在某个画面里明确改尺寸），记进**全网关共用的一份**（按会话、按标签页），
    最后改的算；别的画面按帧的 `width` / `height` 缩放显示，不去改回来。
  - `open` 的 `viewport` **不改页面尺寸**：新开一个画面不会把别人定的尺寸挤掉。以前每个画面按自己的面板定尺寸、
    `open` 就改，之后各自隔 1.5 秒按自己的改回去，两个画面同时开着时页面在两个尺寸之间来回跳。
  - 经浏览器 MCP 的 `browser_resize` 设在 MCP 那条 CDP 连接上：agent 看到的是同一尺寸，画面关了也不回弹。
  - 换标签页新页没有覆盖：帧尺寸和定下的对不上就重设（至多 1.5s 一次）。没人定过的页不管（就是默认尺寸）。
  - 尺寸**按标签页记**：改过的那个页记住自己的尺寸，切回去时套回那个尺寸；没改过的页用最近一次定的尺寸。
  - `resize` 和 `input` 排同一条队，连发时最后那次最后生效；改完补一张静止帧。
- `viewport { width?, height?, deviceScaleFactor? }`（`open`）：宽高要么都给要么都不给，至少带一样。
  - 只用 `deviceScaleFactor`：这个画面的静止帧按几倍截（1–3），页面的设备像素比不改（agent 的截图不变）。
    画面显示的大小变了用只带 `deviceScaleFactor` 的 `resize` 换倍数。
  - 带了 `viewport` 而没给 `maxWidth` / `maxHeight`：流里的帧不再缩小（上限 4096）。
- 静止帧（帧里 `still: true`）：无头 screencast 只出 CSS 像素，页面不动时一帧不推（刚挂上也不推）。
  - 画面停下 150ms、刚挂上、换了标签页、改了视口：补一张 `captureScreenshot`（`clip.scale` 按 DPR）。
  - 截的时候先停流再接着推：放大栅格化的过渡帧不推；内容没变的重复帧也不推，不会来回补帧。
- agent 换了活动标签页，画面跟着换（每 400ms 看一次名册），推 `status`。
- 标签栏（能力 `browserTabs`）：`tabs` 按名册顺序（和 `browser_tabs` 的序号一致），地址标题现查 Chrome。
  - 每 400ms 对一次，变了推 `browser/view/tabs`；名册里有、Chrome 里已经没了的页不列。
  - `browser/view/tab` 以那页的身份调浏览器 MCP 的 `browser_tabs`（序号按名册现查）：
    用户和 agent 共用当前页，面板切到哪页 agent 就在哪页；画面和标签栏由推送跟上。
  - 关最后一页改调 `browser_close`（关掉这个会话的浏览器页），随后推 `closed { reason: "no_tab" }`；
    页不在了回 `not_found`，MCP 回错是 `tab_failed`。
  - 和 `input` / `resize` 排同一条队：点了新标签页紧接着敲的字落在新页上。
  - 页面自己开的新页（`target=_blank`、`window.open`）要浏览器 MCP 收进会话才进名册：
    看到 opener 是本会话的页、还没进名册的，就（至多每秒一次）在后台调一次 `browser_tabs` 催它收。
- 清晰画面（`crisp`）：流里的帧只当「变了」的信号，推的全是按 DPR 截的静止帧。
  - 画面变了至多 30ms 截一张（节流不是防抖：连续滚动照样出帧），一次只截一张。
  - 默认：带了 `viewport` 且是本机网关时开；远程网关推 CSS 像素帧省流，停下再补清晰帧。
  - `open` 带 `crisp: true / false` 覆盖默认；回包里的 `crisp` 是实际用的。
  - 截图失败时退回推那一帧流里的画面。
- 有头浏览器（`[browser].headed` / `DOCK_BROWSER_HEADED`，和 MCP 拉起 Chromium 读的同一个配置）：
  - `open` 回 `headed: true`；页面跟着真窗口走，`viewport` / `resize` 不改页面视口。
  - 不开清晰画面（`crisp` 恒为 false）：有头的流本来就是设备像素，Retina 上 2 倍。
  - 静止帧按原生像素截、不带 `clip.scale`：那会让 Chrome 在真窗口里按倍数重渲染，窗口一直闪。
  - `browser/view/focus` 把窗口切到最前（CDP `Page.bringToFront`），用户直接在真窗口里操作。
  - 连上的是先前以另一模式启动的 Chromium 时，以配置为准（见 docs/tools/browser.md）。
- 流控：帧写到 WebSocket 之后才回 CDP `screencastFrameAck`，慢客户端不会攒帧。
- `event` 的形状（坐标是页面视口 CSS 像素，客户端按帧的 `width` / `height` 换算）：
  - `{type:"mouse", action:"move"|"down"|"up"|"click", x, y, button?, buttons?, clickCount?, modifiers?}`
    - `buttons`：此刻按着的键（DOM `MouseEvent.buttons`）；拖动时的 `move` 不带，页面当成悬停。
  - `{type:"wheel", x, y, deltaX, deltaY, modifiers?}`
  - `{type:"key", action:"down"|"up"|"press", key, modifiers?}`（DOM 键名：`Enter`、`a`）
  - `{type:"text", text}`（输入法上屏、粘贴）
  - `{type:"select", index}`：把上次点开的 `<select>` 设成第 `index` 项，发 `input` / `change`。
  - `modifiers`：`["Alt","Control","Meta","Shift"]` 的子集。
- 下拉框：原生 `<select>` 弹层画在页面之外，画面里看不见，点开了还会隐形吃键。
  - 按下（左键）落在单选 `<select>` 上：不发给页面，回 `select`，跟着的抬起也吞掉。
  - `select`：`{x, y, width, height, selectedIndex, options:[{label, disabled, group}]}`（页面 CSS 像素）。
  - 客户端画菜单，选好发 `{type:"select", index}`；多选、列表样式、禁用的照常点。
  - 一次点开只认一次 `select`（选完就清掉记下的控件），迟到的不会改到旧控件。
  - 已知边界：closed shadow DOM 里的 `<select>` 探不到（`elementFromPoint` 停在宿主上），照常发点击。
    网站自绘的下拉菜单本来就画在页面里，直接点即可。
- 编辑快捷键：⌘ 或 Ctrl 加 A / C / X / Z（Shift+Z）/ Y 带 CDP `commands` 执行。
  - macOS 上这些由系统菜单处理，光发按键页面不动。
  - C / X 回 `copied`（选中的文字）：页面的剪贴板在 Dock 那台机器上，客户端写进自己这边。
- 地址栏：没写协议补 `https://`，本机和内网地址（`localhost`、`127.0.0.1`、`192.168.x.x`…）补 `http://`；
  只放行 http / https / about / data / file（`javascript:` 拒）。
  - 不像网址的拿去 Google 搜索（`抖音`、带空格的词）；`?` 开头强制搜索。
  - 像网址：认得的协议、本机、IP，或主机名里有点且最后一段是字母（`douyin.com`、`例子.中国`）。
- 这几个方法不占连接锁（挂上去要几秒）；视图是连接级的，不进会话、不落盘。
- 同一会话连发 `open`：最后收到的那个留下。
  - 先完成、已回了 `viewId` 的被顶掉时推 `closed { reason: "replaced" }`；
  - 晚完成、已经不是最新的回错误 `superseded`。
- 同一视图的 `input` 按收到的顺序一个个发给页面，客户端不用等回包再发下一个。

### 桌面画面（能力 `desktopView`，`handlers/desktop_view.rs`）

桌面（CUA）面板的实时画面：agent 正在操作的那个窗口，经 cua-driver 只截图。

| 方法 / 推送 | 作用 |
|---|---|
| `desktop/view/open { threadId?, maxDimension?, pid?, windowId? }` | 开始推画面，回 `viewId` / `threadId`。带了 `pid` 和 `windowId` 就钉住那个窗口 |
| `desktop/view/windows { threadId? }` | 可钉的窗口：`[{ pid, windowId, app, title, zIndex }]`（能力 `desktopControl`） |
| `desktop/view/pin { viewId, pid?, windowId? }` | 钉住；两个 id 都不给就是松开，回到跟随 |
| `desktop/view/input { viewId, event }` | 用户的点击 / 拖动 / 滚动 / 打字 / 按键，打到最近一帧的窗口。坐标是这一帧的像素 |
| `desktop/view/close { viewId }` | 关视图；连接断开时自动全关 |
| 推送 `desktop/view/frame` | 一帧：`data`（base64）、`mime`、`width` / `height`（像素）、`source`、`window` |
| 推送 `desktop/view/closed` | 视图结束：`driver_unavailable` / `replaced` |
| 推送 `desktop/view/cursor` | agent 做了一次桌面动作：光标位置 + 动作（能力 `desktopCursor`，见下） |
| 推送 `desktop/view/status` | 画面状态变了：`live` / `no_window` / `capture_failed`，带 `message` |

- 看哪个窗口：会话最近一次带 `pid` + `window_id` 的 cua-driver 调用（`source: "agent"`）。
  - 直调和经 `use_tool` 的都认；按日志版本缓存，日志没变不重扫。
  - 还没有就取最前面的普通窗口（`list_windows` 的最大 `z_index`，`source: "front"`）。
  - 跳过 Dock 自己、系统界面，和 cua-driver 画光标的全屏浮层（「Cua Driver」，截它只会失败）。
- 截图：`get_window_state { include_accessibility_tree: false, max_dimension }`（缺省 1280）。
  - 以那页的身份调（`Mcp::call_as`），不进对话流、不过权限门（只读）。
- 节奏：帧写出去了才截下一帧。
  - agent 5 秒内动过桌面：间隔不短于 250ms（约 4 帧/秒）；否则 1 秒一帧。
  - 会话日志里出现新动作就立刻补一帧；截不到时 800ms 后再试。
- 每次 cua-driver 调用最多等 5 秒；`open` 时连不上 / 超时直接回 `driver_unavailable`。
- 中途 cua-driver 断了推 `closed`。
- 截不到不默默重试：推 `status`。
  - `no_window`：没有可看的窗口（agent 没碰过、前台只有 Dock / 系统界面）。
  - `capture_failed`：`message` 带原因，比如「截不到「Grok Bot」：窗口已关闭 · 正在重试」。
  - 连续 2 次截不到才报（agent 自己的慢调用让截图排队超时一次不算）。
  - agent 的窗口连续 3 次截不到：先看最前面的窗口，agent 再动手时换回来。
  - 截到了推 `live`；状态没变不重复推。
- `cursor`：窗口截图里没有 agent 光标（cua-driver 画在屏幕浮层上），客户端自己画。
  - 来源：会话日志里 agent 新做的 cua 动作（视图打开前的历史不算）。
  - 位置：`get_agent_cursor_state`（按动作带的 `session` 问，没带问连接的隐式会话）。
  - 屏幕坐标按窗口的 `bounds` 换成相对位置：`x` / `y` 在 0–1（窗口外会超出）。
  - 问不到时 `x` / `y` 为 `null`（按键这类不动光标），客户端留在原处。
  - `action`：`click` / `double_click` / `right_click` / `drag` / `scroll` / `type` / `key`。
  - `label`：输入的字（最多 12 字）或滚动方向；`keys`：按键（`["cmd","shift","n"]`）。
  - `windowId`：画面上这个窗口；动作换了窗口时等新窗口截到再推。
  - `move_cursor` 不推：它报的位置是原样入参，和别的动作的屏幕坐标对不上。
- `window`：`pid` / `windowId`，解析得到时还有 `app` / `title` / `bounds` / `screenshotScale`。
- 同一会话再 `open`：旧的推 `closed { reason: "replaced" }`。
- 钉住（`source: "pin"`）之后不挑最前面的窗口。刷新只在打开时、agent 对这个窗口动手时、用户 `input` 之后。空闲时不再按秒推前台。截不到也留在这个窗口上。
- `input` 的 `event.type`：`click`（`x` `y` `button?` `count?`）、`drag`（`x` `y` `toX` `toY`）、`scroll`（`x` `y` `dx` `dy`）、`text`（`text`，可带 `x` `y`）、`key`（`key` `modifiers?`）。以这页的身份调 cua-driver，不进对话流、不过权限门。同一视图的 `input` 按收到的顺序一个个做。预览帧是 `display_only` 的 JPEG，每个视图自己一个会话名 `dock-view-<viewId>`（驱动说这个名字已结束时再加序号）；操作前补一张 PNG。`capture_id` 只附在单击上。`post_action_wait` 为 `none`。后台被拒（窗口藏着）时这一下改 `delivery_mode: foreground` 再试一次。`windows` / `pin` / `input` 只认受信连接，配对来的网页回 `forbidden`；`open` / `close` 仍可看画面。
  - 事件可带它点的那一帧的 `pid` / `windowId` / `width` / `height`。和当前帧不一致回 `not_ready`（「画面已经换了」），不打到新窗口上。
  - 截图和这次操作共用一把锁：点击用的像素帧不会被截图中途换掉。

### 工具结果里的图（能力 `toolImages`）

- `item/tool_completed` 带 `attachments`：每张图 `{ type, index, mimeType, width, height, byteLength }`。
- 只给元数据；`index` 是在这次工具结果里的位置（空图不投影、不占号）。
- 像素：`item/image { threadId, itemId, index? }` → `{ mimeType, width, height, data }`（base64）。
- 开着的会话读内存，关着的读落盘（和 `thread/history` 同一套查找）；找不到回 `not_found`。
- 典型来源：cua-driver 的 `get_window_state` 截图；GUI 的 CUA 面板和工具卡用它。

### 用户消息里的图（`handlers/thread.rs`、`handlers/turn.rs`）

- 落盘：像素按内容寻址存进 `$DOCK_HOME/user-images/<摘要前两位>/<摘要>`，`chat_history.jsonl`
  只写摘要和元数据（不写 base64、不写路径）。关着的会话读的是引用，要像素时才按摘要读文件。
- `item/user_message` 带 `attachments`：每张图 `{ type, index, digest, mimeType, width, height, byteLength }`，
  `digest` 是内容的 sha256（十六进制）。
- 像素：`item/image { threadId, digest }` → `{ digest, mimeType, width, height, data }`（base64）。
  - **会话级凭据**：只给这个会话引用过的摘要——已经落进历史的用户消息里的图，或者还没送达的
    （排队中 / 插话等待，入队时就落了盘，这段时间客户端也要显示缩略图）。别的会话拿同一个摘要来要，
    回 `not_found`。
  - 摘要只认 64 位十六进制，读回的字节要和摘要对得上，否则回 `not_found`。
- 带了 `digest` 就按用户图取，`itemId` / `index` 不看；工具结果那张图的老用法不变。

### 撤回消息（能力 `threadRewind`，`handlers/thread.rs`）

`thread/rewind { threadId, turnId }` → `{ threadId, message, images[] }`：撤回 `turnId` 那条用户消息。

- 它和它之后的对话全部删掉，内存与落盘一起（`Sessions::rewind_to_user`）。
- `message` 是原正文，发送时补在前面的 `[Image #N]` 已去掉；`images[{ mimeType, width, height, dataBase64 }]` 是它带的图。
  客户端放回输入框，改完照常 `turn/start`（图片重新 `imageInputs/put`）。
- `turnId` 要是用户消息开的那一轮（`item/user_message` 的 `turnId`）；不是或已不存在回 `not_found`。
- 正在跑就先停（同 `turn/cancel`），等它停下最多 5 秒，停不下回 `busy`。还有排队的消息回 `queued`。
  等的期间别的连接又排进消息或开了新一轮，同样回 `queued` / `busy`，不撤。
- 会话图片槽里还没随用户消息发出的图一并清掉（排队消息的图跟着队列项走，只在送达那一刻才放进槽，
  所以这里只可能是正在送达的那一条的）。
- 撤回点早于最近一次压缩时，压缩作废，模型历史回到完整的显示日志。
- **工具已经做过的事（写过的文件、跑过的命令）不会撤销**，日志只是不再记得它们。
- 投影按截断后的会话重建，`seq` 重新编号：客户端整份重拉 `thread/history`。
- 关着的会话按需开页；不占连接锁（要等那一轮停下）。

### 分叉会话（能力 `threadFork`，`handlers/thread.rs`）

`thread/fork { threadId, turnId?, title? }` → `{ thread }`：开一份新会话，历史是来源截到 `turnId`
那一轮结束（下一条用户消息、连同它前面的插话提示之前）；不给 `turnId` 是整份。来源不动。

- 新会话是一张新开的常驻页（`Tabs::fork_session`），在来源的 `cwd` 下立刻落盘，`thread/list` 里就有；
  不切终端里正在看的页。模型、权限模式、预设从来源页继承，之后两边各改各的。
- 历史按值复制（`Sessions::fork_snapshot` / `seed_fork`）：显示日志、时间戳、用户图片照抄。来源最近一次
  压缩的截断点不晚于分叉点时压缩一起带上；否则模型历史回到截出来的完整日志，太长时下一轮照常自动压缩。
- `turnId` 和 `thread/rewind` 同一套：用户消息开的那一轮；不是或不存在回 `not_found`。新会话的投影按
  它的历史重建，轮次 id 从 `t1` 重新数。
- 来源正在跑时，整份（或截到正在跑的那一轮）会带上半截回复和没有结果的工具调用，回 `busy`；从已经结束的
  轮次分叉照常。还没有对话回 `invalid_params`。侧边聊天不能分叉（`fork_failed`）。
- 标题：给了 `title` 用它，否则是来源标题加「（分叉）」。
- 关着的会话按需开页（同 `thread/open`）。终端里的同类操作是 `/tab fork`（`Ctrl+F`，带的是压缩后的
  `model_history`、不截轮次）。
- **来源**（`lineage`，docs/SUBAGENT-FORK.md 第 4 节）：新会话的摘要和落盘的 `meta.json` 都带
  `{ parent, root, at: { events, turn }, context: "fork", agent: "self", by: "user", time }`——`parent`
  是来源会话 id，`root` 是整棵树的根（来源自己是根时就是它），`at.turn` 是截到的第几条用户消息（从 0 数）。
  `thread/list` / `thread/open` 的每一项都带 `lineage`，根会话、老会话是 `null`。来源写一次，之后不改。

### 排队、插话、停止并发送（能力 `turnSteer`，`handlers/turn.rs`）

一轮在跑时再发一条有三种意思：

| 方法 | 意思 |
|---|---|
| `turn/enqueue` | 排队：这一轮结束后单独成一轮。回 `status: "queued"` |
| `turn/steer` | 插话：交给正在跑的这一轮，在下一个步骤边界送达（采样、工具都不打断）。回 `status: "steering"`；空闲时等同 `turn/start`（`running`） |
| `turn/start` | 停止并发送：停掉正在跑的这一轮，马上发这一条（空闲时就是发） |
| `turn/queue/steer { queueId? }` | 把一条排队的消息改成插话（省略 = 最早那条）。回 `steered`；没有这条、或页没开着为 `false` |

- 送达：一步开头、采样之前（和子代理信箱同一个位置），落成插话提示 + 用户消息。模型给出最终回复时
  还有插话没送达，就不收尾、送达后再采一步。这一轮已经收尾才到的，转成排在最前的消息。
- 让路：插话在等时，前台 `bash` 超过 2 秒还没跑完就转后台（不杀，回 job_id 和已有输出）。
- 正在压缩时没有可并的采样：插话排到最前，压缩完就发。
- `turn/queue/list` 先列等着送达的插话（`kind: "steer"`、`status: "pending"`），再列排队的
  （`kind: "queue"`）；插话送达前可以 `turn/queue/remove` 撤回。
  每项带 `images[{ digest, mimeType, width, height }]`：这条消息自己的图（没有就是空数组），
  像素按 `item/image { threadId, digest }` 取。图绑在这条消息上，排队 / 改插话 / 送达都不换主人。
- 投影：插话从它那条 `item/user_message { steered: true }` 开新的一轮（气泡排在它之前的工作后面），
  被它截开的前一段以 `turn/completed { status: "completed", steered: true }` 收尾——不是真的结束，
  客户端别据此提示「回复完成」。回放（`thread/history`、重开会话）一致。
- 撤回插话（`thread/rewind`、取消时收回输入框）连带它前面的提示一起摘掉。

### 侧边聊天（能力 `sideChat`，`handlers/side_chat.rs`）

从一个会话分叉出来的只读旁问（同 TUI `/btw`）。GUI 开在右侧面板里。

| 方法 / 推送 | 作用 |
|---|---|
| `thread/aside/start { threadId }` | 给主会话开它的侧边聊天（已有就回那一个）。回 `{ thread, parentThreadId, existing }` |
| `thread/aside/handback { threadId }` | 侧边聊天整理一段写进主线的笔记（调一次模型）。回 `{ note }`，只起草不写 |
| `thread/aside/merge { threadId, note }` | 把笔记写进**主会话**。回 `{ delivery: "nextStep" \| "history" }` |
| 推送 `item/side_note { itemId, text }` | 主会话里写进来的笔记，挂在它落下时的那一轮上，进 `thread/history` |

- 侧边聊天就是一个线程：`turn/start`、`thread/subscribe`、`thread/close` 等照常用它的 `thread.id`。
- 带着主会话到此为止的上下文（给模型参考），工具只读；会改东西的命令要用户批准。
- 投影只从分叉那一刻往后：`thread/history` 的 `events` 不重放主线。
  - 旧的 `messages` 字段按会话日志给，仍带着主线快照。
- 不落盘、不进 `thread/list`；每个主会话最多一个。
  - 同一会话并发 `start` 只开一个，后到的回 `existing: true`。
- 主会话关页时它一起关（`thread/close`、TUI `/tab close` 都算）。
- 主会话那一页换了会话（`Ctrl+W` / `/resume`）后，旧的侧边聊天不再属于它：
  - 对新会话 `start` 会开一个新的；旧的那个关面板时照常 `thread/close`。
- `handback`：侧边聊天还在回答回 `busy`；模型没写出正文回 `draft_failed`。
- `merge`：笔记 ≤2000 字。主会话在跑就下一个步骤边界并入（`nextStep`），
  闲着直接落进历史（`history`）。**不开新的一轮**。
  - `delivery` 只是提示：按发命令前的状态给，这一轮恰好在那之间收尾时，
    回的是 `nextStep`，笔记实际补在轮末。以 `item/side_note` 推送为准。
  - 落盘是一条 system-reminder（前缀固定），旧客户端看不到它。

### 工作区文件（能力 `workspaceFiles`，`handlers/fs.rs`）

看和改会话 cwd 里的文件（GUI 的文件面板）。路径都相对会话 cwd，用 `/` 分隔。

| 方法 | 作用 |
|---|---|
| `fs/list { threadId?, path?, hidden? }` | 列一层：`entries[{ name, path, kind, size?, modifiedMs? }]`、`truncated` |
| `fs/read { threadId?, path, maxBytes? }` | 读一个文件，`kind` 见下；受信连接的 `path` 也可以是绝对路径或 `~`（见下） |
| `fs/read { threadId?, path, raw: true, offset?, length? }` | 原样读一段字节，见下 |
| `fs/find { threadId?, query, limit? }` | 按名字找文件（快速打开）：`paths` |
| `fs/write { threadId?, path, text \| data \| uploadId, baseModifiedMs?, create? }` | 保存 / 新建，见下 |
| `fs/upload { threadId?, uploadId, offset, data }` | 分块暂存要保存的字节：`size` |
| `fs/mkdir { threadId?, path }` | 新建文件夹（中间缺的一并建）：`path` |
| `fs/rename { threadId?, from, to }` | 改名 / 移动：新的 `path` |
| `fs/trash { threadId?, path }` | 移到系统废纸篓 |

- `kind`：`dir` / `file` / `symlink`（列目录）；`text` / `image` / `binary`（读文件）。
- `text` 带 `text`、`truncated`（默认上限 512 KB，`maxBytes` 可调小）；截在字符边界上。
- `image`（png / jpg / gif / webp / bmp / ico，≤ 8 MB）带 `mime` 和 base64 `data`。
- svg 按文本回，另带 `mime: image/svg+xml`；其它二进制只给大小。
- `raw: true`（能力 `workspaceFilesRaw`）：回 `kind:"bytes"`、`offset`、base64 `data`、`eof`。
- `raw` 不认类型、不转码：GUI 分块拉大文件，自己解析表格 / 文档。
- `raw` 一块默认 1 MiB、最多 4 MiB（`length`）；`offset` 过了末尾回空块。
- 照 `.gitignore`（不管是不是 git 仓库）；默认不列点开头的文件，`hidden: true` 才列。
- 一层最多 5000 项；找文件最多走 10 万个文件，按文件名连续命中打分。
- 相对路径出了会话 cwd 就拒（`..`、指到外面的符号链接）：`invalid_params`。
- 绝对路径和 `~` / `~/…`（能力 `workspaceFilesOutside`）：受信连接能读、能改进程自己打得开的文件，不需要开会话。读不了、写不了就是没有这个权限。
- 回的 `path`：读是调用方给的路径，写是规范化后的绝对路径。`raw` 分块读同样认绝对路径。
- 绝对路径和 `~` 只认受信连接（桌面 GUI、设备令牌）：配对来的网页在连接这一层就回 `forbidden`。
- 新建、改名、移动、移到废纸篓仍只收相对路径，出了会话 cwd 就拒。
- 相对路径只认开着的会话（`thread_not_open`）；不占连接锁，读盘在阻塞线程里。
- 改文件的四个方法（能力 `workspaceEdit`）只认受信连接；配对来的网页 `forbidden`。
- `fs/write` 回 `path`、`size`、`modifiedMs`；先写同目录临时文件再换上，照原文件权限。
- `baseModifiedMs` 是打开时的修改时间：对不上（期间被 agent 改过）回 `conflict`，不写。
- 不带 `baseModifiedMs` 就是强制覆盖；GUI 保存已有文件总是带上。
- 内容三选一（能力 `workspaceEditBytes`）：`text`、`data`（base64 字节）、`uploadId`。
- 大文件先 `fs/upload` 分块（按顺序，`offset` 必填，一块 ≤ 4 MiB，一份 ≤ 512 MiB）暂存到 `$DOCK_HOME/uploads/`。
- 再 `fs/write { uploadId, size }` 提交：`size` 是总字节数，对不上（丢了块）就不写。
- `uploadId` 只收小写字母、数字、`-`、`_`（8–80 个）；暂存文件只给自己读写（0600）。
- 回「没有这份上传」（暂存过期被清了）：重新传一遍再提交。
- 暂存不在工作区里；提交成功就删，被 `conflict` 拦下时留着（覆盖保存不用重传）；一小时没提交的会清掉。
- `create: true` 只收 `text`；`fs/upload` 不算改动，提交那次才提醒 agent。
- 保存换的是文件本身：硬链接断开、属主和扩展属性不保留；只读文件回 `write_failed`。
- 修改时间在有的文件系统上只精确到秒：这是防手滑覆盖，不是锁。
- `create: true` 新建；已存在、出了工作区回 `invalid_params`，从不覆盖。
- `fs/rename` 目标已存在就拒；只改大小写可以；不能把文件夹移进它自己里面。
- `fs/trash` 没有回收站可用回 `write_failed`，不硬删；macOS 走 NSFileManager，不弹授权框。
- 写盘失败（权限、磁盘满、跨磁盘移动）回 `write_failed`。
- 改成功后记一条给这一页的 agent（spine 插件 `user-edits`），下一步采样前提醒一次。

### 选目录（能力 `directoryPicker`，`handlers/fs.rs`）

远程 GUI 新建会话时选远端的目录（本机 GUI 用系统对话框）。

| 方法 | 作用 |
|---|---|
| `fs/dirs { path?, hidden? }` | 列一层子目录：`path`、`parent`、`home`、`entries[{ name, path }]`、`truncated` |

- `path`：绝对路径，或 `~` / `~/…`（按主目录展开）；空着就是主目录。相对路径 `invalid_params`。
- 回包里的路径都是规范化后的绝对路径；`parent` 到根是 `null`。
- 只列目录（指向目录的符号链接也算），不照 `.gitignore`；默认不列点开头的，`hidden: true` 才列。
- 按名字排（不分大小写），最多 1000 项（先排序再截，`truncated: true` 时是前 1000 个）。
- 目录存在但读不了（没权限）回 `read_failed`；路径不对回 `invalid_params`。
- 不限在会话 cwd 里，所以 `trusted_only`：配对来的网页 `forbidden`。

### MCP Apps（能力 `mcpApps`，`handlers/mcp_app.rs`）

MCP 服务器给工具挂的 `ui://` 界面（见 `docs/tools/mcp.md`「MCP Apps」）。
桌面端把界面放进沙箱 iframe，界面经 postMessage 跟桌面端说话，桌面端再走下面这些方法。
全部只认受信连接（`mcp/` 前缀强制），配对来的网页 `forbidden`。

| 方法 | 作用 |
|---|---|
| `mcp/app/tools {}` | 带界面或只给界面用的工具：`tools[{ server, name, publicName, description, inputSchema, resourceUri, modelVisible, appVisible }]` |
| `mcp/app/resource { server, uri }` | 读界面资源：`{ uri, mimeType, html, csp, permissions, domain, prefersBorder }` |
| `mcp/app/read { server, uri }` | 界面读自己服务器的任意资源（视频、数据……），回规范的 `ReadResourceResult` |
| `mcp/app/call { threadId?, server, tool, arguments? }` | 界面发起的 `tools/call`，回规范的 `CallToolResult` |
| `mcp/app/result { threadId?, toolCallId }` | 模型那次调用的原始结果：`{ call: { server, tool, resourceUri, arguments, result } \| null }` |
| `mcp/app/context { threadId?, server, resourceUri, content?, structuredContent? }` | `ui/update-model-context`：按线程、按界面只留最新一份，下一步交给模型 |

- `resource` 只读 `ui://`（别的 `invalid_params`）；后四项来自资源内容的 `_meta.ui`，没有是 `null`。
- `read` 不限 `ui://`（宿主声明了 `serverResources`），整份回复上限 48 MB（`too_large`）：
  只防一帧太大占住连接；`blob` 是 base64，约合 36 MB 原始数据。
- `call` 只认 `visibility` 含 `app`、没在 `/mcps` 停用、不过权限门的工具，不进对话流。
- 交给界面的工具输入（`tool-input`）是那颗工具自己的参数：经 `use_tool` 调的要拆掉外层
  （dock-core `appToolArgs`）。
- 宿主要按界面实例定死 `server`，不能用 iframe 传来的。
- `call` / `context` 要线程开着（`not_open`）；`result` 关着的会话也能读（从名册找目录），
  还没落过盘的新会话回 `{ call: null }`（会话目录由 `handlers/thread.rs` 的 `session_dir` 统一解析）。
- MCP 服务那边出错一律 `mcp`，消息是服务给的原文。
- 不推通知：带界面的工具变了（服务器重连、`tools/list_changed`），客户端遇到不认识的
  `mcp_*` 工具时重拉 `mcp/app/tools`。

#### 界面自己的工具（能力 `mcpAppViewTools`）

规范里界面也能登记工具（`appCapabilities.tools`，宿主 `tools/list` / `tools/call` 调它）。
桌面端把它们报给 Dock，界面开着时这个线程的模型就能经 `use_tool` 调。

| 方法 / 推送 | 作用 |
|---|---|
| `mcp/app/view/expose { threadId?, viewId, server, resourceUri, tools }` | 报（替换）一个界面实例的工具：`tools[{ name, description?, inputSchema? }]`，回 `{ tools: [公开名] }`；`tools` 空 = 收回 |
| 推送 `mcp/app/view/call { viewId, callId, name, arguments }` | 模型调了 `viewId` 那个界面的工具，桌面端交给界面跑（`tools/call`）。**只推受信连接** |
| `mcp/app/view/result { callId, result?, error? }` | 送回结果：`result` 是规范的 `CallToolResult`，`error` 是一句原因；回 `{ delivered }` |

- 公开名 `app_<server>__<name>`（只留 `[A-Za-z0-9_-]`，≤ 64 字符）；登记成动态那类：不进采样工具表，
  经 `search_tool` / `use_tool` 调。几个界面报同一颗（同服务器、同原名）共用一份，最后一个收回才撤掉；
  换字符 / 截断后撞上别的工具的公开名，整份 `invalid_params`。
- 只有报它的那个线程（页身份 + 会话 id）调得到；同一线程几个界面都报了，最近报的那个接。
- `viewId` 由桌面端生成；推送是连接级的，各窗口只接自己的 `viewId`。
- 绑在报它的那条连接上（网关按连接定，不看参数）：连接断了它报的一并收回，在等的调用马上报错。
  重连后桌面端要重报。
- 界面 60 秒没回，这次调用按超时报给模型；`result` 晚到回 `delivered: false`。
- 模型怎么知道：这一页能用的界面工具变了，下一步一条 system-reminder（名字、说明、参数 schema）；
  界面交来的文字先转义 `</system-reminder>`。一个界面最多 32 颗，说明截到 2KB，schema 超 8KB 整份拒掉。

### 重试 / 自愈进展（`turn/status`）

采样在退避重试、轮换订阅账号、剥图、切备用模型时推 `turn/status { threadId, turnId, status }`：
`status` 是一句给人看的中文（如「上游限流（429），退避重试」），`null` 表示恢复了 / 这一轮结束了。
只推不记（`seq` 为 0），不进 `thread/history`；老客户端不认就忽略。来源是 `Sessions::set_retry_status`
（`session/retry` 事件），首个有效增量或回合结束时清空。

### 压缩进展（能力 `compactionProgress`）

压缩那几秒没有流式输出，客户端靠这几条知道它在干什么。

| 推送 / 字段 | 作用 |
|---|---|
| 推送 `context/compacted` | 压缩进展：开始、换阶段、摘要又写了一段（最多 250ms 一条）、结束 |
| 推送 `item/compaction { itemId, status }` | 压缩完成的标记，落在当时那一轮里，进 `thread/history` |
| `thread/environment/get` 的 `context.lastCompaction` | 正在进行或最近一次压缩，外形同 `context/compacted` |

- `context/compacted` 的字段：
  - `status`：`running` / `completed` / `failed` / `cancelled`；
  - `trigger`：`auto` / `manual`；
  - `phase`：`memory`（整理记忆）/ `summary`（生成摘要）/ `apply`（替换历史）；
  - `attempt` / `maxAttempts`、`retryReason?`（上一次为什么没成）；
  - `outputTokens`（这次尝试摘要已输出，估算）、`beforeTokens`、`afterTokens?`（压成了才有）；
  - `elapsedMs`、`error?`（失败原因）。
- 只推不记：`seq` 为 0、不进 `thread/history`；中途接入的客户端从 `lastCompaction` 补。
- 顺序：`item/compaction` 先到，带 `afterTokens` 的完成推送随后。
- 「已压缩上下文。」不再投影成 `item/message_delta`；自动压缩失败那条「自动压缩失败：…」也不投影
  （失败由 `context/compacted` 的 `failed` 说）。
  - 空闲时手动压缩没有一轮包着：开一轮、推标记、马上 `turn/completed`。
- 重开会话 / 回放历史只有 `item/compaction`，没有前后占用。

`thread/list { scope: "all" }` 的子代理计数（没有子代理就不带）：

- `subagentCount`：内存里的 + 只在盘上的（关着的会话只数目录）。
- `subagentsRunning`：正在跑的，只有开着的页才可能不为 0。

### 工具参数流式（能力 `toolInputStream`）

模型还在写工具调用的参数时，参数一段段推过来。
桌面端用它让 MCP App 面板边写边跟（`ui/notifications/tool-input-partial`）。

| 推送 | 作用 |
|---|---|
| `item/tool_input_delta { toolCallId, itemId, toolName, chunk, delta }` | 又流进来一段参数（原样的 JSON 片段） |

- 同一个 `toolCallId` 的 `delta` 按 `chunk`（从 0 起）拼起来，是参数 JSON 的一个前缀。
- 中途接入会漏段：`chunk` 不从 0 起、或者跳了，就别拼，等 `item/tool_started`。
- 只推不记：`seq` 为 0、不进 `thread/history`。
- 同一个调用最多 50ms 一段（中间到的拼进下一段）；最后攒下的不补推，看 `item/tool_started`。
- 随后的 `item/tool_started`（同一个 `toolCallId`）才算数；开始之后不再推。
- 推过的不一定会开始：`llm/stream` 可能改写调用，采样也可能中途失败。
  客户端在 `turn/completed` 时丢掉没开始的。
- `toolName` 是模型调的名字：经 `use_tool` 调的是 `use_tool`，里面那颗在参数的 `tool_name`。
- 子代理的页不推。
- 来源：spine 的 `session/tool-input`（`PageToolInput`），三种线路（chat completions /
  Responses / Anthropic）的参数增量都转成它。
- 拼接、补全残缺 JSON 见 `dock-core/src/toolInput.ts`。

### 工具输出流式（能力 `toolOutputStream`）

命令还在跑时，它的输出一段段推过来。桌面端 Spatial 的 1D 舞台用它让终端卡实时滚、测试一格格打勾。

| 推送 | 作用 |
|---|---|
| `item/tool_output_delta { toolCallId, itemId, toolName, chunk, delta, skipped }` | 又打印出来一段（原样的文字，含颜色码和 `\r`） |

- 现在只有前台的 `bash` 有；转到后台之后不再推（看 `job/output`）。
- 同一个 `toolCallId` 的 `delta` 按 `chunk`（从 0 起）接起来；stdout 和 stderr 按到达的先后混在一起。
- 最多 100ms 一段。两段之间打印得太多只留末尾 16KB，丢了多少字节在 `skipped`。
- 不会切断一个字：没收全的 UTF-8 字节留到下一段。
- 只推不记：`seq` 为 0、不进 `thread/history`；中途接入的从收到的那段看起。
- `item/tool_completed` 的 `output` 才算数，和推过的可能不一样（截断、加了说明）。
- 子代理的页不推。
- 来源：spine 的 `session/tool-output`（`PageToolOutput`）。拼接见 `dock-core/src/toolOutput.ts`。

### 子代理（能力 `subagents`）

模型用 `task` 派的子代理，挂在启动它的那一页：只有那一页的订阅者收到推送，
`subagent/*` 也只认那一页的 `threadId`。

落盘（父会话落盘时）：

- 子代理的对话写在 `<会话目录>/subagents/<agentId>/`：`chat_history.jsonl` + `subagent.json`（抬头）。
- `list` / `history` 内存里没有就读盘：线程关着、Dock 重启过、早就收掉的都看得到。
- 只在盘上的 `Agent` 多一个 `persisted: true`；盘上停在 `running` 的报 `cancelled`，停在 `idle` 的报 `completed`。
- `interrupt` / `stop` 只认内存里活着的。

接着聊（复活）：

- `subagent/send` 发给收掉的、或只在盘上的子代理：同一个 `agentId` 从它的对话接着起一轮，回 `revived: true`。
- 线程得开着（复活挂到那一页）；关着的先 `thread/open`。
- 原话就是这一轮的开头（不加 `[type] 描述` 和回报说明）；启动时刻、`toolCallId` 沿用原来的，列表里不多出一个。
- workflow 派的、角色已不在当前预设里的不能复活（报 `subagent_closed`，原因写在 message 里）。
- 用户开的一轮（发给闲着的、复活的）结束时，结果送进父信箱但**不叫醒**父级；父级下一轮自然读到。
- 老会话（这之前跑的）没有子代理目录，只剩父会话里的任务卡。

| 方法 / 推送 | 作用 |
|---|---|
| `subagent/list { threadId? }` | 这个线程启动的子代理 `{ agents: [Agent] }`，先启动的在前 |
| `subagent/history { threadId?, agentId }` | `{ agent, events }`：子代理自己的对话，和 `thread/history` 的 `events` 同形 |
| `subagent/send { threadId?, agentId, message }` | 用户对子代理说一句：在跑就在下一步读到，空闲就开下一轮；收掉的 / 只在盘上的同一个 id 复活（见下） |
| `subagent/interrupt { threadId?, agentId }` | 停下这一轮，子代理留着能接着聊；没在跑回 `interrupted: false` |
| `subagent/stop { threadId?, agentId }` | 收掉子代理；已经收掉的回 `stopped: false` |
| `subagent/approval/set { threadId?, agentId, mode }` | 单独设它的审批档位（见下），回 `{ approval }`；只认受信连接（`trusted_only`） |
| `subagent/promote { threadId, agentId }`（能力 `subagentPromote`） | 把这个线程派的一个停下的子代理转成独立会话（升格，docs/SUBAGENT-FORK.md 第 3 节），回 `{ thread }`（新会话摘要，`open: true`）。新会话带着子代理的对话、用这一页的预设；原来是角色的，历史后面叠加角色说明。来源保留子代理出生时的，另带 `from`（子代理 id）/ `promoted`（时刻）；子代理那边 `promotedTo` = 新会话 id、`owner` 清掉、收掉。在跑的、转过的回 `promote_failed`。用户在界面上点的，不再二次确认 |
| 推送 `subagent/updated { agent }` | 子代理出现了或状态变了 |
| 推送 `subagent/event { agentId, event }` | 子代理对话里的一条事件，`event` 同 `subagent/history` 的条目 |
| 推送 `item/agent_message { itemId, from, kind, text, interrupted?, durationMs? }` | 主会话信箱里子代理发来的一条（见下），进 `thread/history` |

- `item/agent_message`：主会话里子代理和主代理之间的对话。
  - `from` 是子代理的 `agentId`；收件人总是这个主会话。
  - `kind: "message"`：子代理用 `send_message` 发来的话，`text` 是正文。
  - `kind: "turn_end"`：子代理跑完一轮（`interrupted` 为真是被打断的）。
  - `turn_end` 的 `text` 是它这一轮的正文；这一轮已经发过话的为空串。
  - `durationMs`：那一轮的用时（只在 `turn_end` 上）。
  - 闲着时信箱续跑的那一轮由它开轮，没有 `item/user_message`。
  - 老网关不推它（这两种在主会话里不投）。

- `Agent` 的字段：
  - `agentId`、`toolCallId`（派它的那次 `task` 调用；workflow 派的是 `null`）；
  - `subagentType`、`role`（预设里的显示名，如「探索」）、`description`；
  - `status`：`running` / `idle`（这一轮做完，能接着聊）/ `completed`（收掉了）/
    `failed` / `cancelled`（最近一轮怎么收的尾）；
  - `startedAt`（毫秒）、`durationMs`（在跑时算到现在，停下就定住）、`toolCalls`；
  - `output`（最近一轮的回复，最多 4000 字）、`error?`（失败才有）；
  - `activity?`（在跑才有）：`{ kind: "tool", toolName, arguments }` / `{ kind: "replying" }` /
    `{ kind: "thinking" }`；
  - `model` / `effort`：它实际在用的模型与推理强度（workflow 的 `agent(model:)` 覆写优先，
    否则跟父会话）；拿不到时是 `null`；
  - `context?`（算出来了才有）：`{ used, window, compactAt }` —— 这个子代理自己那份上下文
    的占用、窗口和自动压缩门槛（`window × 85%`）。算法跟主会话同一套（上游 usage 锚点
    加锚点之后的本地估算），所以面板上的数就是它真正触发压缩的那个数；
  - `approval`：`inherit`（跟这一页的档位）/ `ask` / `smart` / `auto`，见下；
  - `readOnly`：它的角色在这一页预设里是不是只读（关着的线程一律 `false`）；
  - `lineage`：来源（同「分叉会话」里的形状；`context: "empty"`、`agent` 是角色名、`by` 是
    `model` / `workflow`、`task` 是派它的工具调用 id 或工作流 run id），老网关 / 老落盘没有是 `null`；
  - `owner`：归谁管，派它的会话 id；
  - `merges`：回流，`[{ session, events, time, kind: "result" }]`——每次它的结果交回父会话
    （前台等到的结果、后台的回合结束通知送达）记一条，`events` 是并在父会话第几条显示事件处；
  - `promotedTo`：升格成了哪个独立会话（之后 `owner` 是 `null`）。
- 子代理的事件：
  - 第一条 `item/user_message` 是父级派的任务（原文，含 `[type] 描述` 开头和回报说明）；
  - 父级在它跑的时候发来的话是 `item/user_message { origin: "parent" }`；
  - 停下时收一次 `turn/completed`（failed 带 `error`）。
- 两种推送都只推不记：`seq` 为 0，不进父线程的 `thread/history`。
- 收掉的子代理（`completed`）网关不再留它的实时投影，`subagent/history` 改按它的会话回放：
  - 序号从头重排，和收掉前的推送对不上；客户端对停下的子代理以历史为准。
- 页关掉时它派出的子代理的投影一起丢掉。
  - `subagent/event` 里的 `event.seq` 是子代理自己的序号，接着 `subagent/history` 往下数。
- 找不到、或不是这个线程启动的子代理回 `not_found`；收掉的子代理 `send` 回 `subagent_closed`。
- 子代理和派它的页共用这一页的权限队列与「始终允许」：
  - 子代理发的 `permission/requested` 带 `agentId`（它的 id），主会话发的是 `null`；
  - `permission/resolve { always: true }` 记在这一页上，之后这页和它的子代理调同一颗工具都不再问。
- 每个子代理可以单独设审批档位（`subagent/approval/set`）：
  - `mode`：`inherit`（默认，跟 `thread/approval/set` 设的那一页走）/ `ask`（请求批准）/ `smart`（智能授权）/ `auto`（自动批准）；
  - 单独设的盖过这一页的：页是自动批准、它设成 `ask` 照样问，反过来也一样；
  - 落在自动批准上（单独设的或跟页的）的只读子代理，碰到会改东西的命令直接拒、不弹（只读的保证还在）；
  - 切到自动批准时，它已经排着的请求一并处理掉（普通的放行、只读的拒绝）；
  - 只在内存里：同一页里同 id 接着聊还认，Dock 重启后回到 `inherit`；只在盘上的子代理也能设（线程得开着）；
  - 设成 `auto` 是在放宽权限门，所以只认受信连接，配对来的网页回 `forbidden`。

### 后台任务（能力 `jobs`，`handlers/job.rs`）

一个线程的后台任务：后台 bash、转入后台的命令、`monitor`，含它派的子代理起的。
只认那一页（`threadId`），别的线程拿着任务 id 也查不到、停不了。只在 Dock 内存里。
任务跟着会话走（线程就是会话）：
- 主会话起的任务只列给显示着它那段会话的线程；页换了会话就不再列，恢复回来又列。
- 跟着旧会话脱离的子代理起的任务不列，并且已经被停掉。

| 方法 / 推送 | 作用 |
|---|---|
| `job/list { threadId? }` | `{ jobs: [Job] }`，先起的在前（在跑的和这次 Dock 里已经结束的） |
| `job/output { threadId?, jobId, maxBytes? }` | `{ output, truncated, totalBytes, job }`：输出（落盘文件的结尾，默认 256KB） |
| `job/kill { threadId?, jobId }` | 停下在跑的任务；已经结束的回 `stopped: false` |
| 推送 `job/updated { job }` | 任务起了、转入后台了或者结束了（只推不记） |

- `Job` 的字段：
  - `jobId`、`command`、`description`（调用时写的说明，没有是 `null`）；
  - `kind`：`bash` / `monitor`；
  - `status`：`running` / `completed` / `failed` / `killed` / `expired`（monitor 到时）；
  - `exitCode`（自己退出时才有）、`startedAt`、`endedAt`（毫秒）；
  - `lastLine`：输出的最后一行；推送只在起止时来，要跟进度就重拉 `job/list`；
  - `agentId`：子代理起的是它的 id，主会话自己起的是 `null`。
- 还挡着这一轮的前台命令不列（它们在工具卡上）；转入后台那一刻推一条。

### 工作流（能力 `workflows`）

模型用 `workflow` 起的 run，挂在起它的那一页：只有那一页的订阅者收到推送。
`workflow/list`、`workflow/stop`、`workflow/outline` 只认那一页的 `threadId`。
`workflow/catalog`、`rhai/outline` 不看会话；`workflow/catalog` 带整段脚本，只认受信连接。
run 只在 Dock 内存里（不落盘），Dock 重启后 `workflow/list` 是空的。它派的子代理照常走「子代理」一节（`toolCallId` 为 `null`）。

| 方法 / 推送 | 作用 |
|---|---|
| `workflow/catalog { cwd? }` | 能启动的脚本 `{ workflows: [{ name, description, whenToUse, source, path, script }] }`。不需要开会话；`cwd` 是绝对路径时带上该项目的 `.dock/workflows` |
| `rhai/outline { script }` | 用 Rhai 语法树抽出 `{ meta, nodes, tools }`，不执行，见下。编译失败回 `invalid_params` |
| `workflow/outline { threadId?, runId }` | 这条 run 启动时那份脚本的 `{ meta, nodes, tools }`（内联脚本、重名 run 也行） |
| `workflow/list { threadId? }` | 这个线程起的 run `{ runs: [Run] }`，先起的在前 |
| `workflow/stop { threadId?, runId }` | 停下在跑的 run（连同它派的子代理）；已结束的回 `stopped: false` |
| 推送 `workflow/updated { run }` | run 出现了或变了（阶段、子代理行、日志、收尾）；只推不记，`seq` 为 0 |

- `rhai/outline` 的结果：
  - `meta`：脚本顶层 `let meta = #{ … }` 的 `name` / `title` / `description` / `whenToUse` / `examples` / `phases`，没有是 `null`；
  - `nodes`：agent 流程，不是语法树原样。只留 `phase` / `agent` / `parallel` / `gate`（`pause`、`await_user`）/
    `finish`（`complete`）/ `stop`（顶层 `return`、`throw`、`exit`）/ `file`（scratch 读写）；
  - 含这些步骤的 `branch` / `switch` / `loop` / `try` / `group` 才留，`log` 只在留下的块里当旁注；
  - `parallel` 的 `agents` 按变量连回任务表：`push` / `append` / `+=`、返回任务表的脚本函数、`.map(|x| #{ … })`；
  - `over`：任务是在哪几层循环里加进表的（外层在前，只算任务表声明之后进的循环）；`overNotes` 和它一一对应，是那层循环的说明；
  - `note`：脚本里 `// @flow` 写的说明（`branch` / `switch` / `loop` / `try` / `finish` / `gate` / `stop` 才有），没写是 `null`；
  - `agent` / `agents[]` 带 `label`、`mode`、`model`、`effort`、`phase`、`role`（`agent_type`）、`prompt`、`schema`（`output_schema` 的字段，各带 `title`）、
    `title`（在做什么，可能带占位）、`output`（`output_schema` 顶层的 `title`）；
  - 选项是变量时后补的键（`opts.model = …`）也算；
  - `switch` 的每一支带取值（`"bug"`）：语法树里只剩哈希，从原文那一支的 `=>` 左边读；
  - 提示词和 label 是拼出来的：字面量照抄，运行时的值写成 `{表达式}`；每个节点带源码 `line`；
  - 优化关掉；深度和大小上限同跑工作流、跑插件的引擎里更宽的那一档；`import` 当空模块，不读盘；
  - `tools`：插件 `host.register_tool` 的登记。
- `Run` 的字段：
  - `runId`、`toolCallId`（起它的那次 `workflow` 调用）、`name`（显示名）、`title`（脚本 `meta.title`，没写是 `null`）、`builtin`；
  - `description`：这次要做什么（`args.objective` / `args.query`，没有就是脚本描述）；
  - `revision`：每变一次加一，不会倒退；拉列表和推送交错到达时，客户端丢掉比手上旧的；
  - `status`：`running` / `completed` / `failed` / `cancelled` / `paused`；
  - `phases: [{ title, detail }]`（脚本声明的）、`currentPhase`；
  - `phaseRuns: [{ title, note, durationMs }]`：走过的每一步，按第一次进去的先后；`note` 是这一步里最后一条 `log()`，
    `durationMs` 正在走的算到那次推送，再进一次接着加；
  - `startedAt`（毫秒）、`durationMs`（在跑时算到那次推送，结束就定住）、`agentBudget`、`agentsUsed`；
  - `agents: [{ agentId, label, title, phase, status, durationMs, tokensUsed, latestReport, outcome }]`，按脚本派它们的先后；
    `status` 同子代理行的 `running` / `completed` / `failed` / `cancelled`，`latestReport` 截到 2000 字（失败时是原因），
    `title` 是它在做什么，`outcome` 是交回了什么（「6 条论据」），没有是 `null`；
  - `logs`：脚本 `log()` 最近 8 条（每条截到 500 字）；
  - `result?`（完成才有）/ `error?`（失败、暂停才有），截到 8000 字；
  - `resultView?: { status, path, summary, report }`：结果里认得的几个键，各自可为 `null`；一个都没有就不带；
  - `resultData?`：脚本 `complete(#{ …, data })` 的 `data`，给界面的结构化结果（code-review 的批注见 `docs/tools/workflow.md`），不进 `result`；序列化超过 512KB 不带，改标 `resultDataOmitted: true`。
- 找不到、或不是这个线程起的 run 回 `not_found`。

### 每轮改动（能力 `turnChanges`，`handlers/turn_changes.rs`）

agent 一轮里改了哪些文件，不管用的是编辑工具、命令、插件工具还是后台任务（Dock 的 `TurnChanges`，见 `docs/tools/workspace.md`「每轮改动」）。
轮次用投影里的 `turnId`（和 `item/user_message` 的同一个）；落盘在会话目录，重开会话还在。

| 方法 / 推送 | 作用 |
|---|---|
| `turn/changes/list { threadId }` | 有改动的轮次 `{ turns: [Changes] }`，先发生的在前 |
| `turn/changes/diff { threadId, turnId }` | 这一轮的统一 diff `{ diff }`（路径相对会话目录） |
| `turn/changes/revert { threadId, turnId }` | 只认受信连接。撤销这一轮：`{ restored, conflicts: [{ path, reason }], changes }` |
| 推送 `turn/changes/updated { turnId, changes }` | 这一轮又改了 / 撤销了；只推不记，`seq` 为 0 |
| `turn/cards/list { threadId }` | 插件挂在各轮回答下面的卡片 `{ turns: [{ turnId, cards }] }`（见 `docs/PLUGIN-VIEWS.md`「回答下面的卡片」） |
| `turn/cards/action { threadId, cardId, action }` | 只认受信连接。点卡片上的按钮：在那一页上跑插件的回调，`{ toast }` |
| 推送 `turn/cards/updated { turnId, cards }` | 这一轮的卡片变了（发了、改了、摘了、插件停了）；整轮换掉，只推不记 |

- `Changes`：`turnId`、`files`、`added`、`removed`、`reverted`、`git`、`omitted`。
- `files: [{ path, absPath, status, added, removed, skipped?, renamedFrom?, unsure?, calls }]`：
  - `status`：`added` / `modified` / `deleted`；`skipped`：没存原文的原因（超过 1MB、不是文本），行数不算、撤销不了；
  - `renamedFrom`：改了名 / 挪了地方，原来的路径；行数是和原来那个文件比的；
  - `unsure`：说不准是不是这一轮改的（别的会话那时也在这里跑着命令），撤销不动它；
  - `calls: [{ itemId, toolName, via, agentId?, added, removed }]`：哪几次调用改的。
    `itemId` 和 `item/tool_call` 的是同一个（子代理的在它自己的对话里）；`via`：`edit` / `command` / `background`；
  - 改了又改回原样的文件不列。
- `git: [{ itemId, op, files, dir? }]`：整批进出的文件，只数个数。
  - `op`：`checkout` / `pull` / `merge` / `rebase` / `reset` / `clone` / `worktree` / `add`（现成的仓库挪了进来）/ `remove`（整个仓库删了）；
  - `dir`：哪个仓库，省略 = 会话所在的那个。
- `omitted`：改得太多、没记下来的文件数。
- `files` 和 `git` 都空就是这一轮没有要看的改动。
- 撤销只动「现在还是这一轮改完样子」的文件；之后又被改过的（用户、后面的轮次）、中间夹着别人改动的、`unsure` 的列进 `conflicts`。
  恢复了的文件下一步提醒 agent（同文件面板里的用户改动）。撤过的再撤回 `revert_failed`。
- 子代理改的算进派它那一页当时这一轮。撤回（`thread/rewind`）切掉的轮次作废。
- 关着的会话先开页再做；没有这一轮回 `not_found`。

### 推理强度

`thread/environment/get` 的 `reasoning`：`effort`（现在这一档；空 = 不发，由上游定）、`options`（能选的档位，跟着模型走）、
`default`（模型自己的默认档，空 = 没配）、`supported`、`canChange`。

`thread/reasoning/set { threadId?, effort }` → 新的环境，切完写回 `meta.json`：

- `none` 关掉推理；空字符串回到模型自己的默认（同时把推理打开）；模型没有的档位回 `invalid_params`。
- 老 Dock 没有 `default`，也不收空字符串：没有这个字段就别给「默认」。

### 预热连接（能力 `modelPrewarm`）

`thread/model/prewarm { threadId? }` → `{}`：用户开始打字时调，Dock 在后台把到模型服务的连接建好，发送时不用再等握手。

- 只建连接（一次不带凭证的 `HEAD`），不发输入的内容；一分钟内重复调不会再连，本机模型跳过。
- 关着的会话不会为它打开，回 `thread_not_open`；客户端忽略错误即可。

### 上下文明细（能力 `contextBreakdown`，`handlers/context.rs`）

`thread/context/get { threadId? }`：下一次请求的上下文窗口按类别拆开，和 TUI `/context` 同一份数。

- 顶层：`usedTokens`、`maxContextTokens`、`usagePercent`、`compactionTriggerPercent` / `compactionTriggerTokens`、
  `turnCount`、`toolCallCount`、`compactionCount`、`model`。
- `usage`：这个会话到现在的用量（所有轮次加起来，和窗口占用是两回事）：`modelCalls`、`inputTokens`（含命中缓存的）、`cachedReadTokens`、`outputTokens`、`reasoningTokens` 等。
- `slices`：互不重叠，加起来是整个窗口（已用 + 空闲）。
  - `usedTokens` 有上游真账时，分项（系统提示 / 工具定义 / 消息 / 子项 / 明细行）是本地估算缩到它里面的：
    估算之和超过已用就按同一比例缩，不足的差额在 `overhead`。分项之间的比例仍是估算。
  - `id`：`system` / `tools` / `messages` / `overhead`（推理、图片、上游真账与估算之差；为 0 时不给）/ `free`；
  - `group`：`prefix`（每轮原样重发）/ `session`（随对话增长）/ `free`；
  - `label`、`tokens`、`note?`；
  - `includes[{ label, tokens, note }]`：已算在这一片里的子项（技能 / 工作流目录、规约 / 记忆都在消息里）；
  - `detail[{ heading, rows[{ label, tokens?, note? }] }]`：明细，每组最多 40 行，其余并成「其余 N 项」。
- `onDemand[{ id, label, note, detail }]`：MCP / 本地按需工具，不进窗口（`id` 为 `mcp` / `deferred`）。
- 关着的会话先开页再算。

目标（`thread/environment/get` 的 `goal`）：

- `status` 多了 `completed`：模型报了 `update_goal(completed)`，标题和最后一条进展留着，`start` / `clear` 后复位。
- `elapsedMs`：目标实际在跑的时长，暂停的时段不算；`active` 时客户端自己往上走表。
- `requests`：这个目标用掉的请求数（本页每次采样记一次，子代理的不算）。
- `budget`：用户用 `/goal budget` 设的上限，`{ requests }` 或 `{ ms }`；不限为 `null`。
  到了预算、或模型空转（连续几次续跑都没动手）时目标自动转 `paused`，原因在 `progressSummary`。

### harness 上下文（系统提示 / 注入块）

每轮采样前组装的系统提示，和模型上下文里那些 `<system-reminder>` 注入块（工程规约副本、
长期记忆索引、MCP 已连接提示、todo 提醒…），本来只在模型看得到的那一侧
（`LogEvent::Prompt` / `LogEvent::SystemReminder`）。它们不是对话，所以 dock.1 的对话流里
一直不投；这里给它们一条只读的旁路，方便核对「这一轮模型被喂了什么」。

| 事件 | 载荷 | 作用 |
|---|---|---|
| `item/system_prompt { text, chars, tokens?, truncated? }` | 这一轮组装好的系统提示 | 进 `thread/history` 与实时推送 |
| `item/system_reminder { text, chars, tokens?, placement?, truncated? }` | 一条注入块 | 同上 |

- **不是聊天消息**：客户端自己决定怎么渲染。
  - 轨迹面板画成「系统提示 / 注入」两类记录。
  - GUI 把注入块收在每轮折叠的过程里，一行一条，点开看全文。
- 系统提示前缀字节稳定：内容没变就不重复投（历史里只留一份，变了才多一条）。
- 正文最长 20000 字符，超出截断、`truncated` 置真，`chars` 给原长度。
- `tokens`（可选，新增）：按原文全文估的 token 数，和 `context/usage`（左侧上下文面板）同一个
  估算（ASCII 每 4 字符 1 个、其余字符各 1 个，见 `dock_spine::estimate_text_tokens`），
  不按截断后的正文算。老网关不带，客户端退回 `chars`。
- `placement`（可选，新增，只在 `item/system_reminder` 上）：`"preamble"` = 这块在模型历史里排在
  本轮首条用户消息**之前**（还没发过请求时插进去的规约、记忆、目录、名册，见
  `Sessions::insert_preamble`）；`"tail"` = 追加在尾部。实时推送里它到得比 `item/user_message`
  晚，客户端要按模型顺序排就把同一轮的 `preamble` 块放到「用户消息」之前（相互保持顺序）；
  回放里它带的就是即将开的那一轮的 `turnId`；还没有用户消息时就到的前导块（实时也一样）同样标
  `preamble`、记在即将开的那一轮上，刷新前后不变。同一轮的 `item/system_prompt` 只有第一次模型
  输出之前到的那份是开轮用的，中途变了才推的那份留在原位。没有这个字段的（老网关）按到达顺序、当尾部。
- 已经各有投影的不重复投：插话提示（`turn/completed` 的 `steered`）、侧边笔记
  （`item/side_note`）、子代理发给主会话的话与回合结束通知（`item/agent_message`）。
- 与 `thread/context/get` 分工：那处给窗口的**分片统计**（规约 / 记忆只作 `includes`
  列出），这里给**正文**。
- **只投主会话**：子代理会话的注入块本来就不投（那一支只取父级发来的消息），系统提示也不投，
  两边对称，也免得每轮经 `subagent/event` 推一份长正文。
- **注入块不去重**：同一条注入块（比如用户 addon、todo 提醒）每轮都会再投一条，因为它确实
  每轮都进了模型上下文；长会话的 `thread/history` 会随之变大。系统提示是稳定前缀，才按内容去重。
- **能看到的数据变多了**：注入块里有长期记忆索引、工程规约副本，系统提示里也可能带用户自定义
  内容。以前这些只在模型那一侧；现在凡是能读这个会话的 dock.1 连接（`thread/history`、实时推送，
  包括 `dock serve --remote` 配对的设备令牌客户端）都能读到正文。鉴权模型没变（回环 + ticket /
  设备令牌），但给远程设备配对前要知道这一点。

### 定时任务（能力 `schedules`，`handlers/schedule.rs`）

任务落盘在 `$DOCK_HOME/schedules.json`，属于某个会话，跨重启继续跑。到点由 `dock-cli` 的
`cron_driver` 送进那个会话（会话关着就 `Tabs::open_session` 后台开页），或者在那个会话的项目里
新开一个会话（`target: "newSession"`，`Tabs::open_new_session`）；两种开页网关都监听
`tabs/page-opened` 把这页纳入投影（回放历史、装项目插件），同 `thread/open`。驱动自己开出来的页
（新开的会话、为送提问重新打开的会话）闲置 10 分钟就关掉（不是终端正看着的页、没有在跑 / 在等你 /
旁问页 / 子代理 / 目标），会话留在盘上；关页时网关推 `thread/closed`。

触发方式六选一：固定间隔、cron（5 段，本机时区）、只跑一次、条件命令、文件变化、只手动。

- `schedule/list {}` → `{ tasks[] }`：全部会话的任务。每项：
  - `id` / `prompt`；
  - `schedule`：`{ kind: "every", everySecs }` / `{ kind: "cron", cron }` / `{ kind: "at", atMs }` /
    `{ kind: "watch", command, everySecs, when, pattern }`（`when`：`changed` / `succeeds` / `fails` / `matches`）/
    `{ kind: "files", paths, debounceSecs }` / `{ kind: "manual" }`；
  - `scheduleLabel`：中文说明（「每 30 分钟」「工作日 09:00」「命令 · 每 5 分钟查一次，失败时触发」）；
    `intervalLabel`：给模型的英文说明；`everySecs`：固定间隔才有，其余 `null`（老字段，留着兼容）；
  - `threadId`（会话 id，老任务为 `null`）/ `threadTitle` / `cwd`；
  - `createdAtMs` / `nextAtMs`（下一次到点，条件命令是下一次检查；文件变化、手动、跑完了的为 `null`）/
    `expiresAtMs`（`null` = 不过期）/ `lastFiredAtMs`；
  - `runs`（自动触发次数，手动不算）/ `maxRuns`（`null` = 不限）/ `catchUp`（错过了补一次）/ `finished`；
  - `target`（`session` / `newSession`）/ `preset`（新开会话用的预设）/ `paused` / `pending`（有一次等着马上跑）；
  - `approval`：每一轮要过权限门的调用怎么批，`ask` / `smart`（默认）/ `auto`；`approvalTimeoutSecs`：
    这一轮的权限请求等多久没人点就按拒绝处理（默认 900，`0` = 一直等），见「智能授权」；
  - `history[]`：最近 20 次运行，新的在前：`{ atMs, reason, outcome, threadId, lateMs, error, approvalTimeouts }`，
    `approvalTimeouts`：这一轮里有几次权限请求等超时了；
    `reason`：`schedule` / `catchUp` / `immediate` / `manual` / `watch` / `files`；
    `outcome`：`sent` / `coalesced`（上一次还在排队 / 还在跑，这次跳过）/ `failed`；`threadId` 是送进的会话；
  - `watch`：条件命令上一次检查 `{ checkedAtMs, exit, matched, error }`，别的种类为 `null`；
  - `lastError`：上次没送到的原因（开不了页之类）或文件监听挂不上的原因，下次送到就清掉；跑完了的任务带着它就留在表上；
  - `heldHere`：这个进程持有它；`holderLive`：有活着的 Dock 持有它（`false` = 现在没有 Dock 会去跑它）。
- `schedule/create { threadId, prompt, <触发方式>, fireImmediately?, expiresAtMs?, maxRuns?, catchUp?, target?, preset?, paused?, approval?, approvalTimeoutSecs? }` → `{ task }`。
  - 触发方式只给一个：`interval`（同 `/loop`：`5m` / `2h` / `1d`）或 `everySecs`（最小 60）、
    `cron`（`0 9 * * 1-5`）、`atMs`（毫秒时间戳）或 `at`（`30m` / `2026-11-23 09:00`，本机时区）、
    `watch: { command, everySecs?（默认 300，最小 60）, when?（默认 changed）, pattern? }`、
    `files: { paths, debounceSecs?（默认 10） }`（目录递归听，`/`、家目录这类太宽的根报错）、`manual: true`。
    给两个、表达式 / 正则不对、时间已过、路径为空或范围太大都回 `invalid_params`。
  - `expiresAtMs` 省略 = 默认（比一天还勤的 7 天后过期，其余不过期），`null` = 不过期。
  - `catchUp` 省略 = 按种类（cron / 一次性补，其余不补）。`fireImmediately` 额外马上跑一次，不占次数。
  - `target: "newSession"` 且没给 `preset`：照这个会话现在的预设开。
  - `threadId` 开着的页（含 `live`）取它正在写的会话；关着的按会话列表找。还没落盘的回 `invalid_params`。
  - 这里是用户自己建的，不过权限门；模型的 `scheduler_create` 带 `watch` 时另有权限键 `scheduler_create:watch`，
    监听项目外的文件时另有 `scheduler_create:files`。
  - `approval: "auto"`（始终允许）只认受信连接，配对来的网页回 `forbidden`：它落盘、跨重启，
    之后每一轮都在没人看着时放宽权限门。模型的 `scheduler_create` 只能选 `smart` / `ask`。
- `schedule/update { id, <触发方式>?, prompt?, expiresAtMs?, maxRuns?, catchUp?, target?, preset?, paused?, approval?, approvalTimeoutSecs? }` → `{ task }`：
  固定间隔改间隔保持相位；换种类从现在起重排；不续期（只有给了 `expiresAtMs` 才动）。`maxRuns: null` = 不限，
  `preset: null` = 不指定，`approvalTimeoutSecs: null` = 回到默认。`paused: false` 继续时跳过暂停期间的时刻。
- `schedule/run { id, input? }` → `{ ok }`：马上跑一次，不占次数、不动排期；暂停、跑完的任务也能跑。持有它的 Dock
  （可能是别的进程）一秒内送出。`input` 附在这次的提问上给模型看。没有这个 id 回 `not_found`。
- `schedule/delete { id }` → `{ deleted }`；没有这个 id 回 `not_found`，`schedules.json` 读写失败（如文件写坏了、
  是更新版本的 Dock 写的）回 `store_failed`，不混成 `not_found`。
- 推送 `schedule/changed {}`：**连接级**，初始化过就收到，不用订阅线程。任何一处改了（含模型的
  `scheduler_*`、`dock schedule`、别的 Dock 进程、到点触发、检查结果）最多 1 秒后到；收到后重拉 `schedule/list`。

### 智能授权（能力 `smartApproval`）

审批三档：`ask`（每次问）/ `smart`（智能授权）/ `auto`（都不问）。`thread/approval/set { mode }` 收三档，
`thread/environment/get` 的 `approval.options` 是 `["ask", "smart", "auto"]`。

- `smart` 下要过权限门的调用：
  - 只读命令、项目目录里的编辑直接放行；
  - 硬清单一定问人（判断模型推翻不了）：sudo、rm -rf、碰 `~/.ssh` / `.env`、写项目目录外、改 `.git` / `.dock`、
    git push --force、把文件传出去、桌面操作、加载插件、建条件命令 / 监听项目外文件的定时任务；
  - 其余交给判断模型（`[approval] model`，没配用这一页的模型）。它只看工具、参数、目录和用户最近一条消息，
    不看工具输出；说安全才放行，说有风险或没判成就问人，`permission/requested` 的 `summary` 末尾写明为什么问。
- 推送 `item/tool_approval { toolCallId, itemId, by, reason }`：替用户做了决定时挂到那次工具调用上，
  `by`：`judge`（判断模型放行，`reason` 是它的理由）/ `timeout`（无人值守时等审批超时）。规则放行的不推。
  跟着会话落盘（`notice` 行，`kind: "approval"`），`thread/history` 回放同样有。
- 定时任务那一轮按任务自己的 `approval` 批（不看这一页的档位），权限请求等 `approvalTimeoutSecs` 没人点
  就按拒绝处理：审批框撤掉（`permission/resolved` 报 `deny`），工具结果以「权限被拒绝」开头、告诉模型用户不在，
  这一轮照常收尾；运行记录的 `approvalTimeouts` 加一。人在那一页发了别的消息（含插话），这一页回到自己的档位。
  这一页点过的「始终允许」在这一轮里照算，硬清单除外（还是要人点头，等不到就超时拒绝）。

### 记忆图谱（能力 `memoryGraph`，`handlers/memory.rs`）

记忆笔记（`$DOCK_HOME/memory/` 下的 Markdown）投成一张图，并在界面里管理。
引擎在 `dock-memory`；链接语法见 `docs/tools/memory.md`。

**全部只认受信连接**：记忆是跨项目的私人内容。
`memory/` 前缀和设置页命名空间一样，只能登记成 `trusted_only`。
记忆功能关着也能看、能改；回包的 `enabled` / `forcedOff` 给界面画提示。

笔记 id 是 `<scope>/<相对路径>`：`global/topics/prefs.md`、
`workspace-dock-b4be1135/observations/_inbox/flush-….md`。
`scope` 是记忆目录下那一层的目录名。改名 / 挪位置后 id 会变。

- `memory/graph { cwd? | threadId?, scopes?, similar? }` → 整张图。只读，不建目录。
  - `scopes`：`"current"`（默认：全局 + `cwd` / `threadId` 那个项目）、`"all"`、或 scope id 数组。
  - `cwd` 是绝对路径，只用来算工作区 slug，不要求有会话。
  - 回包：`enabled` / `forcedOff` / `home` / `currentScope` / `similarSkipped`，以及：
  - `scopes[]`：`id` / `kind`（`global` | `workspace`）/ `label` / `current` / `selected` /
    `topics` / `observations`。磁盘上所有 scope 都列，没选进图的也在。
  - `notes[]`：`id` / `scope` / `kind`（`topic` | `observation`）/ `origin`
    （`flush` | `remember` | `authored`）/ `name` / `title` / `summary` / `path` / `bytes` /
    `modifiedMs` / `writable`，超长的带 `truncated`。不带正文。
  - 每篇还带 `meta`：frontmatter 里 Dock 认的字段，`dock_memory::record::parse_note` 解析好的，界面不再自己解析。
    `kind`（`fact` | `negative` | `claim`）/ `status`（`open` | `confirmed` | `refuted`）/ `anchor` /
    `description` / `supersedes[]` / `tags[]` / `sessions[]`（来源会话）/ `modified`。没有 frontmatter 时是默认值。
  - `edges[]`：`source` / `target` / `kind` / `score`。
    `link` 是正文里的 `[[…]]`，有方向；`similar` 是相似建议，没有方向。
  - `unresolved[]`：`{ source, target }`，指向不存在的笔记的链接。
  - `similar: false` 不算相似度。
- `memory/search { query, cwd? | threadId?, scopes?, limit? }` → `{ hits: [{ id, line, snippet }] }`。
  按空白切词，每个词都要在标题或正文里出现。直接扫正文，不走检索库。
- `memory/note/get { id, scopes? }` → `{ note, sources, links }`。
  - `note`：图上那些字段（含 `meta`）+ `text` + `hash`。
  - `sources[]`：`meta.sessions` 解析成会话（`dock_spine::find_session`）。
    会话还在：`{ ref, exists: true, sessionId, agentId, title }`，子代理的写法回它所在的会话、`agentId` 是子代理；
    不在了（删了、别的机器上记的）：`{ ref, exists: false }`。
  - `links.outgoing[]` / `links.backlinks[]`：`{ id, title, context, line }`，
    `context` 是链接所在的那一行。反链默认在所有项目里找。
  - `links.unresolved[]`：悬空链接的目标名。
  - `links.targets[]`：`{ target, id }`，正文里每种写法指向的笔记（悬空为 `null`）。
- `memory/note/save { id, text, baseHash? }` → `{ note }`。
  `baseHash` 对不上回 `conflict`（期间被改过）；不给就直接覆盖。
- `memory/note/create { scope, kind?, title, text? }` → `{ note }`。
  文件名取自标题（中文标题就是中文文件名），重名加 `-2`。scope 目录没有会先建好。
- `memory/note/rename { id, title?, name? }` → `{ note, oldId, relinked[] }`。
  `title` 换正文的一级标题，`name` 换文件名；指向它的链接跟着改写。
- `memory/note/move { id, scope?, kind? }` → `{ note, oldId, relinked[] }`。
  挪到别的 scope，或观察升为主题。谁指向谁保持不变。
- `memory/note/forget { id, hash }` → `{ archivedTo }`。
  归档 + 墓碑 + 清检索条目，同 `/memory` 里的遗忘。`hash` 对不上回 `conflict`。
- `memory/link { from, to }` → `{ note, changed }`：在 `from` 文末的「相关」一节加一条。
- `memory/unlink { from, to | target }` → `{ note, changed }`。
  `to` 是笔记 id；`target` 是悬空链接里写的名字。
- 推送 `memory/changed {}`：**连接级**，只推受信连接。
  有笔记变了就推（界面、agent、外部编辑器），250 毫秒内的合并成一次。
  第一次 `memory/graph` 之后才开始监听；重写 `MEMORY.md` 不算。
  监听在后台起，不拖这次 `memory/graph`（macOS 上要等 `fseventsd`，机器忙时好几秒）。
  起好了推一次：补上这次看图到监听生效之间的改动；起不来不推，下次看图再试。
  那时记忆目录还没建就每 2 秒看一次，建出来再开始监听，并推一次。

错误码：`invalid_params`、`not_found`、`read_only`（嵌套目录、旧版平铺的观察）、
`conflict`、`too_large`（超过 256 KiB）、`write_failed`。

### 插件面板（能力 `surfaces`，`handlers/surface.rs`）

插件（Rhai `host.register_slot`）登记的面板，不分端：正文是文本，动作是按钮。

- `surface/list {}` → `{ surfaces: [{ id, title, hud, web }] }`。
- `surface/get { id }` → `{ surface: { id, title, body, view, actions: [{ id, label }], web } }`：
  - `view`：插件给了视图树就是规范化的 dock.view.1（`docs/PLUGIN-VIEWS.md`），否则 `null`；
  - 有视图时 `body` 是视图的纯文本降级，不再跑插件的 `render()`；
  画正文要跑插件脚本、正文可能带本机信息，只给受信连接。
- `surface/action { id, action }` → `{ closed, surface }`：
  - 只认面板声明过的动作或视图里的按钮 / 列表行动作，否则 `invalid_params`；
  - 动作会跑插件脚本，只给受信连接（`forbidden`，同设置页）；
  - `closed` 为真表示插件要关面板；插件在动作里注销了面板时 `surface` 为 `null`。
- `surface/web { id }` → `{ html }`（能力 `surfaceWeb`）：`web: true` 的面板自带的 HTML。
  - GUI 放进沙箱 iframe（不同源、不许联网），只经窄桥读会话数据（`docs/PLUGIN-VIEWS.md` web 面板）；
  - 插件写的代码，只给受信连接；没有 web 界面的面板回 `unavailable`，没有这个面板回 `not_found`。
- 推送 `surface/changed { id }`：连接级。增删、被操作、插件 `host.slot_changed` 时到。

### 插件状态项（能力 `statusItems`，`handlers/status.rs`）

- `status/list { threadId? }` → `{ items: [{ id, text, tone, tooltip, surface }] }`：
  - 带 `threadId`：那个会话看到的（它自己的优先，没有用所有会话共用的）；`null`：只要共用的；
    不带：每项给最近写的那份（老客户端）；
  - 含 `hud: true` 的插槽（文字是正文第一行，`surface` 指向它）；
  - 插件回调出错时 Dock 自己挂一项：id `plugin-fault:<插件 id>`，拦截钩子是 `danger`，别的是 `warning`；
  - 文字是插件内容，只给受信连接；没挂状态项服务时回空表。
- 推送 `status/changed { id }`：连接级。状态项增删改、或插槽变了时到。

### 插件工具卡视图（能力 `toolViews`，`handlers/tool_view.rs`）

- `tool/views {}` → `{ tools: [name] }`：哪些工具有卡片视图。
- `tool/view { threadId?, itemId }` → `{ view }`：
  - 按需画：GUI 展开工具卡时才调，`itemId` 是工具调用 id；
  - 插件这次不给 / 没登记时 `view` 是 `null`；找不到那次调用回 `not_found`；
  - 会跑插件脚本，只给受信连接。
- 推送 `tool/views/changed { name }`：连接级。有工具的视图登记或卸下时到。

### 插件设置卡（能力 `pluginSettings`，`handlers/plugin_settings.rs`）

都在设置页命名空间，只认受信连接。

- `plugin/settings/list {}` → `{ plugins: [{ pluginId, title }] }`。
- `plugin/settings/get { pluginId }` → `{ pluginId, schema, values, secrets }`：
  - `values`：普通字段的当前值（没写过是 default）；
  - `secrets`：密钥字段设没设，永远不回原值。
- `plugin/settings/set { pluginId, values }`：
  - 成功 `{ ok: true, settings }`；
  - 字段不合法 `{ ok: false, errors: { key: 原因 } }`，整组不写；
  - 密钥字段：空串不改，`null` 删掉。
- 推送 `plugin/settings/changed { pluginId }`：连接级。

### Pull Request（能力 `pullRequests`，`handlers/vcs.rs`）

项目的 GitHub PR，只读，经本机 `gh` CLI。两个方法都在锁外另起任务跑（一次几秒，走网络），单次 gh 调用 20 秒超时。

慢的是建连接（每次 gh 新开一条 TLS，走代理时一两秒），所以：
- 列表只发一次 `gh api graphql`（我是谁 + 仓库名 + PR；`{owner}/{repo}` 由 gh 本地解析）。
- 列表按项目缓存 60 秒；判断「变没变」本身就要一次往返（GraphQL 没有 304），只能靠有效期。
- 详情按 PR 缓存：有比它新的列表时，列表里这个 PR 的 `updatedAt` 和检查汇总都没变就复用，变了就重拉；
  没有更新的列表时按 60 秒有效期。
- 同一项目 / 同一 PR 同时来的请求只跑一次 gh。gh 用不了的结果不缓存。
- 两个方法都收 `force: true` 绕过缓存；成功的结果带 `fetchedAtMs`（从 GitHub 拿的时刻）和 `cached`。

- 项目用 `threadId`（那个线程的 cwd）或 `cwd` 指定；`cwd` 必须是 Dock 认识的项目（开着的页或会话列表里的某个 cwd），否则 `invalid_params`。
- `vcs/pr/list { threadId | cwd }` → `{ available, repo, viewer, prs[] }`，开着的 PR 最多 50 条：
  - `number` / `title` / `url` / `author` / `isDraft` / `headRefName` / `baseRefName` / `updatedAt`；
  - `reviewDecision` / `mergeable`（空串回 `null`）；
  - `checks: { state, total, failed, pending }`，`state` 为 `success` / `failure` / `pending` / `none`；
  - `mine`（作者是我）/ `reviewRequested`（请我 review）。
- `vcs/pr/get { threadId | cwd, number }` → `{ available, pr }`：上面那些，加 `body` / `state` / `mergeStateStatus` /
  `additions` / `deletions` / `changedFiles` / `comments`（条数）/ `reviews[]`（每人最近一次）/ `checks[]`（`name` / `state` / `url`）。
- `vcs/pr/diff { threadId | cwd, number }` → `{ available, diff, truncated }`：`gh pr diff` 的统一 diff，超过 4MB 截断。
- `vcs/diff { threadId | cwd, command }`（只认受信连接）→ 同上：在项目目录里跑一条只读 diff 命令（code-review 结果里的
  `diff_command`）。只认 `git diff …` / `git show …` / `gh pr diff …`，按空白拆参数直接起进程（不经 shell），
  `--output` / `--ext-diff` / `--textconv` / `--web` / `-c` 之类回 `invalid_params`。本地改动是**现在**的工作区，审完又改过的话批注可能对不上行。
- `sandbox/status { threadId }`（能力 `sandboxTrace`；`sandbox/*` 四个都只认受信连接：命令全文、网址里的 query、请求包都是审计数据）→ 这一页沙箱的现状：`enabled`、`workspace`（`root` / `home` / `mode` / `branch`）、`cwd`、`auditing`、`records`、`intact`（哈希链和正文块）、`decrypt`、`egress`、`confine`、`network`、`backend`（`seatbelt` / `landlock`，本机用不了是 `null`）、`backendReason`（用不了的原因）、`limits`（这台机器上后端做不到的保证）、`runs`（这个会话记过几次，`records` / `intact` 算全部）、`rules`、`passthrough`。不给 `threadId` 是第 1 页（设置页只看后端和配置）。会验一遍日志，别每秒调。
- `sandbox/trace { threadId, limit? }` → `{ auditing, runs, records, graph: { nodes, edges }, totals, timeline }`（这个会话记过的每一次接起来，跨 Dock 重启；`auditing` = 现在开着接着记，关着也照样给之前的；`runs` = 几次运行，之前几次的 job id 带 `@<第几次>`）：行为链路图（节点 `kind` = `session` / `tool` / `program` / `source` / `host` / `others`，带次数、出错、流量）和最近 `limit`（默认 300、最多 2000）条时间线。没开沙箱时 `auditing: false`、其余是空的。
- `sandbox/http { threadId, limit? }` → `{ auditing, runs, records, requests }`（同样跨运行）：最近的出网（HTTP 历史），每行带 `id`、`method`、`host`、`path`、`status`、`bytes`、`ms`、`decrypted`、`note`。
  WebSocket 是握手那一行（`scheme` 为 `ws` / `wss`、101），多一个 `ws`：`{ open, sent, received, omitted, close, error, note, bytesUp, bytesDown, durationMs }`；
  之后的消息不单独成行，字节和耗时算进这一行。`open` 只在记它的那次运行还在写、还没记到关闭时为真。
- `sandbox/flow { threadId, id }`（`id` 是 `<审计目录名>/<文件>:<序号>`，目录只认这个会话自己的）→ 一次出网的请求包 / 响应包：`request` / `response` 各有 `line`（请求行 / 状态行）、`headers`、`contentType`、`body`（`text` 或 `base64`，按 `Content-Encoding` 解开了什么、记了多少、截没截）；没解密的连接两边都是 `null`，看 `note`。正文没遮凭据（头遮了）。
- `sandbox/set { threadId, enabled }` → 同 `sandbox/status`：开 / 关这个会话的沙箱（关着的会话按需开页）。
- `sandbox/export { threadId }` → `{ path }`：把正在记的审计导出成一份报告；沙箱没开回 `unavailable`。
  WebSocket 握手还带 `ws`：上面那些字段加上 `messages`（按时间排：`dir` 为 `up` / `down`、`at` 连上后的毫秒、`op`、`size`、`text` 或 `base64`、`truncated`、`compressed`、关闭帧的 `code` / `reason`）和 `lost`（内容块读不回来的条数）。不是 WebSocket 是 `null`。
- `vcs/worktree/diff { threadId | cwd }`（只认受信连接，能力 `worktreeDiff`）→ `{ available, diff, truncated, root, untrackedOmitted? }`：
  项目所在 git 仓库相对 HEAD 的全部改动（含暂存的；还没提交过就和空树比），加上未跟踪的新文件
  （按 `.gitignore`，最多 100 个，超过 1MB / 不是文本的只给文件头）。路径相对仓库根 `root`。
  不是 git 仓库回 `{ available: false, reason: "not_git" }`。
- **gh 用不了不是错误**：回 `{ available: false, reason, hint }`，客户端画空状态。
  - `gh_missing`：没找到 gh（提示 `brew install gh` + `gh auth login`）；
  - `gh_unauthenticated`：gh 没登录；
  - `not_git`：项目不是 git 仓库；`not_github`：没有指向 GitHub 的远端；
  - `gh_failed`：gh 自己出错或超时，`hint` 带它最后一行原话。
- 找 gh：`DOCK_GH`（给了就只认它）→ `PATH` → `/opt/homebrew/bin` / `/usr/local/bin` / `~/.local/bin`。
  从访达启动的桌面端拿到的 `PATH` 通常不含 Homebrew，所以后几处要自己看。

## 依赖注入

`mount` 声明依赖：`SESSIONS`、`SESSION_PORT`、`PERMISSIONS`、`ASK`、`MCP`、`TURN`、`SETTINGS`。这些是 named service，在 `apply` 时 live-lookup，**不要**在闭包里持有 `Arc`。

## 相关文档

- 协议消费者侧：`embed-sdk/README.md`
- 产品面约束：根 `AGENTS.md` 的 Boundaries / Safety
- 架构：`docs/ARCHITECTURE.md`
