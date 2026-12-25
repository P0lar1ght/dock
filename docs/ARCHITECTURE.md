# 架构

Dock 的 harness 是一棵 Cordis 插件树。内核是 crate `cordis`（`Context`、`inject`、named service、waterfall、fiber 生命周期）。**没有可私自打补丁的内核**：新行为只能是再挂一颗插件，或接到已有 named service / waterfall 上。

硬规则在根 [AGENTS.md](../AGENTS.md)；本文件是可重复查的目录地图与不变式。工具名单见 [TOOLS.md](../TOOLS.md)（细节在 [tools/](tools/)），人操作的面见 [CLI.md](../CLI.md)。

## 目录地图

```
dock-bus/                    Guardrail & Protocol Bus：插件钩子、named service、线上协议
  cordis/                    crate `cordis`：Context、inject、named service、fiber、waterfall
  dock-base/                 wire 类型、config.toml、纯引擎。**不含插件**
    src/types.rs             LogEvent / ToolCall / ToolResult 与会话身份原语
    src/config.rs            config.toml 解析与模型目录     src/usage.rs   token / 费用账本
    src/chat_chunk.rs        流式分片                       src/stream_acc.rs  流式累积
    src/grep.rs              进程内 ripgrep 引擎            src/tool_output.rs 工具输出预算
    src/cua.rs               cua-driver 发现与授权          src/acp.rs     ACP 权限选项种类
    src/view.rs              插件视图 dock.view.1 的数据模型（契约见 docs/PLUGIN-VIEWS.md；TUI / GUI 各自画）
  dock-guardrail/            权限门（按页的审批队列）、智能授权（规则 + 判断模型）、hooks 配置 / 执行 / 信任；
                             不含插件，spine 的 host/permissions、host/approval、host/hooks_bridge 接成插件
dock-infra/                  基础设施：隔离、存储、观测、模型网关；不含插件
  dock-sandbox/              按命令的系统沙箱（Seatbelt / Landlock + seccomp）与审计，见 docs/SANDBOX.md
  dock-memory/               跨会话 topics/observations + FTS（默认关）
  dock-auth/                 订阅鉴权（AuthManager、ChatGPT / Grok provider、凭据、OAuth 原语）；spine 的 auth/ 接成插件
  dock-llm/                  模型网关：Responses / chat completions / Messages 三条 wire、订阅通道改写与重试、
                             models.dev 目录、试连上游；不含插件，spine 的 llm/http 接成 `"llm"` 的 HTTP 采样器
  dock-tts/                  语音合成客户端：OpenAI 兼容的 /audio/speech + 落盘缓存；不依赖 dock-base，画布的配音用它
dock-harness/                Harness：agent 循环 + 提示词 / 上下文工程 + 工具包
  dock-spine/                Agent 循环、工具粒、MCP、会话、预设、权限；install_app
    src/*.rs                 lib / names（ctx 键）/ error / bundle（组合根）
    src/agent/               runtime、loop_plugin、turn、agents、presets、capability（子会话委派档位）
    src/session/             log（内存事件流）、persist（落盘）、roster（跨 cwd 名册）
    src/llm/                 sampler（`"llm"`）、http/（接 dock-llm 的采样器）、compact/
    src/prompt/              assemble、context_book、listing、project_instructions、context_usage
    src/tools/               registry（那张唯一的 "tools" 表）+ 全部工具插件
    src/host/                宿主 live-look 的表：settings、permissions（+ approval：智能授权的规则与判断模型）、slash、tui_slots、user_edits；
                             宿主之间的契约：session_port、tabs（分页）、gateway_port（配对）
    presets/                 内置 Agent 预设 YAML（code / minimal / cordis / warden）
    tests/                   round.rs（install_app_registers）、dynamic.rs、subagents.rs
  dock-scripting/            Rhai 脚本分析（语法树 → 工作流流程图、插件工具登记），不执行脚本；网关的 rhai/outline、workflow/outline 用
  dock-lsp/                  LSP 客户端引擎（按项目根的 language server、文档、诊断）；spine 的 tools/lsp.rs 接成 `lsp` 工具
  dock-web/                  联网引擎（取网页、多来源搜索、SSRF 策略）；spine 的 tools/web.rs 接成 `web_fetch` / `web_search`，插件的 http_request 用同一份 SSRF
  dock-mcp/                  MCP 客户端引擎（协议、三种传输、OAuth、elicitation、tools/call）；spine 的 tools/mcp 接成 `mcp-client`
dock-orchestration/          Orchestrator + Triggers：多会话控制面（机制），策略用 Rhai 写
  dock-workflow/             Rhai 工作流引擎（派生自 grok-build xai-workflow，见其 README）；宿主在 dock-spine 的 tools/workflow
  dock-triggers/             定时任务引擎（六种触发、schedules.json、跨进程认领）；spine 的 tools/cron.rs 挂成 "cron"
  dock-orchestrator/         多会话原语（起会话、发消息、列 / 停会话树、并发排队）+ Rhai host.session_* + 模型工具 project_task；插件 crate，dock-cli 挂
dock-integrations/           集成：独立进程的 MCP 服务（`dock mcp <名>` 拉起，按 MCP 接进来；spine 不链接）
  dock-browser/              浏览器 MCP 服务（chromiumoxide CDP）
  dock-mcp-apps/             内置 MCP Apps（画布：画板 + HTML 卡片）
dock-surfaces/               接入
  dock-gateway/              回环 HTTP/WS 插件：配对、dock.1 JSON-RPC 投影、slash list|execute
  dock-tui/                  全屏终端 UI 插件：theme、scrollback、prompt、statusBar、shortcuts…；fuzzy-file-search crate
    src/app/                 状态与派发：actions、dispatch、event_loop、input、clipboard
    src/views/               画出来的东西：overlay、dashboard、各 *_view / *_modal / pane
    src/seam/                TUI 自己的座：shortcuts；分页落到终端的部分（每页视图名、带回输入框）
    src/theme/               调色板（grokday / groknight / tokyonight）
    src/scrollback/          transcript 渲染与卡片
    src/grok/                从 grok pager 冻结复制的 chrome（glyphs、picker、wrapping…）
  dock-render/
    markdown/                crate `dock-markdown`
    mermaid/                 crate `xai-grok-mermaid`
    third_party/             冻结的 mermaid 布局栈（dagre / graphlib / to-svg / ordered_hashmap）
  dock-cli/                  二进制 `dock`：一个 Context，install_app + agent-loop + gateway + tui
dock-gui/                    桌面 GUI（Tauri 2 + React，独立工程）
embed-sdk/                   宿主页 JS SDK（`dist/dock-embed.js`，协议 dock.1）
dock-core/                   dock.1 协议核心（TS）
vendor/xai/grok-tools/       冻结的 Grok 工具库，只作对照源，不编译
skills/                      Bundled skills
.agents/skills/              Agents scope skills（仓库流程）
assets/logo/                 品牌图
config.toml.example          用户 / 项目模型目录样例
```

`vendor/xai/grok-tools` 不是 workspace 成员（`Cargo.toml` 的 `members` 里没有它）；成员列表以根 `Cargo.toml` 为准。

## 分层

crate 按 agent 平台的常见分层放，目录名就是层名：

| 层 | 对应 | 放什么 |
|---|---|---|
| `dock-bus/` | Guardrail & Protocol Bus：插件钩子、权限门、上下文路由、审计的总线 | `cordis`（插件树内核：waterfall、named service）、`dock-base`（线上类型与配置）、`dock-guardrail`（权限门、智能授权、hooks） |
| `dock-infra/` | Infrastructure：隔离、存储、观测、模型网关 | `dock-sandbox`（隔离 + 审计）、`dock-memory`（记忆）、`dock-auth`（订阅鉴权）、`dock-llm`（模型网关）、`dock-tts`（语音合成） |
| `dock-harness/` | Harness：Model + Prompt Engineering + Tools & MCP | `dock-spine`（agent 循环、会话、提示词、上下文）、`dock-scripting`、被 spine 链接的工具引擎 `dock-mcp`（MCP 客户端）/ `dock-lsp` / `dock-web`（取网页、搜索） |
| `dock-orchestration/` | Orchestrator（多会话控制面：外部派单、跨会话调度 / 预算、监管会话树）+ Triggers（Scheduler / Queue / Listener）；提供机制，策略用 Rhai（工作流脚本、插件）写 | `dock-workflow`、`dock-triggers` |
| `dock-integrations/` | Integrations：独立进程、对外提供能力的 MCP 服务，任何 MCP 宿主都能接；Dock 经 MCP 客户端接进来，spine 不链接它们 | `dock-browser`、`dock-mcp-apps` |
| `dock-surfaces/` | Surfaces：GUI / 网页 / 远程设备 / 终端从这里进来 | `dock-gateway`、`dock-tui`、`dock-render`、`dock-cli` |

