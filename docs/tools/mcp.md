# MCP

> 属于 [TOOLS.md](../../TOOLS.md) 的一部分。改这一块只需要读本文件。

## `mcp-client`

- **ctx**：`"mcp"` + `"tools"`
- **模型工具**：`search_tool` `use_tool` `list_resources` `read_resource`

stdio + Streamable HTTP。先走 MCP `2026-07-28`（无 initialize / 无 session，`_meta` + `MCP-Protocol-Version`）；服务器仍是 initialize 时代则回退 `2025-11-25`。fail-open。MCP 工具 `inputSchema` 原样 `register_mcp`，公名 `mcp_{server}__{tool}`，与 `register_deferred` 的本地工具一起 **不进** sampler `specs_for_model`。模型只看见静态描述的 `search_tool` / `use_tool`（`code` / `cordis` / `warden` 允许名单含这两项，`minimal` 不含）以及常驻的 `list_resources` / `read_resource`，外加一条工具名 `<system-reminder>`（见下）。`search_tool` 用 **BM25**（`bm25` crate，`Language::English`，标识符按 `__` / `_` / `-` / camelCase 拆词进文档与查询）匹配组/本名/描述/入参名，只返回命中项（每项完整 `input_schema`），limit 默认 5、最大 255；`total_hidden_tools` 是目录总数。**分数不到头名一半的命中不发**（只沾上一个常见词的远房工具，例如搜 `job` 时描述里碰巧有 job 的桌面工具）；分数只用来排序，不进输出。输出是紧凑 JSON（结果留在历史里每轮重发，缩进是白花的 token）。零命中回退子串扫描，仍为零时 note 指出下一步（目录是英文，换 server / 能力名再搜）。**查询点名了已经在模型工具表里的工具**（常驻的 `bash`、`grep`……；`jobs__job` 这种照 MCP 公名猜的写法取 `__` 后那段）时，note 直接说「已经在你的工具表里，直接调」——按需目录本来就搜不到常驻工具，模型曾为找当时常驻的 `job` 连搜五次。查询**只有**常驻工具名（`job`、`jobs__job`）时只回这句、不附带命中；还有别的词（`job terminate`）照常搜，配套的按需工具（`kill_task`）可能正是它要的。精确点名一颗隐藏工具（`mcp_fs__read_file`）时以那颗为准，不出常驻提示。名单和采样器发出去的是同一份（`specs_for_model_on`），预设没给的工具不算。**不重复发 schema**：命中的工具如果 schema 已在本会话模型历史里（`Sessions::model_history()` 扫既往 `search_tool` 结果，压缩后自动失效），该行只剩 `tool_name` + `schema_in_context: true`（描述和 schema 上次都给过）；**精确工具名搜索永远回完整 schema**，是重复搜索的逃生舱。输出另有 15KB 预算（紧凑 JSON 的字节数，按命中行计，JSON 外壳不计）：schema 先花掉其中 3/5，之后的命中降级成 `schema_omitted: "budget"`（只剩名字和短描述，仍可直接 `use_tool`），预算耗尽才整条不发、并在 note 里说清丢了几条。保住 `limit` 255 的 parity，又不至于一次把整个目录灌进历史。`use_tool` 调度 MCP 或按需本地工具，输出 20KB 帽：超帽时全文落 `$DOCK_HOME/tool-output/<call_id>.txt`，内联只留开头约 2KB 预览，提示给路径和接着读的行号（写盘失败退回内联 20KB）。第一类工具误走 `use_tool` 会纠正。`/mcps` Space 立刻 `dispose` 注销或追加注册，不改系统提示；工具名清单由自带 Rhai 插件 `mcp`（`dynamic_runner/builtin/mcp/`）在每一步开头发，见下「工具清单」；Rust 只给视图 `host.view("mcp")`。`tools/list` 跟 `nextCursor`（最多 64 页）；`notifications/tools/list_changed` 50ms 合并后重列。advertise `elicitation.form` + `elicitation.url`；stdio 读循环 / HTTP POST SSE / GET SSE 收 `elicitation/create`，**服务器请求交给单独任务处理**（回复 stdio 直接写、HTTP 走 `reply_tx`）—— 内联 await 会让读侧一直等到用户填完整张表单，期间连本次 `tools/call` 的结果都读不到。两页可以同时打同一台服务器。HTTP 上 `elicitation/create` 出现在那次 `tools/call` 的 POST 响应里，提问归发出这次调用的页，各页弹各页的框。stdio 是一条共享流：只有一路在飞时归那一页，多路同时在飞时按发送顺序各领一道还没人领的题。单次 JSON-RPC 有兜底超时：默认 600s，`DOCK_MCP_CALL_TIMEOUT_SECS=<秒数>` 覆盖（`0` = 不限），超时/放弃时按规范发 `notifications/cancelled`。工具执行本身由 agent 循环与 `TurnControl` 赛跑，所以 `[stop]` 对 MCP 调用同样生效，不必等服务器回话。HTTP GET 长连接；initialize 时代 `Mcp-Session-Id` 的 POST 404 会重新握手再试一次。只认 session 的服务器（如 Yaklang / Yakit）不回规范的信号：没带 session 回 HTTP 400 + `-32602 Missing session ID`，过期回 `-32602 Invalid session ID`——握手时前者回退 initialize；带着 session 的请求遇到后者（`-32602` 且消息含 session）同 404，重新 initialize 再发一次，第二次还这样就原样交回错误（工具自己的参数错误里也可能有 session 字样）。session id / 协议版本用 `send_replace` 记：后台 GET 监听退出（服务器不给 GET 流）之后，重新握手拿到的新值照样生效。HTTP 服务器 `i` 浏览器 PKCE OAuth（DCR 或 `oauth.clientId`），token 在 `~/.dock/mcp_credentials.json`，启动不自动开浏览器

