# Harness 策略交给 Rhai：设计稿

> **状态**：P1–P4 已在分支 `feat/rhai-harness-policy` 上实现（见第 8 节）；P5 等数据。
> **范围**：agent 循环往模型上下文里注入什么、什么时候注入、一轮要不要继续——
> 这些**策略**怎么从 Rust 搬到 Rhai，Rust 只留**机制**。

---

## 1. 一句话

**内置策略和用户插件用同一套 API 写。**
系统提示、规约、记忆、目录、名册、日常聊天背景、MCP 工具清单、循环守卫、代码检查、工作区策略都是 Dock 自带的 Rhai 插件
（`dock-harness/dock-spine/src/tools/dynamic_runner/builtin/<id>/source.rhai`，启动时物化到
`$DOCK_HOME/bundled/plugins/<id>/`）。想换策略就放一份同名插件盖住它，或用 `suppress` 压掉一条。
Rust 负责的是不论谁写策略都必须对的那部分：渲染内容（读文件、中和标签、算预算）、放在哪、
要不要重发、压缩后补、兜底上限、权限门。

---

## 2. 现在的问题

| 问题 | 表现 |
|---|---|
| 两套 API | 内置走 Rust waterfall 的全部能力（前导位置、换基座、记账续跑、读服务）；Rhai 只拿到手工转接的子集，两边越走越远 |
| 只能返回字符串 | 注入没有 id：插件压不掉、换不了任何一条内置提醒 |
| 看不见状态 | `agent/step-start` 载荷只有 `step / identity / main` |
| 同一段逻辑写了 7 遍 | 「标记开头 + 找历史里最近一份 + 不一样才注 + 压缩后补」：规约、记忆、技能目录、工作流目录、名册、组员名册、日常聊天各写一份 |

---

## 3. 原语一：上下文条目

注入不再是「返回一段字符串」，而是一条**带 id 的条目**：

| 字段 | 取值 | 说明 |
|---|---|---|
| `id` | `"memory"`、`"todo.watch"`、`"plugin:guard"`… | 稳定名，`suppress` 按它压；同 id 可以有多条（一颗插件挂了几个钩子），压就一起压 |
| `place` | `preamble` / `tail` | 前导 = 整场对话的背景；尾部 = 对这一步的催办 |
| `order` | 整数 | 同一位置内的先后；同 order 按放进来的先后 |
| `body` | 字符串 | 原样进模型历史（自带 `<system-reminder>` 包裹） |
| `refresh` | `every` / `changed` / `replace` / `once` | 见下表 |
| `marker` | 字符串，可省 | 认历史里哪几条是这一项的副本：文本以它开头。省略时取正文头一行（正文以 `<system-reminder>` 开头时取头两行） |

`refresh` 四种：

| 取值 | 什么时候注 | 用在 |
|---|---|---|
| `every` | 每次都注 | 催办（待办、目标自查、hooks 上下文） |
| `changed` | 和历史里最近一份副本不同才注 | 规约、记忆、目录、名册 |
| `replace` | 历史里有过副本、且最近一份和这次不同才注 | 撤回说明、「组里没别人了」 |
| `once` | 整段会话日志里出现过就不再注（压缩后也不补） | 日常聊天的背景 |

「历史里最近一份」读的是**模型看得到的历史**（`Sessions::model_history`）：
会话开始没有 → 注；中途变了 → 追加新版；压缩吃掉副本 → 补；`/resume` 回放旧版 → 刷新。
一条规则覆盖四种情况，不需要给压缩和恢复各挂钩子。

**放置由内核负责**，插件只说「放前导还是尾部」：

- 前导条目在会话还没向模型发过请求时排到第一条用户消息之前（每个新会话请求头逐字节相同，跨会话命中前缀缓存）；发过之后和尾部一样追加，不改写已经发出去的前缀（`Sessions::insert_preamble`）。
- 绝不夹在 `tool_calls` 和它们的结果之间（循环只在步骤边界解析条目）。
- 历史只读一次：一步里所有条目共用一份 `model_history`。