**Harness 是配置，不是 crate**：架构图里的「Harness 1 · Code & Build」「Harness 2 · Web & OS」在 Dock 里
是 Agent 预设（`presets/*.yml`：人设 + 工具集 + 子代理），跑在同一套 agent 循环上；`dock-harness/`
放的是循环本身和可组合的工具包，不按 harness 建 crate。

**Harness 和 Orchestration 按「作用在什么上」分，入口谁驱动都行**：只作用在本会话和它的子代理上的
（`task` 派子代理、fork、子代理生命周期、会话血缘、循环内护栏）属 Harness；跨会话的（起别的会话、给别的会话
发话、回报、工作流、触发、跨会话调度与预算）属 Orchestration——不论入口是模型调的工具（`project_task`）、
插件调的宿主函数（`host.session_*`）还是程序 / 事件。Orchestration 提供多会话原语（起会话、给会话发消息、
列 / 停会话树、排队与预算），具体策略用 Rhai 写：多 agent 流程是工作流脚本，常驻的事件驱动控制是插件。
依赖单向：Orchestration 经 Harness 的 `SpawnPort` 起 agent，Harness 不知道 Orchestration。

goal 有两种：内部 `/goal`（spine `tools/goal`，单会话，属 Harness，现状不动）；插件 goal（接入平台用 Rhai 按
自己的流程定义「什么算完成、何时续跑、结果写到哪」，属 Orchestration）。设计见 `docs/SUBAGENT-FORK.md`。

还在 `dock-spine` 里、后续拆出去的：

- 工作流宿主 `tools/workflow` → `dock-orchestrator`：spine 的压缩、上下文占用、`cordis_inspect`、`task` 并发配置还直接调
  它的目录和服务，先改成 named service 接口再搬；`install_app` 跟着移出 spine。子代理 `tools/task` 和内部 goal 留在 Harness。

已经拆出去的：多会话原语和跨项目派活 `project_task` 在 `dock-orchestration/dock-orchestrator`（插件 crate，依赖 spine，
由 `dock-cli` 组装时挂；`install_app` 不含它们）。`project_task` 按项目分的权限键经 `Tools::register_with_permission`
交给工具表；认项目的规矩（`session/projects.rs`）和日常聊天的背景视图（`session/chat.rs`）留在 spine。
它的 Rhai `host.session_*` 经 spine 的宿主扩展点 `"rhaiExtensions"`（`tools/dynamic_runner/extend.rs`）登记：
spine 跑插件时 live-lookup 扩展、注册进那个插件的引擎，不知道扩展方是谁。

留在 spine 的：`/loop` 与 `scheduler_*` 工具（`tools/sched`）、插件运行时 `tools/dynamic_runner`、上下文压缩 `llm/compact`（提示词 / 上下文工程，属 Harness），和会话、页面耦合深。

**依赖方向**（`scripts/check-layers.py`，CI lint 任务里跑）：

- 库 crate 不含插件：不依赖内核 `cordis`，也不依赖插件 crate。能力由 `dock-spine` 接成插件。
- 插件 crate 只有 `dock-spine`、`dock-orchestrator`、`dock-gateway`、`dock-tui`、`dock-cli`。新增插件 crate 要改脚本里的名单。
- `dock-spine` 不依赖接入层，也不依赖 `dock-orchestrator`（Orchestration → Harness 单向）；`dock-orchestrator` 不依赖接入层；`dock-gateway` 与 `dock-tui` 互不依赖，由 `dock-cli` 组装；谁都不依赖 `dock-cli`。

目录分层表达「属于架构图里哪一块」，依赖规则守「插件边界」，两件事分开：比如 `dock-sandbox`
（infra）依赖 `dock-render/third_party` 的 `mermaid-to-svg` 画审计链路图，两边都是库，合规。

## 树怎么长出来

`dock-cli` 起**一个** `Context`，分两步：

1. `install_app` 先挂 Spine 五件套 + Harness 服务 + 工具粒，装好 Dock 自带的策略插件（Rhai：系统提示、规约、记忆、目录、名册、MCP 工具清单、循环守卫、代码检查、工作区，见 `docs/HARNESS-POLICY.md`；同步装，第一轮之前就位），其余磁盘插件在后台装；尾部是 `llm`，之后 `compact`。
2. `main` 再挂 `agent-loop`、`session_actor`、`gateway`（默认不监听）、`cron-driver`、`tabs`、TUI 视图件（`dock_tui::views()`），最后 `tui`。
   `dock serve`（无头，给桌面 GUI 当子进程）同一条组装，分页照挂（不带视图），不挂 TUI 视图件与 `tui`，网关换成 `gateway_serve`：挂载即监听，额外 provide `"gateway.serve"`（`ServeControl`），`main` 用它跑 stdin / stdout 控制通道，stdin 关闭即返回退出。

`main` 只做组装，不焊行为逻辑——基座系统提示是自带 Rhai 插件 `system-prompt` 给的，1s 调度是一颗 Rust 插件。TUI 与 Gateway 都是树上的插件，不是旁路进程。`embed-sdk` 只连回环 Gateway（`dock.1`），不另起 harness，也不直连 TUI。

挂载有序：工具粒都在 `workspace_tools` 之后、`llm` 之前 `register`；`compact` 在 `llm` 之后（`inject "llm"`）；`tool-task` 同时登记 spawn 工具与 mailbox 工具。完整顺序与每颗粒的工具名见 TOOLS.md，单颗细节见 `docs/tools/`。

## named service 与插件粒

| 层 | 例子 | ctx key |
|---|---|---|
| Spine 五件套 | `sessions` `llm` `tools` `systemPrompt` `agents` | 同名 |
| 循环 | `agent-loop` 提供 `LoopHandle` | `agentLoop` |
| 其它 spine | `context` `settings` `turn` `permissions` `approvalJudge` `cron` `roster` `jobs` `todos` `page` `ask` `mcp` `goal` `lsp` `skills` `subagents` `memory` `browser` `computer` `workflows` `slash` `status.items` `tool.views` `plugin.settings` `user.edits` `agentPresets` `dynamicCordisRunner` `turnCards` `compact` `auth` | 同名 |
| 斜杠命令 | `command-session` `command-settings` `command-hooks` `command-goal` `command-loop` `command-workflow` `command-compact`（宿主无关，带 handler）；TUI 的 `tui.commands`（终端专属） | 向 `"slash"` `register_command`；命令体收调用页的 ctx，回 `SlashOutcome`，TUI / 网关各自呈现。这些是终端（和 `embed-sdk`）的命令；桌面端自己登记一套（`dock-gui/src/features/commands`），只共用技能 / 工作流 / 插件的附加命令 |
| 工具插件 | `tool-web` `tool-todo` `tool-ask-user` `tool-jobs` `tool-scheduler` `tool-task` `tool-memory` `tool-monitor` `tool-goal` `tool-lsp` `tool-skills` `tool-workflow` `mcp-client` `tool-cordis` | 向 `"tools"` `register` |
| 流程钩子插件 | `hooks-bridge`（跑 Dock / Claude Code / Codex 格式的 command hook，见 `docs/HOOKS.md`） | 挂 `tools/pre-execute` `tools/execute` `agent/pre-step` `agent/step-start` `agent/turn-end` |
| 宿主契约 | `session_actor` 提供 `session` / `session.port`（`SessionRef`）；`tabs` 提供 `Tabs` | 同名 |
| TUI | `theme` `tui.scrollback` `tui.prompt` `tui.statusBar` `tui.welcome` `tui.shortcuts` `tui.pairing`；`tui` 只跑事件循环，视图件由组合根挂（`dock_tui::views()`） | 同名 |
| 回环网关 | `gateway`；功能插件 `gateway.settings` `gateway.presets` `gateway.fs` `gateway.mcpApps` `gateway.vcs` `gateway.schedule` `gateway.surfaces` `gateway.status` `gateway.toolViews` `gateway.pluginSettings` `gateway.memory`（`dock_gateway::features()`，往 `"gateway.methods"` 登记 dock.1 方法） | `"gateway"`（`GatewayRef`）、`"gateway.methods"`，事件 `gateway/pairing` |

