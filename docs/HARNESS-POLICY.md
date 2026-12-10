# Harness 策略交给 Rhai：设计稿

> **状态**：设计稿，分支 `feat/rhai-harness-policy` 上分阶段实现（见第 8 节）。
> **范围**：agent 循环往模型上下文里注入什么、什么时候注入、一轮要不要继续——
> 这些**策略**怎么从 Rust 搬到 Rhai，Rust 只留**机制**。

---

## 1. 一句话

**内置策略和用户插件用同一套 API 写。**
内置的注入（规约、记忆、目录、名册、待办催办、目标自查……）变成自带的 Rhai 插件；
想换策略就放一份同名插件盖住它，或在预设里不挂它。
Rust 负责的是不论谁写策略都必须对的那部分：放在哪、要不要重发、压缩后补、权限门。

先例：`builtin/workspace`（分出 agent 时的工作区策略）已经是这样，
`~/.dock/plugins/workspace/` 放同名插件就盖住它。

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

- 视图由拥有状态的那颗插件登记（named service `"views"`）：`todos` 由待办插件、`goal` 由目标插件……
  调用时 live-lookup，按**这段代码替哪一页跑**取那一页的状态。
- 只读。要改状态走工具（`host.call_tool`），照样过权限门。
- 视图里的文件内容（规约、记忆）在 Rust 侧先中和 `<system-reminder>` 标签，脚本拿到的已经是安全的。

---

## 5. 原语三：效果词表

所有可脚本化的钩子返回**同一种 map**（旧的「返回字符串」照旧认）：

```rhai
#{
    context:  [ #{ id, place, order, body, refresh, marker } ],  // agent/step-start
    sections: [ #{ id, order, body } ],                           // system-prompt/assemble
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
- **按预设选**：预设 YAML 的 `plugins` 名单决定这个预设下哪些行为插件生效——
  自带策略也是插件，所以一个预设挂哪几颗，就定了这个 agent 的 harness 行为。
- **按条压**：`suppress` 压一条，不必整颗换。

---

## 7. 搬什么、留什么

| 搬到自带 Rhai（策略：文案、时机、条件） | 留在 Rust（机制、安全、性能） |
|---|---|
| 规约 / 关于你、记忆、日常聊天背景 | 会话日志与放置规则、压缩算法 |
| 目标自查与续跑、待办催办与记账时机 | 待办 / 目标的状态数据 |
| 空采样、原地打转的阈值与文案 | 检测与计数本身 |
| 换预设叠加的文案、工作区策略（已是） | 权限门、沙箱、MCP 连接、`llm/stream` 逐段 |
| 基座文案（可覆盖的资源文件） | 插话 / 停止的协议语义 |

内置条目 id：

| id | 位置 / 槽 | refresh | 现在的主人 |
|---|---|---|---|
| `instructions` | 前导 5 | changed | `project-instructions` |
| `memory` | 前导 7 | changed | `tool-memory` |
| `user-edits` | 尾部 8 | every | `user-edits` |
| `mcp-apps.context` / `mcp-apps.views` | 尾部 9 | every | `mcp-app-context` / `mcp-app-views` |
| `todo.carried` / `todo.watch` | 尾部 10 | every | `tool-todo` |
| `skills.listing` | 前导 11 | changed / replace | `skills` |
| `workflows.listing` | 前导 12 | changed / replace | `tool-workflow` |
| `subagents.roster` | 前导 13 | changed | `tool-task` |
| `subagents.team` | 尾部 13 | changed / replace | `tool-task` |
| `subagents.checkin` | 尾部 13 | every | `tool-task` |
| `chat.projects` | 前导 14 | once | `project-task` |
| `goal.checkin` | 尾部 20 | every | `tool-goal` |
| `plugin:<id>` | 尾部 50 | every | 磁盘 Rhai 插件（旧形状） |
| `hooks.context` | 尾部 55 | every | `hooks-bridge` |

`agent/turn-end` 的票：`todo.bookkeeping`（记账）、`goal.continue`（目标续跑）、`hooks.stop`（Stop hook）、
`plugin:<id>`。`agent/step-end`（P4）的票与提醒：`loop.empty`、`loop.stationary`（`loop-guard`）。

---

## 8. 阶段

| 阶段 | 内容 | 验证 |
|---|---|---|
| P1 | 内核条目原语：`ContextItem` + 循环里统一解析；7 处注入改用它，id 全部登记 | 行为不变：现有用例 + 第一次请求逐字节一致 |
| P2 | `host.view` + 效果词表：step-start / turn-end / assemble 认 map，`suppress` 按 id | 新用例：脚本压掉内置条目、加前导条目、读视图 |
| P3 | ~~第一批搬进自带 Rhai~~ **不做**（见下）；只补了内置各项的视图（`instructions` / `memory` / `chat`） | 插件压掉内置规约、用视图原文自拼的用例 |
| P4 | 新 waterfall `agent/step-end`：循环只数事实（空采样、相同步），提醒 / 停下是 `loop-guard` 的票（`loop.empty` / `loop.stationary`），插件按 id 换；循环留压不掉的兜底（空采样 10 次、相同 32 步）。记账续跑 P2 已可换（`todo.bookkeeping`）；目标自查已是可压的条目（`goal.checkin`），视图给 `requests` | 现有循环用例不变；换策略、兜底各有用例 |
| P5 | 看数据定：要不要 JS 绑定。2026-12-10 本机数据：`cordis_plugin reload` 15 次全部成功、只出现在 1 个会话里——样本太小，**先不加**，等模型写插件的失败数据攒起来再看。hooks-bridge 已经走带 id 的条目 / 票（`hooks.context` / `hooks.stop`），不另做 | — |

**P3 为什么不做**：规约 / 记忆 / 聊天背景改成自带 Rhai 插件之后，预设 `plugins` 名单会管住它们
（自带的 `workspace` 就是这样），用户自建预设里写了名单的，升级后会悄悄丢掉 AGENTS.md 和记忆；
磁盘插件启动时在后台装，第一轮理论上可能赶不上（测试里没复现出来）。P2 之后插件已经能压掉
并替换这几项（`suppress` + 视图里的原文），把默认实现本身搬过去收益不抵风险，留在 Rust。

「逐字节一致」用 `preview_first_request`：搬迁前后同一份输入，第一次请求的 `system` 与 `history` 必须相同。

---

## 9. 安全

- 视图只读；写操作只走工具和权限门。
- 项目插件首次加载要点头（已有）；能读历史视图的插件和现在能订 `session/entry` 的同级。
- `suppress` 能压掉内置提醒——这正是要给的能力；自带的安全规则（如果将来有）不做成可压的条目。