识别副本沿用**文本开头的标记**，不给 `LogEvent` 加字段（不动落盘格式）。

---

## 4. 原语二：视图

插件要看 harness 的状态，走只读的**视图**：

```rhai
let t = host.view("todos");      // #{ items, open, revision, ... } 或 ()
let s = host.view("session");    // #{ identity, main, cwd, root, preset, model, ... }
```

| 视图 | 给谁用 |
|---|---|
| `session`、`todos`、`goal` | 任何插件看状态 |
| `preset` | `system-prompt`：人设、协作方式、`replace_prompt` |
| `instructions`、`memory`、`chat` | 同名自带插件：渲染好的正文 + 认副本的标记（规约还给各层原文） |
| `skills`、`workflows` | `listings`：目录、能不能用、撤回那句；目录冻结之后才可用的条目（`added`） |
| `roster`、`team` | `roster`：子代理名册、同组成员 |
| `mcp` | `mcp`：这一页能看到的 MCP 服务器和工具公名（已启用、已连上、预设准用）；各服务器的 instructions 和这一页的 `search_tool` 命中过没有 |
| `diagnostics` | `diagnostics`：这一次采样前（或收尾前）语言服务器多报的错误，`#{ total, files: [#{ path, problems: [#{ line, column, message, source }] }] }`。改之前就有的、说过的不在里面（[tools/lsp.md](tools/lsp.md)）。要先 `host.provide("lspDiagnostics", #{ wait_ms })` 才会去收集 |

- 视图登记在 named service `"views"`（`host/views.rs`），调用时 live-lookup，按**这段代码替哪一页跑**取那一页的
  状态（循环里是正在跑的 agent；拼系统提示时是被拼的那一页——预设预览的临时页、子代理都对；不在任何一轮里是
  插件所在的那一页）。
- 只读。要改状态走工具（`host.call_tool`），照样过权限门。
- 视图里的文件内容（规约、记忆）在 Rust 侧先中和 `<system-reminder>` 标签，脚本拿到的已经是安全的。
- 模型看得到的历史不进任何一张视图。`host.history(#{ kind, prefix, last })` 读这一页下一次采样会看到的那份（压缩、撤回、`/resume` 之后是新的）。自带 `memory` 用它还原索引，只发变了的条目。信任级与能订 `session/entry` 的插件相同。

---

## 5. 原语三：效果词表

所有可脚本化的钩子返回**同一种 map**（旧的「返回字符串」照旧认）：

```rhai
#{
    context:  [ #{ id, place, order, body, refresh, marker } ],  // agent/step-start、agent/step-end
    sections: [ #{ id, order, body } ],                           // system-prompt/assemble
    base, replace,                                                // system-prompt/assemble：头部
    stop: #{ reason, id, order },                                 // agent/step-end
    keep_working: #{ reason, only_tools },                        // agent/turn-end（不叫 continue：Rhai 关键字）
    suppress: [ "todo.watch", "goal.*" ],                         // 压掉别人的条目 / 段 / 续跑票
    deny, ask, rewrite,                                           // 现有的拦截效果不变
}
```

Rust 写的 handler 用的也是同一组类型（`ContextItem`、`PromptAssembly` 的段、`TurnEnd` 的票），
所以内置能做的，插件一定能做。

`suppress` 按 id 压，支持 `前缀*`（与预设常驻工具名单同一写法）。
压是在**一步解析完之后**统一做的，和插件挂载先后无关。

旧形状兼容：

| 钩子 | 返回字符串时 |
|---|---|
| `agent/step-start` | 一条 `every` 尾部条目，id `plugin:<插件id>`，order 50 |
| `agent/turn-end` | 一张继续票，order 50 |
| `system-prompt/assemble` | 一段，id `hook:<插件id>`，order 45 |

---

## 6. 覆盖与选择