浏览器登录失败（包括开浏览器之前就失败）时：
- 状态留在「需要登录」，`detail` 是 `OAuth 登录失败：…`。
- 设置页仍给「登录」，不会掉成只会普通重连的「重试」。
- 注册端点回 401 / 403 时报错带状态码，并提示改配 `[mcp_servers.<名字>.oauth] client_id`。
  例：Figma 远程 MCP（`mcp.figma.com`）只给它目录里的客户端注册，对 Dock 回 `403 Forbidden`。
- 授权服务器、授权页、换令牌、动态注册的地址必须是 `https`，本机回环（`localhost` / `127.0.0.1` / `::1`）例外；
  不是就中止并写明哪个地址不对。刷新令牌用的是存着的地址，同样检查。

`use_tool` 的 `tool_input` 要是 JSON 对象（或装着 JSON 对象的字符串）：别的形状（坏 JSON 字符串、数组、数字）报错、不执行。以前坏 JSON 被悄悄换成 `{}` 发出去，目标工具拿着空参数照跑。

HTTP 服务器的连接会复用：空闲的留 30 秒、最多 4 条，连着调工具不用每次重新握手。等回答时连接断了：
- `tools/call` **不重发**（可能已经执行过），报错说明「不确定有没有执行」，由模型先查实际结果。
- 其余的（列表、读资源、通知、对提问的回复）换一条新连接重发一次。
- 长时间挂着的监听流（GET SSE、`subscriptions/listen`）每次都用新连接。

启动不等握手：
- `mcp-client` 挂载时只登记服务器，握手在后台**并发**跑，`dock serve` / TUI 马上就绪。
- 连上的工具随到随登记；没连完时 `/mcps` 显示「连接中…」，`search_tool` 报 `status: "partial"`。
- 连上、断开、开关、重载之后，模型那边的工具清单在下一步开头补（见下「工具清单」）。
- 代价：启动后马上发的第一轮可能还看不到慢服务器的工具，下一步补上增量（不是 bug）。
- 重连 / 重载期间同样显示「连接中…」、`search_tool` 报 `partial`。
- 握手途中被停用、重连或换了配置：晚到的结果按 `attempt` 认出过期，成败都不写回。

HTTP 握手与工具清单（`2026-07-28`）：
- 先发 `server/discover`，按 `supportedVersions` 挑协议版本；挑到老版本就走 initialize。
- `server/discover` 报错（`-32601`、session 类 `-32602`，或 Python SDK 那种 `-32602 Invalid request parameters`），或者传输层失败（超时、5xx、连接被断），一律退回老路径：先 `tools/list`，不行再 initialize。和 stdio 一致。只有 401 / 403 原样交回（要登录）。
- `tools/list` 第一页带 `ttlMs` 时按它缓存（空列表也缓存），重列时缓存没过期就不再请求。`ttlMs` 最多按一天算。
  - 来一条 `tools/list_changed` 缓存就作废，按代数判断：拉列表途中来的通知，拉完的那份也算过期。