`settings` 持有模式、模型、权限开关；TUI 只把按键映射成 Action，再 live-lookup `settings`。会话落盘在 `$DOCK_HOME/sessions/<cwd-key>/<id>/`（`meta.json` + `chat_history.jsonl`），不是项目 `.dock/`。`<cwd-key>` 是会话**工作区的项目目录**（`Sessions::disk_home`），不是当前 cwd：cwd 只是工作区（`dock_sandbox::space::Space`，原地或工作树）里的当前目录，见 `docs/SANDBOX.md`「隔离：工作区」。子代理的对话落在父会话目录下 `subagents/<agent-id>/`（`chat_history.jsonl` + `subagent.json`），不是会话，不进名册和搜索。`meta.json` 记着这个会话的预设、模型、推理强度；恢复（`/resume`、`--resume`、开页）时 `Sessions::restore` live-lookup 这一页的 `settings` 把模型和强度切回去，模型已不在目录里就留着当前的。

新东西往 `dock-base` 还是 `dock-spine` 放，判据是**有没有插件**：base 不 `provide` 任何 named service、不认识 ctx 键（所以 `names` 不在那儿）、也不依赖内核 crate `cordis`；它只有 wire 类型、`config.toml` 解析和纯引擎（ripgrep、cua 发现）。反过来，`settings` / `permissions` / `slash` / `cron` 虽然也不成环，但它们 provide 服务，留在 spine。这条线由编译器守着——base 反向依赖 spine 会直接编译失败，以前只能靠约定。

订阅通道（`[model.<id>].auth = "chatgpt"`）走同一条线：类型与 trait 在
`dock-bus/dock-base/src/auth.rs`（`Lease` / `WirePolicy` / `AuthProvider`），服务本体
（`AuthManager`、两家 provider、凭据、OAuth 原语）在库 `dock-infra/dock-auth`；
`dock-harness/dock-spine/src/auth/` 把它挂成 named service `"auth"`，provider 插件（`chatgpt-auth`、
`grok-auth`）把自己注册进 `"auth"`，采样侧只经它拿短期 access token——**refresh token 不出
provider**，子代理与 workflow 也拿不到。通道对请求体的硬约束（`store: false`、
system 走 `instructions`、上游不收的字段）写成 `WirePolicy` 数据，由
`responses.rs` 统一改写；没写 `auth` 的模型请求体与以前逐字节相同。

凭据落在 `$DOCK_HOME/credentials/<provider>/<client_id>.json`（0600，目录 0700，
同目录临时文件 → fsync → rename），本机 host id 单独存 `$DOCK_HOME/host_id`——
**凭据复制到别的机器时 host id 不跟着走**，那台机器用它自己的 id 接管刷新。刷新
全程持跨进程锁（refresh token 每次刷新都轮换，两边同时刷有一方会撞上
`refresh_token_reused`）。`/auth` 命令组在 `dock-harness/dock-spine/src/auth/commands.rs`。

账号状态归 provider（每次读盘，多进程一致），`"auth"` 服务只管 provider 表、
登录会话（每家同时一个、可取消）和学到的「通道不收的字段」，有变化发
`auth/changed`。命令、网关、界面都经 `AuthProvider` trait（`accounts` /
`active_account` / `set_active` / `import` / `info`）读写账号，不碰哪一家的凭据文件。
OAuth 的共用原语（PKCE、只认回调路径的回环监听、创建即 0600 的原子写、文件锁）在
`dock-infra/dock-auth/src/oauth.rs`，MCP 的 OAuth（`dock-harness/dock-mcp/src/oauth.rs`）也用它；浏览器
回调页（`dock-auth/src/callback_page.rs`）先发「正在连接」、换码出结果再把同一页切过去。
登录 / 切账号 / 导入 / 登出之后，`AuthManager` 把活动账号能用的模型写进
`$DOCK_HOME/auth_models.json`，`dock_base::config::load_catalog` 读目录时并进来
（`config/auth_models.rs`）——目录仍然只有一个入口，各宿主不用各自去问上游。

`dock-harness/dock-spine/src/tools/` 把注册表与全部工具实现收在一起，对齐 Grok 的 `xai-grok-tools`（那边同样是 `registry/` + `implementations/` 一个 crate）。注册表要问预设的允许名单、工具又要往注册表 register，这圈依赖是工具表这件事的固有形态，不是 dock 特有的耦合，所以不拆成两个 crate。**布局标准**：一能力一顶层目录（`ask_user/`、`browser/`、`read_file/`、`bash/`、`jobs/`…）；共享助手可以是旁边的 `*_common.rs`；工作区七颗由薄 `workspace.rs` 套件调度，**没有** `tools/workspace/` 伞目录。子会话委派档位（`CapabilityMode`）在 `agent/capability.rs`，不是模型工具，不进 `tools/`。

`roster` 与 `sessions` 不是一回事，别混：`sessions` 是**本页**的会话日志（每页一份，`archived()` 走 `load_cwd`，只看当前 cwd 且会把整份 transcript 解出来）；`roster` 是**跨 cwd** 的会话抬头名册（全局一份，扫 `$DOCK_HOME/sessions/*/*/`，每条只读 `meta.json` 加 jsonl 尾部 64KB 取一行摘要，压 2s TTL 备忘挡住每帧重扫）。名册项的 `cwd` **只能从 `meta.json` 读**——`encode_cwd_dirname` 把 `/` 和非字母数字都压成 `-` 再折叠连续 `-`，目录名是有损的、反解不回来。对应 Grok pager 的 `app/roster.rs`，是 agent dashboard 的行来源之一。

## 分页：一个终端里的多个会话

`Ctrl+N` 开的每一页 = **一棵 isolate 子树**。第 1 页就是根上下文本身；第 2 页起由
`root.isolate("sessions").isolate("turn")…` 派生，只有 `PER_TAB_SERVICES`（spine）加上宿主经 `TabsConfig::per_tab` 补的
名字（TUI 的 `PER_TAB_VIEWS`）各有一份：

| 每页一份 | 全局一份（落回根） |
|---|---|
| `sessions` `turn` `agentLoop` `session` `session.port` `goal` `todos` `page` `settings` `permissions` `ask` `agentPresets` | `tools` `llm` `systemPrompt` `agents` `mcp` `skills` |
| `tui.scrollback` `tui.prompt` `tui.statusBar` `tui.welcome` | `browser` `computer` `jobs` `cron` `lsp`（按项目根分，见不变式 13） `workflows` `slash` `theme` `gateway` `memory` |

服务按 `(isolate realm, name)` 解析，没被 isolate 的名字自然落回根 —— 所以**一张
`"tools"` 表**的不变式没有被破坏，两页共用同一张表、同一个 `llm`。模型、协议、
权限模式在这一页的 `settings` 上；权限队列和 `ask` 也按页各一份，底栏读的是
当前页。预设也按页（`tab.presets` 从开它的那一页 `AgentPresets::fork` 一份），
所以在工具体里读预设要用 `exec_ctx()`（调用方那页），不能用注册时捕获的根 ctx
——`task` 的名册 / 默认角色就是这么取的。工作目录同理，新页继承开它那页钉住的
cwd。系统提示照样按页组装：`SystemPrompt::assemble_on(exec)` 收的是各页自己的 ctx。

事件**不分 realm**（`ctx.emit` 不看 isolate），后台页的 `session/event` 照样能把
前台叫醒重绘，标签栏上的 `●` 就是靠这个活的。反过来，`session/event` 的载荷也**不带**
是哪一页发的；要按页区分的监听者订 `session/page-event`（`PageLogEvent { page, event, preamble }`，
每条会话事件和老事件一起发、共用同一个 `LogEvent`）——网关的 `live` 线程就只收
`page == "main"`，否则别的页说的话会混进浏览器那一侧。`preamble` 只在
`Sessions::insert_preamble` 把这条放在首条用户消息**之前**时为真（插到已有的首条用户
消息前面，或日志里还没有用户消息时追加——位置同样在将来那条之前）；其余追加在尾部的
都是 `false`。网关据此给 `item/system_reminder` 标 `placement`，回放按日志位置推出同样的结论。流式事件分不出哪段是最后一段，
一轮何时结束由 `LoopHandle` 每个入口结束时调的 `Sessions::end_turn` 说：成功 / 出错 / 取消都算，
记一条 `LogEvent::TurnEnd(TurnEndStatus)`（随会话落盘成 `turn-end` 行，出错带文本；模型请求
失败不是 `Err`，本轮最后一次采样带错误时也记成失败），再发 `session/turn-end`
（`PageTurnEnd { page, status }`）。它和 `Notice` 一样只给用户看，不进模型历史。
整份实时日志被换掉（`Sessions::clear` / `restore`，不管是终端 `/new` 还是网关 `thread/start`）发 `session/reset`（载荷是页身份），网关据此重建那一页的投影。压缩进展另走 `session/compaction`（`PageCompaction { page, progress }`），不是
`LogEvent`、不落盘：TUI 每帧直接读 `Sessions::compaction()`，网关推成 `context/compacted`。
工具参数的流式片段同理走 `session/tool-input`（`PageToolInput { page, call_id, name, chunk, delta }`），
不进日志：收尾时 `LlmStream` 里的 `tool_calls` 才算数；网关推成 `item/tool_input_delta`。
前台命令跑着时打印的东西走 `session/tool-output`（`PageToolOutput { page, call_id, name, chunk, delta, skipped }`），
也不进日志：工具结果才算数；网关推成 `item/tool_output_delta`。
一次调用过了所有关卡、马上要跑时发 `tools/start`（`ToolStart { call_id, name, arguments, alive }`，同步事件，只通知、改不了什么；
要拦、要改走 `tools/pre-execute`）：`turn-changes` 靠它和 `tools/execute` 夹出这次调用在盘上改了什么。网关的
`turn/completed` 只由这条事件触发，实时和回放同一条路，一轮一次，`status` 随之是
completed / cancelled / failed（failed 带 `error`）；更早的会话没有这一行，回放时按旧规则补。

