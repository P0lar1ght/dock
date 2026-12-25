# Cordis 插件

> 属于 [TOOLS.md](../../TOOLS.md) 的一部分。改这一块只需要读本文件。

插件就是一个目录：`{项目}/.dock/plugins/<id>/`（覆盖同名的用户级）或
`~/.dock/plugins/<id>/`，里面是 `source.rhai` 加可选的 `plugin.toml`。目录名即插件 id。
模型侧只有一条生命周期（对齐 DSH 的 Plugin Manager）：用文件工具写 → `cordis_plugin
reload` → 用 `use_tool` 调新工具验证 → 再改 → 再 reload。

以前的 `cordis_define` / `cordis_run` / `cordis_call` / `cordis_stop` / `cordis_promote`
已经退役：会话插件和磁盘插件两套生命周期让一次修改要三次调用，插件 id 跟着分裂，
define 和 run 校验的路径也不一样。历史会话里的这些调用照样能渲染。

## `dynamic-runner`

- **ctx**：`"dynamicCordisRunner"`
- **模型工具**：—

插件运行时：热挂体走 `ctx.plugin` / `fiber.dispose`，挂在 `cordis-dynamic` 组 fiber 下。

- **启动与开项目**：`install_app` 装上用户级和进程 cwd 的项目级插件；桌面 GUI 打开某个
  项目的会话时，网关装上那个项目的 `.dock/plugins`（同名已装的跳过）。fail-open。
- **项目插件要点头**：项目自带的插件（克隆来的仓库里的 `.dock/plugins/<id>/`）和同仓库的
  `.dock/hooks.json` 一样，第一次加载前在打开它的那一页上问（TUI 启动时是第 1 页），确认框
  列着插件目录、钩子、HTTP host；**自动批准和「始终允许」都不算数**。点了头按「插件目录 +
  `plugin.toml` / `source.rhai` 的内容指纹」记在 `$DOCK_HOME/plugins-trust.json`，下次打开
  不再问，文件一改（比如 `git pull`）就重新问；这个进程里拒过的不再问，没理它就发了下一句的
  撤回、下次打开再问（[PROJECT-TRUST.md](../PROJECT-TRUST.md)）。信任过的先全部装上，
  再逐个问没信任过的；确认期间文件又被改了就不认这次点头。`cordis_plugin reload`（过了权限门）
  和设置页「立即加载」/ 启用就是用户批准的加载，顺手记下那一刻的内容。没确认过的在
  `plugin/list` 里 `untrusted: true`，设置页标「待确认」，`cordis_inspect` 写着要用户点头。
  空闲页上的这条确认和别的轮外询问一样，在投影里自己占一轮。用户级的不问。
- **reload**（`DynamicRunner::reload_disk`）：把那一刻的 `source.rhai` 读成一个不可变的
  新 Package 跑起来；在跑的那版先整个卸掉再起新版。新版起不来就自动回到上一版继续跑，
  原因留在 `reload_error` 里给 `cordis_inspect` 和设置页看，下一次成功才清掉。
  `plugin.toml` 写着 `enabled = false` 的顺手改成 true。
- **disable**：停掉，写 `enabled = false`，文件留着。
- **登记账本**：每次运行记下 Rhai `host.*` 实际登记的工具 / 斜杠 / 面板 / 钩子 / bag /
  设置卡（`Surface`），reload 回执和 `cordis_inspect` 都从这里读。
- **程序侧 API**：`define` / `run` / `stop` / `undefine` 还在（测试、设置页用），按
  `Sessions::identity()` 分会话；没有模型工具调它们。

**Dock 自带的插件**编译进二进制，启动时物化到 `$DOCK_HOME/bundled/plugins/<id>/`（源码跟着二进制重写，
`plugin.toml` 只在没有时写，所以设置里停用留得住），按用户级信任、不问，优先级最低：同 id 的用户级 / 项目级
插件盖住它。策略插件的清单见 `docs/HARNESS-POLICY.md`（系统提示、规约、记忆、目录、名册、聊天背景、循环守卫、
代码检查、`workspace`）。开发时设 `DOCK_BUNDLED_DIR` 指向仓库里的 `dynamic_runner/builtin/`，同名源码盖住嵌入的那份，
改完 `cordis_plugin reload <id>` 不用重编（见 `docs/DEVELOPMENT.md`）。