- **整颗换**：自带插件装在 `$DOCK_HOME/bundled/plugins/<id>/`；用户 / 项目目录里有同名插件就盖住它。
  插件是进程级的，一个 id 同时只跑一份：项目级的同名插件只在 Dock 启动目录的那个项目里生效
  （GUI 里各会话的项目不同，要换策略放用户级）。没确认过的项目级同名插件先退回自带的那份、
  照样问，点头之后才换上——克隆来的仓库放个同名目录拿不掉系统提示、循环守卫这些策略。
- **改自带脚本不用重编**：设 `DOCK_BUNDLED_DIR` 为**自己这份克隆**里 `dynamic_runner/builtin/` 的绝对路径（`docs/DEVELOPMENT.md`）。每次扫插件根从那个目录重读 `source.rhai`，`cordis_plugin reload <id>` 即生效。没设就还是编译进二进制、启动时物化。
- **按条压**：`suppress` 压一条，不必整颗换。
- **看和关**：GUI 侧栏「插件」有一组「Dock 自带」：源码只读、能启停（写进 bundled 目录的
  `plugin.toml`，重启保留）、不能删；「复制一份来改」把它复制到 `~/.dock/plugins/<id>/` 并立刻换上
  （`plugin/customize`），删掉那份自带的又装回来。模型那边是 `cordis_plugin disable <id>`。
  预设页的插件勾选不列自带策略（名单管不住它们）。
- **预设名单管不住自带策略**：预设 YAML 的 `plugins` 名单只管第三方行为插件；自带插件的 id
  （以及盖住它的同名插件）总在（`AgentPresets::allows_plugin`）。否则写了名单的预设会悄悄丢掉
  系统提示、AGENTS.md 和记忆。
- **启动顺序**：`install_app` 同步装好自带插件（`DynamicRunner::boot_bundled`，每个自带 id 的赢家：
  自带那份或盖住它的已信任插件）再往下走，第一轮之前一定就位；其余磁盘插件在后台装。
  别的树要产品同款行为调 `install_policies`。

---

## 7. 哪些是自带插件、哪些还在 Rust

自带 Rhai 插件（`dynamic_runner/builtin/`）：

| 插件 | 钩子 | 做什么 | 条目 / 段 / 票 |
|---|---|---|---|
| `system-prompt` | `system-prompt/assemble` | 基座正文（写在脚本里）+ 预设人设 + 协作方式；`replace_prompt` 整份替换 | `base`、`persona` 20、`collab` 22、`persona-replace` |
| `instructions` | `agent/step-start` | `AGENTS.md` / `USER.md` 进对话 | `instructions` 前导 5 changed |
| `memory` | `agent/step-start` | `MEMORY.md` 索引进对话；之后只发变了的条目（从历史还原模型眼里的索引来比） | `memory` 前导 7 changed（完整的一份）+ 尾部 every（增量） |
| `listings` | `agent/step-start` | 技能 / 工作流目录，叫不动时撤回；目录冻结之后才可用的（中途发现、按 `paths` 激活）另发增量，只发历史里还没列过的 | `skills.listing` 11、`workflows.listing` 12（changed / replace）；`skills.added` 11、`workflows.added` 12（尾部 every） |
| `roster` | `agent/step-start` | 子代理名册、同组成员 | `subagents.roster` 前导 13、`subagents.team` 尾部 13 |
| `mcp` | `agent/step-start` | 主会话的 MCP 工具清单；之后只发增减（从历史还原模型眼里的清单来比）：新连上的列全部工具、工具增删只列那几颗、不在了的标 `(unavailable)`，全部断开也说；增量不比完整的一份短就换一份完整的 | `mcp.catalog` 前导 15 every（第一份完整的）+ 尾部 every（增量 / 换一份完整的） |
| | | `search_tool` 命中、历史里还没有全文的服务器补 instructions（任何会话，子代理也算） | `mcp.instructions` 尾部 16 every |
| `chat` | `agent/step-start` | 日常聊天页的背景 | `chat.projects` 前导 14 once |
| `loop-guard` | `agent/step-end` | 空采样、原地打转的阈值与文案 | `loop.empty`、`loop.stationary`（提醒和停下票同 id） |
| `diagnostics` | `agent/step-start`、`agent/turn-end` | 改完代码多出来的错误：刚改的文件下一步说，牵连到别的文件收尾前拦一次；停用它就不起语言服务器 | `diagnostics` 尾部 9 every；续跑票 `diagnostics` 15 |
| `workspace` | `session/spawn` | 分出 agent 时隔离工作树还是共用目录 | — |