子代理的会话（`Sessions::isolated_as`）不发上面这些事件：
- 它的每条事件改发 `session/child-event`（`ChildLogEvent { child, event }`，`child` 是 agent id）。
- 子代理出现或状态变了发 `subagent/changed`（`SubagentChanged { id }`），现状在
  `Subagents::snapshot` 里取。
- 子代理不记 `TurnEnd`，一轮的收尾看 `subagent/changed` 之后的快照（空闲 / 结束 / 失败）。
- 网关把这两条投成父页上的 `subagent/event` / `subagent/updated`（见 `dock-surfaces/dock-gateway/README.md`）。

**子代理的上下文占用**：跟主会话同一套算法（`prompt::context_usage`）——有锚点时是上游 usage 真账加上锚点之后的本地估算，没锚点时全靠估算。差别只在「谁的账」：算法跑在**子代理自己的 `Context`** 里，锚点与历史都取它那个 `"sessions"`，所以读不到父会话的用量。每轮跑完算一次（压缩也发生在一轮里，这一算就是压缩后的数），占用变化不到上一次占用的 1% 就不推。固定前缀（系统提示 + 工具表 + 窗口）与会话历史分开存，于是占用能脱离 `Context` 重算 —— 面板上的数可以对着子代理的会话直接核。

装一页要挂哪些插件由**组合根**决定（`dock-cli` 的 `tab_mount()`），TUI 只管开 /
关 / 切：`"tabs"` 拿到的是一个建页插件工厂。关页 `dispose` 那一颗页 fiber，
它下面的会话、循环、actor、视图一起走。

**分叉**（`Ctrl+F`）= 建页时把来源页的 `model_history()` 快照 `seed` 进新页的会话，
并记下 `origin`。快照是值传递，分叉后两页互不影响。**带回**（`Ctrl+B`）把分叉页最近
一条有正文的回复填进来源页的 `PromptWidget` 并切过去 —— **不**往来源页的历史里写，
替用户说话不是分页该做的事。

**旁问**（`/btw`）是第三种语义：同样是分叉，但那一页 `TabKind::Aside` —— 它的
`agentPresets` 不从来源页复制，而是一份**只读**预设（`dock-cli` 的 `aside_preset()`）。
它就是一张**普通分页**，进标签栏（标 `?`）、有自己的滚动区，所以答案走的是和主线
一样的渲染路径（markdown、工具卡、流式）。「不打断」指的是主线那一轮照跑，不是把
答案塞进一个额外的面板里 —— 早先那版把它画成输入框上方的 pane，既不渲染 markdown
也放不下长回答，已经删掉。`/tab promote` 转正：用它的历史开一张全权常驻页，再把
旁问那一页 dispose 掉。

分页会话的身份是 `main#<N>`，`is_main_identity` 认它是**并列的主线**而不是子代理
（判错会让第 2 页拿不到工具目录）。

**落盘**：常驻页和主会话一样 `attach_disk`，落在**这一页自己的 cwd** 下（`tab.sessions`
建页时做；`Sessions::attach_disk` 用会话自己的 cwd），关页后仍在历史里；`/btw` 旁问页
不落盘。**已知边界**：`--resume` 只跟第 1 页。gateway 的 `dock.1` 按线程投影**每一页**：`threadId` 是落盘会话 id（`live` 是第 1 页的别名），`thread/open` / `thread/start {cwd}` 经 `Tabs::open_at` 开页（不切终端里正在看的页），`dock serve` 挂不带视图的建页工厂（`tab_mount_headless`）。队列事件（权限 / 提问 / elicitation）载荷是 `()`、不带页，网关挨页按队首序号（`front_seq`）对账，同一条不重报。权限队列和 `ask` 按页隔离，只在那一页上弹出；MCP 连接仍是全局的，
elicitation 盖了来源页，也只在那一页上显示。同一台 MCP 服务器两页可以同时调用：HTTP 上提问跟着那次 POST 的响应走，各页弹各页的框。标签上 `◆` 表示那一页有东西在等回答。
浏览器、cua、后台任务表仍是全局单例，两页会抢。

**子代理找回所在页**：`"page"`（`session::page`）按页挂、不随子代理隔离，定时任务、
MCP App、智能授权经 `page_sessions` 拿到调用者那一页的会话（以前借按页挂的 `"planMode"`，
计划模式 2026-12 删了）。

**子代理按页记账**：`"subagents"` 仍是全局一份，但协调器本来就按
`parent_session_id` 分账（`spawn_blocked_sessions` / `session_running_count` /
`belongs_to_session`），所以只要 spawn 时带上正确的身份就够了。`task` 的工具体是
全局注册一次、捕获根 ctx 的，身份从**执行期 ctx** 拿 ——
`Tools::execute_on` 用 task-local `EXEC_CTX` 把它递进工具体，`caller_session_id()`
读出来。只认主线身份（`main` / `main#N`）：子代理再 spawn 的孙代理照旧挂在 `main`
上，不动既有的取消语义。Stop 与新会话都走 `Subagents::cancel_session(identity)` /
`open_admission_for(identity)`，所以第 2 页按 Stop 不会收掉第 1 页的孩子。协调器只管
孩子的第一轮，`cancel_session` 另按槽位停掉被 `send_message` 叫起来的后续轮。

页身份不等于会话：同一页 `/new`、`/resume`、网关换线程后身份不变。`tool-task` 听
`session/reset`，把这一页旧会话派的孩子**脱离**（`Subagents::end_page_session`）：在跑的
停掉、空闲的收掉、信箱里没送到的通知丢掉；脱离的不再出现在 `list()` / `children_of`、
`list_agents` 和网关的子代理投影里，复活只从当前会话的 `subagents/<id>/` 接。workflow
派的归那次 run 管，不脱离。

## 一轮怎么跑

TUI 从不持有循环：按键映射成 `SessionCommand` 交给 `session_actor`，actor 管队列（提交 / 立即发送 / 提前 / 插话 / GoalSummary 续跑 / 子代理 mailbox 续跑），每次取一条调 `agent-loop` 的 `LoopHandle`。默认 driver 是 `GrokStep`：

```
agent/pre-step               每轮开始，一次
system-prompt/assemble       每轮一次
agent/step-start             每个采样步之前，一次
llm/stream                   枢纽：出工具调用 → tools/pre-execute（改写 / 改道 / 拒绝）
                             → 沙箱意见 → 权限门 → 工具体 → tools/execute → 回采样
                             出正文 → agent/turn-end
                             只有推理 → 落 <system-reminder> 重采；采样出错 → turn 结束
                             连续原样重复同一步 → 先提醒，还不改 → turn 结束
agent/turn-end               有人要续跑 → 落 <system-reminder> 回到采样
                             没人要续跑 → turn 结束
```

没有步数上限（grok-build 的 `max_turns` 默认不限，Codex 也不设），主会话和子代理一样。换 driver 只换 `agent-loop` 插件，不动 actor。