`plugin.toml` 每个键都可选：`name`（默认目录名）、`purpose`、`enabled`（默认 true）、
`factory`（默认 `rhai`；`slash` 时另写 `command` / `kind` / `text`）、
`[permissions] http = ["api.example.com", "*.example.com"]`。认不得的键不挡加载，
reload 回执会提醒。

项目级的 `{项目}` 是**调用这颗工具的会话**的工作目录（桌面 GUI 每个会话一个项目）；
不在任何一轮里（启动时）才是进程 cwd。

## `tool-cordis`

- **ctx**：→ `"tools"`（inject `"dynamicCordisRunner"`）
- **模型工具**：`cordis_inspect`、`cordis_plugin`。创造预设（`cordis`）里常驻；
  `code` / `minimal` / `warden` 不带；从零新建的预设默认按需（种子 `on_demand_tools` 带
  `cordis_*`）。不进系统提示；写法在内置技能 `dock-harness` 的 `references/plugins.md`（见文末）。

### `cordis_inspect`（只读，免确认，可并行）

- 不带参数：这个会话的两个插件根，以及每个插件的状态（`running` / `running (last reload
  failed)` / `failed` / `disabled` / `shadowed` / `not loaded`）和第一行错误。
- `plugin: "<id>"`：目录、开关、正在跑的那一版（Package / Run id）和它登记了什么、
  在等哪些依赖、声明的 HTTP host、最近的错误、被盖住的同名目录、`plugin.toml` 警告。
  不回源码（就在目录里，用 `read_file`）。
- `what`：`plugins` / `services`（脚本够得着的 `tools` / `slash` / `tui.slots` + 活着的
  bag，与只是挂着的名字分两段）/ `tools` / `builtins`（Rhai host API 签名）/ `events`
  （九个钩子的载荷与返回值）/ `slots`。

### `cordis_plugin`（过权限门）

- `action`：`reload` 或 `disable`（`enable` / `load` / `stop` 这类同义词照认）。
- `id`：目录名。`scope`：`project` / `user`，默认项目级优先。
- 回执是中文：结论一行、`登记：` 一行、HTTP 声明、被盖住的同名目录、`plugin.toml` 警告，
  最后一行 `下一步：`——成功时教怎么验证（有工具就给 `use_tool` 的写法），失败时按报错
  类型给一条修法。失败的 reload `is_error = true`。
- **确认按插件和它批的东西记**：摘要写着插件目录、`host.on("…")` 的钩子名、声明的 HTTP
  host——批准加载，批的就是这些。所以 reload 的键是 `cordis_plugin <id>` 再带上这两样的
  指纹（`#` 加 8 位十六进制，`DiskGrants::fingerprint`，与书写顺序无关）：「始终允许」之后
  只改代码照旧免问，多挂一个钩子、多声明一个 host 就换了键、要再问一次。两样都没有的、
  以及 `disable`，键就是 `cordis_plugin <id>`。换一个插件还会问。

## 宿主能力（MCP 做不到的那一面）

MCP 要等模型来调；插件包在模型外面，每一次调用、每一轮都会经过它。插件的主业是**改 agent
的行为**，工具只是其中一样。Rhai `host` 上（签名以 `cordis_inspect what:"builtins"` 为准）：