- `server/discover` 的 `capabilities.*.listChanged` 为真时，后台开一条 `subscriptions/listen`（POST + SSE），断了按退避重连；服务器回 404 / 405 / `-32601` 就不再开（`-32601` 用 JSON 回或用 SSE 回都认）。

### 项目自带的服务器要点头

项目 `.dock/config.toml` 里的 `[mcp_servers.*]` 会在本机起命令，或者带着环境变量里的令牌去连别的地址。
第一次用之前要用户同意，没同意就当没写，也盖不掉用户自己的同名服务器。规则见
[PROJECT-TRUST.md](../PROJECT-TRUST.md)。

### Resources 与 SEP-2640 Skills

客户端按 MCP `2026-07-28` 实现标准 Resources，并在服务器声明扩展时走 [SEP-2640](https://modelcontextprotocol.io/seps/2640-skills-extension) / 现行 [Skills 扩展](https://modelcontextprotocol.io/extensions/skills/overview)（`io.modelcontextprotocol/skills`）。

- **`list_resources` / `read_resource`**：模型侧只有这两个宿主工具。分别向指定 MCP 服务转发标准 `resources/list` 与 `resources/read`。参数按仓库惯例是 snake_case 的 `server_name`（必填）和 `uri`；解析时也接受 PascalCase 的 `ServerName` / `Uri`。`server_name` 是 Dock 配置里 `[mcp_servers.<name>]` 的键（例如 `sungods`），不是 `skill://sungods-mcp/...` 里的主机名。URI **不限** `file://` / `https://`：`skill://`、`ui://` 以及服务器自定义 scheme 都原样发给那台服务器读。`read_resource` 在资源是文本时把正文直接塞回上下文。即使宿主完全不认识 Skills 扩展，模型也可以 `list_resources` 发现全部 `skill://…` 资源，再用 `read_resource` 按需读进上下文。
- 握手（`server/discover`，或 initialize 时代的 `initialize`）会记下 `instructions` 和 `capabilities`。客户端在 `clientCapabilities.extensions` 里声明 `io.modelcontextprotocol/skills`。
- **`skills/list` 与 `skills/get` 不作为模型工具**。只在观察到 `capabilities.extensions["io.modelcontextprotocol/skills"]` 之后，且模型用 `read_resource` 读取某技能的 `SKILL.md`、本地还没有清单时，宿主才会在内部发 `skills/get`，拿到 frontmatter 与文件清单（uri / size / `sha256:{hex}`）并缓存。
- 清单缓存在 `$DOCK_HOME/cache/mcp-skills/<server>/<skill>/MANIFEST.json`。随后 `read_resource` 若能对上清单，会校验大小和 sha256，并把已验证字节写入同一缓存目录。这个目录**不在**本地技能扫描路径里（不是 `~/.dock/skills` / `.dock/skills`），避免 MCP 技能 silently 盖掉同名本地技能，也避免把远程内容当成可执行的本地 Agent Skill。`resources: "dynamic"` 的技能不做摘要校验。
- 不实现可选的 `resources/directory/read`（除非后续要消费 `directoryRead: true`）。

### 工具清单（自带插件 `mcp`）

主会话（第 1 页和各分页）每一步开头，自带 Rhai 插件 `mcp` 读 `host.view("mcp")`（已启用、已连上、这一页的预设准用的服务器，各带启用的工具公名），用 `<system-reminder>` 告诉模型有哪些 MCP 工具。子代理不发。条目 id `mcp.catalog`，能 `suppress`，也能放同名插件整颗换掉。

- **完整的一份** `<mcp_servers>`：每台服务器一个 `## <name> (N tools)` 小节，下面 `Available tools:` 逐行列出全部工具公名（`mcp_<server>__<tool>`），不截断。模型看得到的历史里还没有完整的一份（新会话、压缩之后）时发，放前导（新会话排在第一条用户消息之前，跨会话命中前缀缓存）。没有能看到的服务器时不发空块。
- **之后只发增减** `<mcp_servers_update>`：拿「最近一份完整的 + 之后的增量」还原模型眼里的清单，和现在的比，变了才追加一条——新连上的服务器 `## <name> (N tools)` 下 `Added:` 列全部工具；同一台的工具增删在 `Added:` / `Removed:` 下只列那几颗；不在了的服务器（断开、停用、预设不准用）是 `## <name> (unavailable)`，全部断开也会说（以前不发空块，模型一直拿着过期的清单）。没变不发。
- 增量不比完整的一份短（清单本来就小、整批换掉）就在尾部追加一份完整的，它盖住之前的；之后的增量叠在这份新的上面。
- 还原只看模型看得到的历史（`host.history`）：换页重开、Dock 重启不重发；撤回、压缩掉了就照模型现在看得到的补。插件自己不记状态。
- `search_tool` 的按需名单从不收录 MCP 名字，所以两边不重复。

### MCP Server instructions 注入（去重）

握手拿到的 `instructions`（2026-07-28 在 `server/discover` 结果里；initialize 时代在 `initialize` 结果里）采用**分阶段注入（Progressive Context Injection）**，同一台服务器的全文只注一次：

- **首轮**：只发上面那份 `<mcp_servers>` 工具清单，作为会话开始的索引。不再另发 `<mcp-server-index>` 或把 `initialize.instructions` 全文塞进首轮。没有已连接的 MCP 时不发空清单。
- **`search_tool`**：命中某台 MCP 服务器的工具后，下一步开头自带插件 `mcp`（条目 `mcp.instructions`，尾部）补一条独立的系统提示，正文是 `<mcp-server-instructions server="…">`——落在这一步全部工具结果之后、下一次采样之前（网关 `item/system_reminder`，`placement: "tail"`）。工具结果本身保持干净的 JSON，不拼接这段提示。同一服务器的多个工具只附一份；同一步命中几台合成一条。首轮的 `<mcp_servers>` 清单和之后的 `<mcp_servers_update>` 增量都不算「已经注过全文」。
- 原料在 `host.view("mcp")` 的 `instructions`：这一页的预设准用、给了 instructions 的每台服务器的正文（`<system-reminder>`、`<mcp-server-instructions>` 这类伪造 / 提前闭合框架的标签已转义）和 `searched`（这一页模型看得到的 `search_tool` 结果命中过它）。子代理也拿得到（它自己 `search_tool`）；工具清单仍只给主会话。
- **不会**等到真正调用 `use_tool` / `list_resources` / `read_resource` 时才首次注入 instructions。资源正文仍由 `list_resources` / `read_resource` 按需读入。
- 去重看本会话模型可见历史（`host.history`）里的 `<mcp-server-instructions server="…">`：已经在上下文里的不再注。压缩掉之后，下一次 `search_tool` 命中再补全文。
- 预设的 `mcp_servers` 名单外的服务器不进清单，也不会在 `search_tool` 里注入——换预设之前搜到过、结果还留在历史里的也不补，视图的 `instructions` 里也没有它。

### MCP Elicitation（向用户要信息）

Dock 按规范当 elicitation 的客户端。两种问答路径都在：

**MRTR（`2026-07-28`，现代协议的主路）**：服务器在 `tools/call` 的结果里回
`resultType: "input_required"` + `inputRequests`（+ 可选的 `requestState`）。
Dock 把 `inputRequests` 里的提问逐个弹给用户，收齐答复后**用新 id 重发**原请求，
params 带上 `inputResponses` + 原样回传的 `requestState`。服务器可以反复要输入，
最多 8 轮（超过就报错，不把整轮对话挂死）。没有 `inputRequests` 只有
`requestState` 时直接重试（规范允许）。

**server-initiated（`2025-11-25` 兼容）**：服务器直接发 `elicitation/create`
JSON-RPC 请求。Dock 照旧处理（回答走 JSON-RPC result）。

问答内容：

- **form 模式**：`requestedSchema` 是「扁平对象 + 基本类型」的受限 JSON Schema。
  支持 `string` / `number` / `integer` / `boolean` / 单选 / 多选。枚举的两种写法
  都认：`enum` + `enumNames`（legacy）与 `oneOf: [{const, title}]`（规范写法）；
  多选同理认 `items.enum` 与 `items.anyOf: [{const, title}]`。
- **校验**：填好的值按 schema 校验（`minLength` / `maxLength` / `minimum` /
  `maximum` / `format`（`email` / `uri` / `date` / `date-time`）/ `minItems` /
  `maxItems`），不合就闪原因让用户改。
- **可选字段留空**：不在 `required` 里的字段留空不报错 —— 数字类字段整个键不
  出现（让服务器用它自己的默认值），字符串给空串。
- **三动作**：`accept` / `decline` / `cancel`。TUI：`Enter` 接受、`d` 明确拒绝、
  `Esc` 取消（取消草稿 → 退出「其他」 → 拒掉整题）。GUI 与浏览器 UI 三个按钮
  都有。
- **url 模式**：显示完整 URL + 域名（高亮，防子域仿冒）+ 可疑警告（Punycode、
  明文 http）。用户点「打开链接」就是同意，**立刻**回 `{"action":"accept"}` ——
  这个答复只表示同意，不表示交互已完成（交互在带外发生，客户端看不到结果）。
  不等 `notifications/elicitation/complete`（规范说那是 MAY，服务器不发就永远挂）。
- **`-32042`**（`URLElicitationRequiredError`，2025-11-25）：服务器用错误码说
  「这个请求要先做一次 URL 交互」。Dock 把 URL 呈现给用户，等
  `notifications/elicitation/complete` 到了再重试原请求。
- **未知 mode**：服务器发了客户端没声明的 mode，Dock 回 `-32602`（Invalid params），
  不是默默当 form 处理。

其它：提问按页归属（两页可以同时打同一台服务器，各弹各的框）；MRTR 与 `-32042` 的提问
也归**发起这次调用**的那一页（不是在飞的调用里猜 —— 那时 `tools/call` 已经返回，
别的页会看到这题或抢去回答）；读侧不被提问阻塞（服务器请求交给单独任务处理）；
关页时该页未答的 elicitation 会被 cancel。

### MCP Apps（界面）

Dock 按 [MCP Apps](https://modelcontextprotocol.io/extensions/apps/overview)（`2026-01-26`）当客户端：

- 握手时声明 `capabilities.extensions["io.modelcontextprotocol/ui"] = { mimeTypes: ["text/html;profile=mcp-app"] }`。
- 工具 `_meta.ui.resourceUri`（旧写法 `_meta["ui/resourceUri"]` 也认）指向 `ui://` 界面资源；不是 `ui://` 的不认。
- `_meta.ui.visibility`：
  - 没写 = 模型和界面都能用；
  - 不含 `model` 的不进工具表、不在 `/mcps` 里，只有同一服务器的界面能调；
    要停掉它们只能停整台服务器。
- 每次 `tools/call` 的 `_meta` 带 `dock/sessionId`（调用方会话）。
- 本机 stdio 服务器另带 `dock/cwd`（调用方的工作目录，按项目存数据的服务用）；
  那是本机绝对路径，远程 HTTP 服务器收不到。
- 模型调挂了界面的工具：文本照常进对话；原始 `CallToolResult`（含 `structuredContent`）另存
  `<会话目录>/mcp-apps/<调用 id>.json`（`{ server, tool, resourceUri, arguments, result }`），给界面原样回放。
  - 单条上限 4 MB，超了只留文本块；不落盘的页不存。
  - 文件名是调用 id 的安全字符，换过字符的再接原 id 的哈希；随会话目录一起删。
- `Mcp` 给客户端用的入口：
  - `app_tools()`：带界面或只给界面用的工具；
  - `read_resource(server, uri)`：`resources/read`；
  - `call_from_app(page, server, tool, args)`：界面发起的调用，只认 `visibility` 含 `app`、没在 `/mcps` 停用、不过权限门的工具，不进对话流。
- 界面自己登记的工具（`appCapabilities.tools`）：桌面端经网关 `mcp/app/view/*` 报上来，spine 插件
  `mcp-app-views` 按 `app_<server>__<name>` 登记成动态工具（经 `use_tool` 调），调用时推回桌面端交给
  那个界面跑；只有打开界面的那个会话调得到，界面关了 / 连接断了就收回。细节见
  `dock-surfaces/dock-gateway/README.md`「界面自己的工具」。
- TUI 不渲染界面：同一个工具在终端里只是普通 MCP 工具。