**兜底是连续相同步检测**（`agent/stationarity.rs`，照 grok-build 的 `IdenticalToolCallRun`）。以前是 256 步硬上限，长任务做到一半被截断。
- 一步的签名 = 每颗调用「名字 + 键排序后的参数 JSON」排序后拼起来：参数键的顺序、同一步里几颗调用的顺序都不算变化。
- 一步里全是 `read_file` / `todo_write`：第 4 次相同提醒、第 8 次停；别的第 8 次提醒、第 12 次停；只有一颗 `bash true` 的空转第 4 次直接停。
- 第 N 次相同的那一步，结果全部落完才判断，提醒 / 停下不会夹在 `tool_calls` 和结果中间。模型回了正文就重新数；空采样不计数也不清零；插话不清零（同 grok-build）。
- 停下：说明放 `LlmOutput.error`（看得见、不进模型历史；`stopped_by_loop = true`，TUI 标「已停下」而不是「请求失败」），返回 `Error::Stationary`，`end_turn` 记失败，不跑 `agent/turn-end`。返回 `Err` 所以 actor 不排 GoalSummary 续跑——续跑只会把卡住的循环重新拉起来。子代理交给父级的是失败、带这条说明。
- 抓不到 A、B 两步来回切换的空转（两家同样不管）：主会话可以 Esc，子代理可以在任务面板里停。

**只有回复才走 `agent/turn-end`。** 每次采样先分成四种（`agent/runtime.rs` 的 `Sampled`）：工具调用、回复（正文非空）、空（只有推理，正文和工具调用都空，也没报错）、出错（`LlmOutput.error`）。只有回复会走 `agent/turn-end`，所以 `TurnEnd.ended_with_text` 恒为真（没有步数上限之后，「步数耗尽」那条 `false` 路径也没了），字段只是留给已有插件；todo 记账、goal 续跑都靠这一条。以前后两种也被当成回复：模型把工具调用写进推理通道时，空采样被当成「答完了」，todo 清单还开着就插一步记账，模型记完账这一轮就结束，聊天框里什么都没有；请求出错时记账那次采样一成功，`end_turn` 只看最后一次采样，这一轮的失败就被盖成「完成」。

- **空**：落一条 `<system-reminder>` 再采（算一步）。不原样重采是因为 chat wire（推理或 `thinking_blocks` 非空）和 messages wire（`thinking_blocks` 非空）会把这一步回放成空正文的 assistant 消息，原样重采的话请求以它结尾；responses wire 直接丢掉这一步。连着 `MAX_EMPTY_SAMPLES = 3` 次都空就按失败收尾：原因放 `error`（不进模型历史；同样标 `stopped_by_loop`），`end_turn` 与子代理照「本轮最后一次采样出错」记失败（子代理交给父级的结果同样是失败，带这条原因）。中间有一步交出了东西就重新数。
- **出错**：错误已经落在这次采样的事件里，直接收尾，不跑 `agent/turn-end`。goal 不受影响：actor 照常排 GoalSummary 续跑。

**一次回复里的工具调用：只读的一起跑，别的一颗一颗跑。** 循环把 `tool_calls` 切成几批（`agent/runtime.rs` 的 `parallel_batches`）：连在一起的只读调用（读文件、搜索、看目录、查网页、读记忆、LSP、读技能、`search_tool`，以及只读的 bash 命令——判断同只读场景，`dock_base::read_only_shell`）一批并发执行，别的每颗自成一批；批与批按顺序跑，结果按模型给的顺序落成 `ToolExecute`，所以「先改再读」的先后不变。分类在 `agent/capability.rs` 的 `parallel_safe`，认不出来的（MCP、动态包、浏览器）一律不并行。参考 Codex 的 `tools/parallel.rs`（能并行的拿读锁，别的拿写锁）。系统提示词同时要求彼此不依赖的调用放进同一次回复，少一来一回。

**插话在步骤边界送达，不取消。** 一轮在跑时再发一条有三种意思：排队（actor 队列，轮后单独成一轮）、插话（`SessionCommand::Steer` → `Sessions::push_steer` + `TurnControl::request_yield`）、停止并发送（`send_now`：取消 + 排到最前）。插话进的是会话自己的收件箱，循环在每一步开头（和信箱同一处，绝不夹在 tool_calls 与结果之间）取走，落成 `STEER_REMINDER` + `User`；模型要收尾时收件箱还有东西就再采一步；这一轮已经收尾才到的，actor 转成排在最前的消息。`request_yield` 是软信号：前台 bash 宽限 2 秒后转后台让路，别的都照常跑完。子代理用同一个收件箱（用户发给在跑的子代理的话）。

**侧边聊天的笔记走同一个步骤边界，但不续一步。** 侧边聊天是只读旁问页（`TabKind::Aside`，`Tabs::open_aside_for` 不切页、从来源页继承设置，不设上限）。
- 继承来源按页记（`Tabs::mount_source(id)`），并发建页互不串。
- 旁问页记下分叉时来源页的会话 id；来源页换了会话就不再算它的侧边聊天。来源页关掉时 `Tabs::close` 把它一起关。
- 起草：`draft_side_note` 隔离掉 `"sessions"` 采样一次，旁问页的日志不多一条。
- 写入：`SessionCommand::SideNote`。actor 有任务在跑就 `push_side_note`，循环在步骤开头落；闲着直接 `append_side_note`。
- 笔记不像插话那样让模型多采一步；收尾前没落的，actor 在这一轮之后补上。不开新的一轮。
- 落成一条带固定前缀的 `SystemReminder`（`side_note_reminder`），网关投成 `item/side_note`，TUI 画成收起的卡。

**停止不留半截东西给模型。** Stop 取消 `TurnControl`：流切在半截时 `cut_short` 丢掉这次采样的全部工具调用（一个都没执行过，参数可能截断），正文留下；在跑的工具给 `STOP_GRACE`（1 秒）自己收尾，还不回就由循环写中断结果——两种都以 `INTERRUPTED_TOOL_RESULT` 开头、写明运行时长与「可能已部分执行」；被停的一轮有模型输出或工具结果时，`Sessions::end_turn` 在 `TurnEnd` 前记一条 `TURN_STOPPED_REMINDER`。

**开轮前的 handler 自己 append。** `agent/pre-step` 和后两条不一样：handler 直接往 `Sessions` 写（目标指令、技能正文、MCP 目录变更通告），而它能拿到的 `Sessions` 只有注册时捕获的那一份 —— 主会话。子代理开轮同样会跑这条链，所以凡是要写会话、消费一次性状态、或推进用户自己状态的 handler，都得先看载荷里的 `identity`（`PreStep::is_main_session()`）。六个内建 handler 都这么做。

**中途盯梢也是插件说了算。** `agent/step-start` 每个采样步之前跑一次 —— `agent/pre-step` 是每轮一次、`agent/turn-end` 是收尾一次，都盯不住跑起来的一轮。载荷 `StepStart` 带 `step`（本轮已采样步数，续跑不清零）和 `identity`，handler 用 `remind(order, 正文)` 排队，循环按 order 顺序落成 `SystemReminder`。带 per-turn 状态的 handler 在 `step == 0` 自己重置，循环不替谁存状态。例如：

- `user-edits`（`ORDER_STEP_START_USER_EDITS = 8`）：用户在 GUI 文件面板里改了文件（网关 `fs/write|mkdir|rename|trash` 记一条），这一页下一步提醒一次「文件变了、先重读」。按载荷 `identity` 取，子代理和别的页取不到。
- `mcp-app-context`（`ORDER_STEP_START_MCP_APPS = 9`）：MCP App 界面经网关 `mcp/app/context` 交来的状态（`ui/update-model-context`），按页身份 + 会话 id、按界面只留最新一份，下一步提醒一次；界面交来的 `</system-reminder>` 先转义。
- `mcp-app-views`（同一槽位）：界面自己登记的工具（网关 `mcp/app/view/expose`）在 `"tools"` 表里登记成动态工具 `app_<server>__<name>`；这一页能用的界面工具变了，下一步提醒一次（名字、说明、参数）。调用时找调用方这一页的界面，发 `mcp.appViews/call` 事件，网关只推给受信连接。
- `tool-todo`（`ORDER_STEP_START_TODO = 10`）：有 `in_progress` 项、上一步刚跑完测试 / 构建类 `bash` 命令且没更新清单时提醒「做完了就标完成」；连续 10 步没动清单且仍有欠着的项时提醒勾选 / 调整（这两种每轮合计最多 3 次，`Todos::revision()` 计数）；清单刚变过时**不**提醒——写入结果本身逐项列了状态，纪律句（「清单只是记录，用户的话优先」）跟着写入走；新用户消息的第 0 步，上一轮留下的未完成项（不含 `awaiting_user`）给一条软提醒，用户的新消息优先。阈值与识别规则是常量，见 [docs/tools/todo.md](tools/todo.md)。只在主会话生效 —— 子代理不 isolate `"todos"`，靠载荷里的 `identity` 判断；分页则**各有**一份 `"todos"`（`PER_TAB_SERVICES`），各提醒各的。