| 能力 | API | 说明 |
| --- | --- | --- |
| 拦 / 要确认一次调用 | `host.on("tools/pre-execute")` 返回 `#{ deny }` / `#{ ask }` / `#{ rewrite }` | `ask`：自动批准、「始终允许」都不算数（`PreExecute::ask`，单调，deny 优先）；载荷带解析好的 `args`。**钩子自己出错不算放行**（`PreExecute::guard_broke`）：平常要过权限门的调用一律先问用户，只读的照常 |
| 分出 agent 时定工作区 | `host.on("session/spawn")` | 载荷 `kind` / `parent` / `identity` / `agent` / `context` / `read_only` / `cwd` / `git` 和前面给的 `isolate` / `reminder`；回 `#{ isolate, reminder }`。只给磁盘插件；建树、报告、收尾由 Dock 做 |
| 事后改结果 | `host.on("tools/execute")` | 载荷带这次调用的 `arguments` / `args`（注册表把参数经 task-local 交给同步跑的监听器）和 `identity` / `main` |
| 结构化会话事件 | `host.on("session/entry")` | `user` / `assistant` / `tool` / `reminder` / `notice` / `turn-end`，带页身份；`assistant` 来自采样收尾事件 `llm/finished`（`LlmFinished`：最终输出 + 用量 + 缓存命中 + 费用） |
| 调工具拿结论 | `host.call_tool_result(name, args)` | 同 `call_tool`（工具表里每一颗，含 MCP；权限门照走），回 `#{ name, text, json, is_error, images }`：`is_error` 是注册表给的成败，`json` 是文本整段是 JSON 时解析好的值。要新能力优先接工具 / MCP，而不是加 host 函数 |
| 驱动别的会话（多会话原语） | `host.session_start(spec)` / `session_send(id, text)` / `session_list()` / `session_stop(id[, tree])` / `session_max_running(n)` | 机制在 `dock-orchestration/dock-orchestrator`（`"orchestrator"`，`dock-cli` 挂；绑定经 spine 的 `"rhaiExtensions"` 扩展点登记）。起平级独立会话（来源 `by: plugin` + 插件 id，过 `session/spawn`；fork 冻结来源的请求头；不弹用户确认，信任边界在插件安装）；经这里起的会话同时在跑有上限（默认 4），满了先开页、第一条排着，`session/turn-end` 腾出名额再送；`send` 是排队（`submit(_, false)`），不打断；`stop` 停这一轮、丢掉排着的、`tree` 顺着来源连带停；`tokens` 只报不管。只认开着的会话，所有插件都能用 |
| 插件 goal（平台自己的目标流程） | `host.on("agent/step-start")` + `host.on("agent/turn-end")` + `host.goal_claim([目标])` / `goal_release` | 只靠循环的环节就够：一轮开头提醒目标，想收尾时问平台、没过返回意见让循环同一轮里接着跑。`goal_claim` 占住那一页（会话 id 或页身份，默认这一页）：占着时内置 `/goal`、网关 `turn/start` 的 goal 意图和 `environment/goal/set` 都拒绝（`goal_conflict`），内置目标在跑时也占不了；插件停了自动放开，重启时从落盘状态重新占。样例见 `dock-cli/tests/fixtures/platform-goal/` |
| 给 `host` 加函数（spine 之外的 crate） | `RhaiExtensions::add(RhaiExtension { register, builtins })` | `"rhaiExtensions"`（`tools/dynamic_runner/extend.rs`，`install_core` 挂）：扩展方登记 `engine.register_fn("name", \|host: &mut RhaiHost, ..\| ..)`，跑插件时注册进引擎；`RhaiHost` 给 `plugin_id` / `plugin_ctx` / `page`（替哪一页跑）/ `own_disposable`。说明并进 `cordis_inspect builtins` |
| 主动找 agent | `host.followup(text)` / `host.followup(identity, text)` | 进那一页的信箱（`ParentNotice::Plugin`，同后台任务跑完通知）：在跑就下一步带上，闲着的主会话页叫醒开一轮；一页 5 秒内最多叫醒一次。默认送给「这段代码在替谁跑」的那一页：发起调用的页（工具、钩子、卡片按钮）→ 正在处理的 `session/entry` 那一页 → 最近一次跑过钩子的页（定时器）。指定 `identity` 也只能落在那一页的会话树里（它自己和它派出的子代理，顺着 `parent` 认），别的会话、认不得的 id 报错——插件是进程级装的，不能往同一进程里别的会话塞话 |
| 定时器 | `host.every(秒, f)` / `host.after(秒, f)` | `every` ≥5 秒、`after` ≥1 秒，都支持小数秒且 ≤2592000 秒（30 天）；超限返回脚本错误，不占名额；一次运行最多 16 个，随运行取消 |
| 问模型一句 | `host.llm(prompt)` / `host.llm(#{ system, prompt })` | 这一页的模型，不带工具，不进会话日志、不计入 `/usage`，阻塞调用方 |
| 小存储 | `host.load` / `host.save` / `host.forget` | `$DOCK_HOME/plugin-state/<id>-<目录指纹>.json`，≤1 MiB，跨 reload 和重启 |
| 回答下面的卡片 | `host.card` / `update_card` / `remove_card` | named service `"turnCards"`，GUI `turn/cards/*`，见 [PLUGIN-VIEWS](../PLUGIN-VIEWS.md#回答下面的卡片) |

脚本里的「当前页」：工具体、钩子里是发起这一步的那一页；定时器、卡片按钮这类不在任何一轮里
的回调，用这颗插件最近打过交道的那一页（卡片按钮用卡片所在的那一页）。

技能 `dock-harness` 带三个行为插件例子，都有测试：`guard.rhai`（项目规约守门）、
`done-check.rhai`（改了 `.rs` 没跑测试不许收尾 + 卡片）、`trim-output.rhai`（去 ANSI、裁头尾）。
已有 Claude Code / Codex hooks 配置的不用写插件，见 [HOOKS](../HOOKS.md)。

## 权限

- 五个流程钩子（`agent/pre-step`、`system-prompt/assemble`、`tools/pre-execute`、
  `tools/execute`、`llm/stream`）只给**从插件目录装载**的包；门就是「加载这个插件」：
  reload 要用户确认，自动装载的是用户放进插件目录的东西。程序侧 define 的会话包打不开。
  另三个（`session/event`、`agent/step-start`、`agent/turn-end`）任何包都能挂。钩子的
  排序、返回值和不吞链的规矩见技能 `references/hooks.md`。
- 脚本里挂的生态包只有**只做计算**的：`rhai-url`（`Url(...)`）、`rhai-rand`（`rand` /
  `shuffle` / `sample`，`rand_alpha_numeric` 盖了一层 1 MiB 上限——包里的实现先分配再交给
  引擎查大小）。`rhai-fs`、`rhai-http`、`rhai-dylib` 不挂：文件写入会绕过权限门和每轮改动
  记录，HTTP 不按 host 确认、不走 SSRF / 代理策略，dylib 直接跑原生代码。要这些能力就
  `host.call_tool` 调对应的工具。和 codec 一样只挂在运行期引擎上（`rhai_packages.rs`）。
- `http_request`：按 host 确认（`http_request <host>`）。`plugin.toml` 声明过的 host
  不再逐次问；声明只认主机名（可带 `*.` 前缀、只配子域），不认光一个 `*`。
- 脚本里的 `host.call_tool` 与 HTTP 确认都落在**发起这次调用的那一页**：动态工具的
  脚本跑在阻塞线程上，工具体在进线程前抓住 `exec_ctx()` 再挂上。以前拿插件 fiber 所在的
  根算，确认框弹到第 1 页——GUI 里那一页没人看，调用一直挂着。
- 动态包经 `host.register_tool` 注册的工具不进采样表（`register_dynamic`）：挂上卸下都
  不改工具表，前缀缓存不因此作废；模型用 `search_tool` 找（目录里归 `dynamic` 组）、
  `use_tool` 调，绕过预设允许名单（能力档位照查，未归类的只有 `all` 档放行）；
  `/context` 里算进「本地按需」。
- 用户文本 `@<id>` 在 `agent/pre-step` 注入那个插件的目录、名字、状态（不含源码）。
- `/cordis` 列出插件目录与状态。

### 技能 `dock-harness`（内置）

随二进制发，启动物化到 `$DOCK_HOME/bundled/skills/`，任何项目都能加载（`/dock`、`/dock-harness`）。
写插件的部分在 `dock-harness/dock-spine/src/tools/skills/builtin/dock-harness/` 下：
- `references/plugins.md`：选载体、插件目录、标准流程（含离线检查）、两颗工具、路由表、交付规矩。
- `references/plugins/*.md`：package / host-api / ui / hooks / http / lifecycle / rhai-pitfalls / troubleshooting，按需 `read_file`。
- `examples/plugins/`：`plugin.toml`、`ping.rhai`、`memo.rhai`、`api-tool.rhai` 和三个行为插件。
- `scripts/check.sh plugin <目录> [--call …]`：调 `dock check plugin`，和 reload 同一条路离线编译、跑 `apply`、试调工具。
加文件要登记进 `builtin.rs` 的 `BUILTIN_FILES`（`shipped_skills_conform_to_spec` 会查）。
模型可见文字（工具描述、技能全部文件）只许点名活着的 `cordis_*` 工具、不许提退役的那几个：
`every_cordis_name_in_model_text_is_a_live_tool` 守着。
例子能真跑：`cargo test -p dock-spine --test dynamic -- bundled_skill_examples`。