还在 Rust 的条目 / 票（都带 id，插件能 `suppress`）：

| id | 为什么还在 Rust |
|---|---|
| `todo.carried` / `todo.watch`、`todo.bookkeeping` | 由待办的状态机驱动（每轮额度、清单修订号、「记过账」），拆成「视图 + 脚本」要把状态机搬进脚本 |
| `goal.checkin`、`goal.continue` | 请求计数和预算停止在目标服务里；续跑票的 `on_win` 要改它的状态 |
| `subagents.checkin` | 按子代理记的到点间隔 |
| `user-edits`、`mcp-apps.*`、`hooks.context` | 「取一次就消耗」的队列：网关 / MCP App / hooks 交来的东西，取了就清 |
| `hooks.stop` | hooks-bridge 跑命令式 hook 的结果 |
| `plugin:<id>` | 磁盘插件回字符串时的默认 id |

循环自己写进去的（插话、停止、空采样之外的采样失败、换预设叠加、信箱、压缩摘要）不是条目：
它们是会话协议的一部分，没有「换策略」的余地。

## 8. 阶段

| 阶段 | 内容 | 验证 |
|---|---|---|
| P1 | 内核条目原语：`ContextItem` + 循环里统一解析；7 处注入改用它，id 全部登记 | 行为不变：现有用例 + 第一次请求逐字节一致 |
| P2 | `host.view` + 效果词表：step-start / turn-end / assemble 认 map，`suppress` 按 id | 新用例：脚本压掉内置条目、加前导条目、读视图 |
| P3 | 系统提示、规约、记忆、目录、名册、聊天背景改成自带 Rhai 插件（`preset` 等视图供料）；预设名单管不住自带策略；`install_app` 同步装好自带插件；删掉 dock-cli 的 Rust 基座 | 产品组合（`install_app`）下 4 个内置预设 + 日常聊天页的第一次请求与 main 逐字节一致；`tests/policies.rs` |
| P4 | 新 waterfall `agent/step-end`：循环只数事实（空采样、相同步），提醒 / 停下是自带插件 `loop-guard` 的票（`loop.empty` / `loop.stationary`），插件按 id 换；循环留压不掉的兜底（空采样 10 次、相同 32 步）。记账续跑 P2 已可换（`todo.bookkeeping`）；目标自查已是可压的条目（`goal.checkin`），视图给 `requests` | 现有循环用例不变；换策略、兜底各有用例 |
| P5 | 看数据定：要不要 JS 绑定。2026-12-10 本机数据：`cordis_plugin reload` 15 次全部成功、只出现在 1 个会话里——样本太小，**先不加**，等模型写插件的失败数据攒起来再看。hooks-bridge 已经走带 id 的条目 / 票（`hooks.context` / `hooks.stop`），不另做 | — |

P3 起初没做，担心两件事：预设 `plugins` 名单会管住自带插件（写了名单的预设会丢掉 AGENTS.md），
以及磁盘插件在后台装、第一轮可能赶不上。做的时候两件都在机制上解决了：名单豁免自带 id，
`install_app` 同步装自带插件。

「逐字节一致」用 `preview_first_request`：搬迁前后同一份输入，第一次请求的 `system` 与 `history` 必须相同。

---

## 9. 安全

- 视图只读；写操作只走工具和权限门。
- 项目插件首次加载要点头（已有）；`host.history` 和现在能订 `session/entry` 的插件同级。
- `suppress` 能压掉内置提醒——这正是要给的能力；自带的安全规则（如果将来有）不做成可压的条目。