**收不收尾是插件说了算。** 循环只跑 `agent/turn-end` 链、数轮数（硬止损 64 轮）、把胜出的正文落成 `SystemReminder`；`append` 不交给 handler，免得 reminder 插进 `tool_calls` 和它的 `ToolExecute` 之间。载荷 `TurnEnd` 带 `text` / `rounds` / `ended_with_text` / `queued_followups` / `identity`，handler 用 `keep_working(id, order, 正文)` 表态，order 小的赢；票都带 id，别的 handler 可以 `suppress(id)` 压掉它。没有 handler 就正常收尾（fail-open）。handler **看不到链外的表态**，也就不知道自己赢没赢，所以自限配额这类账要用 `keep_working_with(id, order, 正文, on_win)` —— 循环选出胜者后只跑胜者的 `on_win`，输掉的那轮不扣（`settle` 取走所有权，扣两次这种事写不出来）。另一种票是 `bookkeep_with(id, order, 正文, 工具名单, on_win)`：**记账**——循环落提醒后只再采一步、这一步发给模型的工具表只有名单里的那几颗（模型硬调别的回错误结果、不执行），然后不管结果都收尾（`settle_round` 返回 `TurnEndRound`（`reminder` + `only_tools`，构造用 `TurnEndRound::new`）；记账胜者的 `on_win` 不在这里跑，循环确定这一步会跑才调 `TurnEndRound::charge()`，跳过的不扣）。`settle()` / `decision()` 只认继续干活的票，记账胜者回 `None`，`settle()` 已弃用。这一步的正文静音（不进界面、不进下一轮历史，回合仍回上一段正文），不跑 step-start、不自动压缩；名单里的工具本页没有、已按 Stop、或上下文已到自动压缩门槛时不采这一步也不落提醒，直接收尾；这一步里按 Stop 仍按完成收尾。记账票会结束这一轮，所以输给任何 `keep_working` 票，记账票之间才按 order。现有两个：

- `tool-todo`（`ORDER_TURN_END_TODO = 10`）：出文本收尾但还有 pending / in_progress 时**只记账、不开新活**：投 `TurnEnd::bookkeep_with`，循环再采**一步**、这一步只给模型 `todo_write`，跑完不管结果都结束这一轮；被后台任务托底的项也照记（记账只改状态，不推模型去干活，没有理由把它从欠账里豁免出去）；每条用户消息最多 1 次（`MAX_TODO_BOOKKEEPING_FIRES`，这一步真跑才扣，计数在 `agent/pre-step` 清零——它拦的是 goal / mailbox 续跑那种另一个循环）；清单自上次记账步后没变过（`Todos::revision()`）**且**本页之后没跑过 `todo_write` 以外的工具就不再投，免得没理会的清单每轮都换工具表采样，又不放过「干了活没标」。本轮调过 `ask_user_question` / `handoff_to_user`（子代理的不算）、或欠着的全是 `awaiting_user` 时不投。记账票输给任何 `keep_working` 票（目标、插件），不会把别人的「还没完」吞掉。只在主会话生效 —— 子代理不 isolate `"todos"`，靠载荷里的 `identity` 判断；分页各有自己的清单。
- `tool-goal`（`ORDER_TURN_END_GOAL = 20`）：`/goal` 没 `update_goal(completed)` 就一直续，最多 64 轮；两种收尾都续。

两个都尊重 `queued_followups`：用户已经排了下一条时不抢方向盘。

## 不变式

1. **换插件，不改 loop。** 新 UI 面是 `tui.*` 插件；新采样是 `llm` 插件。新的终端浮层实现 `OverlayView` 登记进 `"tui.overlays"`、用 `Overlay::view(kind, arg)` 打开，不再给 `Overlay` 加变体（老浮层碰到再迁，插件面板 `slot` 是第一个）。不要把功能焊进 `event_loop` 或 `agent-loop`。不要调用 `xai_grok_pager::app::run`，不要 spawn Grok `MvpAgent`。
2. **一张 `"tools"` 表。** 工具能力插件 `inject: ["tools"]` 后 `ctx.tools.register()`；MCP 也进同一张表，不是 `tools.mcp` 之类的副表。
3. **live-lookup，不捕获。** 调用点 `ctx.get` / `ctx.require`。不要把 `Arc<T>` 关进长生命周期闭包（TUI frame、HTTP 重试、cron tick、sampler `on_delta` 这类闭包里也要重新 `get`）。
4. **扩展走 waterfall。** 九条：`agent/pre-step`、`agent/step-start`、`agent/step-end`、`agent/turn-end`、`agent/request-error`、`llm/stream`、`tools/pre-execute`、`tools/execute`、`system-prompt/assemble`。`agent/step-end` 在一步的工具结果落完（或一次空采样）之后、下一次采样之前：循环只把数出来的事实（空采样连了几次、相同步连了几步、哪一档）放进载荷，提醒和停下是策略——自带 Rhai 插件 `loop-guard`（票 id `loop.empty` / `loop.stationary`）投，插件按 id 压掉它换自己的；循环另留一道压不掉的兜底上限（空采样 10 次、相同 32 步）。`agent/request-error` 在一步采样失败、还没流出任何正文 / 推理 / 工具调用时问一次怎么自愈：载荷 `RequestError`（失败分类、实际请求的模型与这一页本来的模型、这次用的订阅账号、试过的模型）上投一个 `RecoveryAction`——`Retry`（换过账号了，直接重发）/ `CompactAndRetry` / `StripImagesAndRetry` / `SwitchModelAndRetry(id)`，第一个表态的说了算；默认策略挂在 `"llm"`（429 / 配额轮换订阅账号，配额耗尽与过载、熔断按本来模型的 `fallback_models` 依次切备用）和 `"compact"`（上下文超长压缩后重发）上。循环只落地：一轮最多 4 次，重发前弹掉那条失败占位，不重跑 step-start；已经流出东西的失败不自愈（重发会把半截回复再发一遍）。重试进展经 `session/retry` → 网关 `turn/status`（只推不记）给界面。工具那两条分工是**时机**：`tools/pre-execute` 夹在允许名单的两次检查之间（入站一次挡模型越界、改写后一次挡插件替它越界）、权限门之前，载荷 `PreExecute` 带着 `arguments`，可以 `rewrite_args`（改参数）/ `rewrite`（改道到另一颗工具）/ `deny`（拒绝，理由直接成为模型看到的结果）；两道门读的是改写**之后**的名字，所以改道会跟着换一套门。`deny` 是**单调**的——第一次拒绝说了算，后面的 handler 掀不翻，否则「这条策略成不成立」就由挂载顺序决定了。它是**同步**的（内核 waterfall 收同步 handler），做不了异步询问，自定义权限询问仍走 `acp::needs_permission` + `Permissions::request`。`tools/execute` 则是 post-hoc 的，载荷 `ToolResult`（带 `is_error`：门拒绝、工具报错时为真；工具没表态时由注册表的 `finish` 按 `tool_output_looks_failed` 在进这条 waterfall 前补一次，随结果落盘，客户端不再按输出猜）。循环里不留第十条私有扩展点。循环外还有一条 `session/spawn`：分出子代理 / 独立会话之前问工作区策略（隔离进工作树、追加提醒），默认策略是内置 Rhai 插件 `workspace`，机制在 Harness（见 `docs/SUBAGENT-FORK.md` 7.4）。拦截接 `on_waterfall`，默认实现放在 `waterfall(..., || default)` 的闭包里。监听必须把控制权交给下一环，不许吞链。handler **拿不到执行 ctx**（`EventArgs` 只有 payload 和 `next`），只有注册时捕获的那个 ctx；跟着会话走的东西（如 `identity`）要放进载荷，per-turn 状态由 handler 自己存、按载荷里的信号（如 `StepStart::step == 0`）重置。`agent/step-start` 是例外：循环把**当前这个 agent 的** ctx 挂成 task-local（`dock_spine` 的 `tools::exec_ctx()` / `with_exec_ctx`），要子代理自己那份会话 / 窗口的 handler 走它——子代理是隔离 ctx，注册时捕获的那个只看得见主会话。多个 handler 会抢同一个结果、或要定彼此先后时用显式 order 槽（`system-prompt/assemble` 的段序、`agent/turn-end` 的 `ORDER_TURN_END_*`、`agent/step-start` 的 `ORDER_STEP_START_*` = 规约 5 / 记忆 7 / todo 10 / 技能目录 11 / 工作流目录 12 / 名册 13 / MCP 工具清单 15 / 动态 50），不靠挂载顺序定胜负。Rhai 包经 `host.on` 挂这些 waterfall（`agent/step-start` / `agent/turn-end` 任何包都能挂，其余几条只给插件目录里装载的包），用的是和内置**同一套效果**（docs/HARNESS-POLICY.md 第 5 节）：step-start 回 `#{ context: [条目], suppress }`，turn-end 回 `#{ keep_working, suppress }`（带 `only_tools` 就是记账票），assemble 回 `#{ sections, suppress }`；回字符串是旧形状（槽 50 / 45）。契约仍是「返回效果、循环落地」，脚本既碰不到 `Sessions` 也吞不掉链；`suppress` 按 id（全名或 `前缀*`）压掉条目、续跑票、系统提示段，在一步解析完之后统一做，和挂载先后无关。脚本读状态走只读视图 `host.view(name)`（named service `"views"`，`host/views.rs`：`session` / `todos` / `goal`，按页 live-lookup）。`agent/step-start` 的 handler 只排**上下文条目**（`StepStart::put(ContextItem)`：id、位置、槽、正文、`refresh`），注不注、放哪由循环统一解析（`prompt/items.rs`，docs/HARNESS-POLICY.md 第 3 节）：`refresh` 有 `every`（每次）/ `changed`（和历史里最近一份副本不同才注，压缩后补、`/resume` 刷新）/ `replace`（发过才换，撤回说明）/ `once`（整段会话一次）四种，副本靠正文开头的标记认；位置有两种：`tail` 追加在尾部；`preamble` 给「整场对话的背景」（规约、记忆），会话还没向模型发过请求时由 `Sessions::insert_preamble` 排在第一条用户消息之前，之后同样追加——只在什么都还没发时往前插，才改写不到任何已经发出去、被上游缓存过的前缀。
5. **提示词分段归贡献插件。** 产品里系统提示的每一段都是自带 Rhai 插件 `system-prompt`（`dynamic_runner/builtin/system-prompt/source.rhai`）在 `system-prompt/assemble` 上给的：基座（`base`，正文就写在脚本里）、预设人设（`persona` 20，`replace_prompt` 时整份替换、段名 `persona-replace`）、协作方式（`collab` 22），人设与协作的原料来自视图 `host.view("preset")`。`ContextBook`（`inject: ["context"]` 后登记 `set_base` / `section` / `replace_base`）留作 Rust 插件要加段时的机制，产品里没有谁在用；测试树（`install_without_llm`）挂一句占位基座 `system-prompt.fake-base`。`systemPrompt` 只是 facade，拼的时候把调用页挂成执行页（视图按页取）；基座只写身份与工作底线，**不列工具名**。目标、**工作区规约（`AGENTS.md`）与长期记忆（`MEMORY.md`）**走历史里的 `<system-reminder>`，不进系统提示——`AGENTS.md` 是仓库内容、`MEMORY.md` 由会话内容沉淀，都不能借用 harness 自己的声音（中和 `<system-reminder>` 变体后再包进带标记的块；内容与历史里最近一份一致就不重注）。规约与记忆在新会话里排在第一条用户消息之前（第 4 条的 `preamble` 条目），所以每个新会话（以及同一角色先后派生的子代理之间）的请求在用户消息之前逐字节相同，跨会话命中前缀缓存。段序：人设 20、协作 22（自带插件定的）、磁盘插件回字符串时 `ORDER_HOOKS=45`；Cordis 写法在技能 `cordis-plugin-development`，不进系统提示。**这张表里没有任何一段跟着 cwd 变**，`/cd` 不再让前缀作废，主会话、各分页、子代理共享的头更长。**工具用法不进系统提示**——信箱语义留在 `task` / `send_message` / `interrupt_agent` 的 description，基座只写身份与不随预设改变的工作底线。规约、记忆、两份目录、名册、日常聊天背景都是自带 Rhai 插件（`instructions` / `memory` / `listings` / `roster` / `chat`）排的上下文条目，内容由 Rust 渲染、经视图（`host.view("instructions")` 等）交给脚本。**技能目录、工作流目录、子代理名册也走历史 `<system-reminder>`**（`agent/step-start` 槽位 11 / 12 / 13，`preamble` 条目，`refresh: changed`：与历史最近一份一致就不重注，压缩后重注），只发主会话（子代理靠 `agents/<type>.yml` 的 `listings: true` opt-in），且各自 header 点名的 loader（`skill` / `workflow`）必须本会话叫得动才发——在 `specs_for_model_on` 里，或按需且经 `use_tool` 可达（`Tools::reachable_on`）；listing 不能宣传一个这个预设调不动的工具。目录首帧冻结、不重写；冻结之后才可用的条目由 `listings` 另发尾部增量（`skills.added` / `workflows.added`），已经列过的看历史不再发。预算与渲染共用 `src/prompt/listing.rs`。
6. **MCP / 按需工具 fail-open。** 连不上仍是 `Active`，往 `"mcp"` 写空 / 失败状态。本地工具常驻还是按需**由预设 YAML 声明**（`on_demand_tools`，写法同 `resident_tools`，常驻优先），代码里一律普通 `register`；`Tools::hidden_on(exec, name)` 按这一页的预设判断，`specs_for_model_on` / `search_tool` 索引 / `use_tool` 派发 / `/context` 都问它。MCP、运行中动态包（`register_dynamic`，照样绕过预设允许名单）与第三方显式 `register_deferred` 的工具按登记方式藏。它们注册进 `"tools"` 但**不进** sampler 的 `specs_for_model`；模型侧固定 `search_tool` + `use_tool`。模型只需要知道按需工具的**名字**：`specs_for_model_on` 给 `search_tool` 的描述末尾拼上这一页藏起来、又在允许名单里的本地工具名（`search_tool_names_every_builtin_on_demand_tool` 钉着）。被别的描述或目录点名**不是**常驻的理由（`workflow` 的 listing 认 `use_tool` 可达，见 `Tools::reachable_on`）。**代码守卫**（不可配）：`search_tool` / `use_tool` 永不按需；这一页工具表上没有 `use_tool`（只读档、`minimal`）时按需名单不生效——只读档不给 `use_tool`，藏起来等于把 `web_*` / `memory_*` 从 `deep-research` 的 researcher 手里拿走。`memory_search` / `memory_get` 在 memory **启用**时注册，关闭时不进表。工具描述保持静态，以保住 tools JSON 前缀缓存。
7. **工具名不撞车。** MCP 公名 `mcp_{server}__{tool}`，不能盖掉 `bash` 之类的内置名。
8. **Gateway 默认不监听。** 只绑 loopback（首选 `127.0.0.1:18991`，占用往上找，同端口再试 `[::1]`；`DOCK_GATEWAY_BIND` 只改首选）。`/pair` 开启；鉴权靠配对 + 一次性 ticket + 回环，CORS 反射 Origin 是有意的。 **例外是 `dock serve`**：由父进程拉起，挂载即监听（默认 `127.0.0.1:0`），ticket 由 `PairingStore::issue_trusted` 签出、**只经 stdout 管道**交给父进程——信任锚是「读得到这个进程 stdout 的人」。它不留 Origin 绑定，所以 `/v1/connection/tickets` 仍要配对；不要把受信签发接到 HTTP 上（Origin 在浏览器之外可以伪造）。
   - **受信连接**（能调 `trusted_only` 方法：设置页、插件面板、`fs/dirs`）= `dock serve` 交给父进程的 ticket，或设备令牌。
   - 设备令牌本来就能跑命令、读写工作区，受信不多给能力；配对来的网页**不**受信。
9. **reasoning 不混进助手 markdown。** 推理走 `StreamDelta::Reasoning` / `LlmOutput.reasoning`；工具卡折叠显示 name + 参数摘要，展开先「输入」再「输出」，参数在 `LogEvent::ToolExecute.arguments`。
10. **一次 workflow run 一个预算 + 一个并发池。** host 在 `dock-harness/dock-spine/src/tools/workflow/host.rs`，每 run 一个 `WorkflowHost`。引擎（`dock-orchestration/dock-workflow`）**自己不记账**——`agent()` 预留 1、`parallel()` 一次预留整批，全靠 host 的 `ReserveAgentCalls` 回执决定放不放行，所以 `agent_budget` 只能在这里兑现；超了回 `AgentCallQuotaExceeded`，引擎翻成 `WorkflowOutcome::BudgetExceeded`。并发同理：`admission.rs` 对 workflow owner 的子代理**直接放行**（注释里的 "follow the run's own pool"），会话限流管不到它们，那个 pool 就是 host 的 semaphore。子代理的 owner 必须带**真实 run id** 并共用 run 的 `CancellationToken`，否则按 run 取消（`cancel_workflow_children` + `workflow_cancel_waiters`）一个也匹配不到。`workflow` 工具在 `depth > 0` 拒绝：宽口径角色的工具集里有它，不挡则每层递归都拿一份全新预算。
11. **workflow 只在收尾时叫醒主线程一次。** 子代理通往父信箱的两条路都按 owner 拦在 `ChildStore`：回合结束通知看 `SubagentRequest::surface_completion`（`runner.rs` 真的读它），子代理发给父级的 `send_message` 看 `owner.workflow_run_id()` 分流进 run 自己的队列。run 还在跑时推「某个孩子跑完了」，主线程就会在一份残缺的中间结果上烧一整轮，而一次 deep-research 有十来个孩子。过程上报折进 run 快照供 overlay 显示，并在 run 里按发生顺序攒着（上限 64 条），收尾时随 `ParentNotice::WorkflowDone` **整批**交付——行上的 `latest_report` 是覆盖写的，从它反推等于对主线程少说一半。
12. **能力档位压在允许名单之上。** `agent::capability::CapabilityMode` 挂在**受限子会话**的 `"capability"`（主会话没有这一项 = 不设限），`Tools::outside_allowlist` 与 `specs_for_model_on` 两处都查，且查在 `bypasses_allowlist` **之前**——MCP 与动态包工具绕过预设允许名单是有意的，但绕不过「这次委派只准读」。分类按工具名、**默认关闭**：新工具忘了归类是在受限子代理里不可用，而不是带着写盘能力溜进只读会话。同一套做法给采样：`"model-override"` 只挂在受限子会话上，`llm` 采样器先查它再回落 `"settings"`。**两个名字都必须先 `isolate` 再 `provide`**——没隔离的名字 provide 进的是共用注册表，第二个同样收窄的孩子会撞「service 已注册」直接起不来，而那张 `Disposable` 被 `ChildStore` 攥到孩子被处置为止，期间**主会话**自己也查得到那份 read-only，工具表跟着被收窄。**不给子会话隔离一份 `AppSettings`**——那里面还有权限档位这类会话级状态，隔离一份等于让子代理带着一张过期的权限快照跑。唯一的例外是 `bash`：`read-only` 档也放进工具表，由执行时的只读场景把关（`tools::read_only`：只读命令直接跑，别的 `request_strict` 问用户），`read_only` 角色和只读能力档位走同一道关。
13. **cwd 跟会话走，不跟进程走。** 同一进程里的分页（将来 GUI 的多项目会话）可以在不同目录，所以工具、系统提示的辅助函数、子进程、TUI 视图不直接读 `std::env::current_dir()`：有 ctx 用 `dock_spine::session_cwd(ctx)`，没有就用 `current_cwd()`（读 `exec_ctx()`——`LoopHandle` 把整轮、`Tools::execute_on` 把每次工具调用都挂在这页的 ctx 下）。来源是 `Sessions::workspace_cwd`：没钉 = 跟随进程 cwd，子代理起步时继承父会话钉住的值，新分页继承开它那页的。`/cd` 走 `dock_spine::change_dir`，只钉这一页（连同这页预设的项目层），**不调 `set_current_dir`**，所以进程 cwd 从启动起就不再变。起子进程一律显式 `current_dir`（`bash` 不传 `workdir` 也给会话 cwd）；在后台任务里执行的（如 workflow 启动）要在工具调用时取好 cwd 随请求带过去，那里没有 exec ctx。`dock-base` 不依赖 spine，需要 cwd 的函数由调用方传入（如 `grep::run(.., cwd)`）。LSP 按项目根各一份（`LspHub::for_root`）。**只认启动目录（进程 cwd）的项目级资源**：`.dock/config.toml`（模型目录、MCP、浏览器、web_fetch、memory 配置）、skills、动态插件——它们在启动时装进全局服务 / 斜杠表，按页拆要动一张 `"tools"` 表与前缀缓存；`/cd` 到带这些的目录时 flash 会说明。会话落盘（`attach_disk`）按会话自己的 cwd，分页各落各的项目。
15. **沙箱放行的命令一定在沙箱里跑。** 这一页开了 `/sandbox` 且 `[sandbox] confine = true` 时（只开沙箱不开限制，关卡照旧：沙箱只做审计和策略，策略落在 `tools/pre-execute` 和出口代理上），注册表先问 `host::sandbox::gate`：判「沙箱里跑」的 `bash` / `monitor` 不再过只读关卡和权限门，档位（工作区可写 / 只读）经任务局部变量交给工具体（`with_access` / `granted_access`），工具体照它包命令（`dock_sandbox::prepare`），包不上就报错**不跑**。不让工具体自己再判一次：两次判断之间有人切了开关，就成了「没问、也没进沙箱」。出沙箱（`"sandbox": false`）走普通权限门。只管模型临时写的命令；MCP 服务器、LSP、浏览器、cua-driver 是用户配置的程序，不进沙箱。开关在这一页的 `AppSettings`（不隔离给子会话，子代理跟着页走）；`[sandbox]` 只认 `$DOCK_HOME/config.toml`，项目配置不能替用户关掉或放宽它。

14. **skills 覆盖顺序。** `scan_all` 按 Builtin（`$DOCK_HOME/bundled/skills`，编译期嵌入、启动物化）→ Shared（`~/.agents/skills`，各家 agent 共用，Agent Skills 的约定）→ Bundled（`{cwd}/skills`）→ User（`~/.dock/skills`）→ Agents（`{cwd}/.agents/skills`）→ Project（`{cwd}/.dock/skills`）合并，同名后者覆盖前者。

## 磁盘

- `~/.dock`（可用 `DOCK_HOME` 覆盖）：config、presets、plugins、skills、memory、`sessions/`、`mcp_credentials.json`。
- Memory（Stage 3，默认关）：`$DOCK_HOME/memory/{global,workspace-<slug>}/{topics,observations/_inbox,archive}/`，索引 `$DOCK_HOME/memory/search.sqlite`（FTS5 + 可选 sqlite-vec hybrid + MMR）。启用时 file watcher dirty sync、可选 `[memory.embedding]` 查询 embed + 写后 `embed_missing`。`/flush` 只写 memory；compact 仍写 `sessions/.../compaction/`（A7）并 bump cycle。斜杠 `/flush` `/dream` `/memory` `/remember`；工具 `memory_search` / `memory_get` 启用时 sampler 常驻。仍 deferred：auto-capture / auto-dream timer / drag_select。
- 项目 `.dock/`：覆盖 config、presets、plugins、skills、workflows。
- HTTP MCP 的 OAuth token 在 `~/.dock/mcp_credentials.json`，**不写进** `config.toml`。它不是 grok.com 账号登录。

## 已知边界

- `dock-gateway` 的 rustc **1.94+** 下限由根 `Cargo.toml` 的 `[workspace.package].rust-version` 固化，见 [DEVELOPMENT.md](DEVELOPMENT.md)。
- `dock-render` 的 mermaid 面依赖 `dock-surfaces/dock-render/third_party/` 冻结副本。
- `embed-sdk` 只解析、采集（截图）、把 Gateway 的 `{ kind }` 画出来；斜杠目录迭代 `"slash"` 命令表 + extras + `/screenshot*`，不手抄表。标 `terminal` 的命令（`/cd`、`/settings` 含带参）execute 拒绝。
- 本机桌面 CUA 走外部 cua-driver MCP，不自研键鼠；全部与 `bash` 同级权限门。cua-driver 自带的 `browser_*` ≠ Dock BUA 的 `mcp_browser__browser_*`。
- 浏览器（BUA）是内置 MCP `browser`：`dock mcp browser`（crate `dock-browser`），不在进程内注册工具。
  `tool-browser` 只剩 `/browser` 驾驶舱。按会话分标签页，会话身份走 `tools/call` 的 `_meta`。
  网关 `browser/view/*` 按 MCP 写的运行时名册找到会话的标签页，另开 CDP 连接推画面；客户端不碰 CDP 端口。
- MCP Apps（`io.modelcontextprotocol/ui`）：MCP 客户端认工具 `_meta.ui`，网关 `mcp/app/*` 给桌面端读界面、转发界面的调用、
  交界面上下文（spine 插件 `mcp-app-context` 经 `agent/step-start` 交给模型）；界面自己的工具经 `mcp-app-views` 交给模型、
  调用推回桌面端。内联（Gen UI）还是常驻面板（UI Plugin）由桌面端按
  标准信号（`ui/request-display-mode`）和用户动作定，不要服务器声明。界面要存文件（`ui/download-file`，比如画布导出的视频）
  由桌面端弹「存储为」对话框写盘。内置画布是 `dock mcp canvas`（crate `dock-mcp-apps`），
  场景与 HTML 卡片按项目存在 `$DOCK_HOME/apps/canvas/`；卡片页面是画布界面里只开 `allow-scripts` 的子 iframe，碰不到 AppBridge。
