# host.on：观察会话、插提醒、拦流程

两档权限，**不是所有插件都能挂全部事件**：

| 档 | 事件 | 谁能用 |
| --- | --- | --- |
| 观察 + 插提醒 | `session/event`、`session/entry`、`agent/step-start`、`agent/step-end`、`agent/turn-end` | 任何插件 |
| 拦流程 | `agent/pre-step`、`system-prompt/assemble`、`tools/pre-execute`、`tools/execute`、`llm/stream` | 从插件目录装载的插件 |

插件目录里的插件（启动 / 开项目时自动装、设置里启用、`cordis_plugin reload`）都能挂
后五个；门是「加载这个插件」本身：reload 要用户确认，确认框里列着它挂了哪些钩子。
程序侧直接 define 的包（测试、内部用）打不开，会报 `only available to plugins loaded
from a plugins directory`。

## 通用三事件

不需要 `inject`。

| 事件 | 时机 | 回调收到 | 返回 |
| --- | --- | --- | --- |
| `session/event` | 会话日志追加之后，异步 | 一行文本，见下 | 忽略 |
| `agent/step-start` | 回合里**每次采样之前** | `#{ step, identity, main }` | 字符串 = 注入一条 `<system-reminder>`；效果 map（见下）；`()` = 没意见 |
| `agent/step-end` | 一步的工具结果都落完（或一次只有推理的空采样）之后、下一次采样之前 | `#{ step, identity, main, kind, tools, empty_streak, repeat_run, repeat_tool, repeat_class }` | 字符串 = 下一次采样前落一条提醒；效果 map（见下）；`()` = 没意见 |
| `agent/turn-end` | 模型回了正文、回合想结束时（采样出错、只有推理、原样重复被停下都不触发；所以 `ended_with_text` 恒为 `true`） | `#{ text, rounds, ended_with_text, queued_followups, identity, main }` | 字符串 = 注入提醒并让回合继续；效果 map（见下）；`()` = 让它结束 |

### `session/event`

```rhai
host.on("session/event", |line| {
    if line.starts_with("turn-end\t") { store.turns += 1; }
});
```

`line` 的形状：`user\t…` / `assistant\t…` / `tool\tname` / `reminder\t…` /
`turn-end\tcompleted|cancelled|failed`（每个结束的回合一条）。

- 只观察，不是拦截。
- 回调里不要再写 `Sessions`。

### `session/entry` —— 结构化的会话事件

和 `session/event` 一样异步、按顺序、只观察，但给的是 map，并且带页身份：

| `kind` | 字段 |
| --- | --- |
| `user` | `text` |
| `assistant` | `text`、`tool_calls`（`[#{ name, arguments, args }]`）、`error`、`model`、`usage`（`#{ prompt_tokens, completion_tokens, cached_prompt_tokens, cache_creation_prompt_tokens, reasoning_tokens }` 或 `()`）、`cache_hit`（0–1）、`elapsed_ms`、`cost_usd` |
| `tool` | `name`、`call_id`、`arguments`、`args`、`content`、`is_error` |
| `reminder` | `text` |
| `notice` | `level`、`title`、`body` |
| `turn-end` | `status`、`error` |

每条都有 `identity`、`main`、`replay`（打开旧会话时回放的那些是 `true`，统计时跳过）。
`assistant` 一次采样只来一条（采样收尾时），流式中途不发。做成本 / 缓存命中统计、复盘每一步用它。

### `agent/step-start`

- `step` 从 0 数，turn-end 续跑时继续累加；所以「每回合一次」的状态在 `step == 0` 时重置。
- `main` 为 `false` 是子代理的回合。

### `agent/turn-end`

- 用户已经排了下一条消息时，宿主**整个跳过**这个钩子（所以 `queued_followups` 在这里总是 `false`）。
- 子代理的回合也会调：提醒落在那个子代理自己的记录里。只管主会话就看 `main`。

## 效果 map：和 Dock 自己的注入同一套

Dock 自己往上下文里放的东西（规约、记忆、目录、名册、待办催办、目标自查……）都是
**带 id 的条目**，插件用的是同一种，所以内置能做的插件都能做，也能按 id 压掉内置的。

### `agent/step-start` 回 `#{ context, suppress }`

```rhai
host.on("agent/step-start", |s| {
    #{
        context: [#{
            id: "team.rules",          // 稳定名；suppress 按它压
            place: "preamble",          // preamble = 整场对话的背景；tail（默认）= 对这一步的催办
            order: 6,                   // 同一位置内的先后（内置：规约 5、记忆 7、待办 10…）
            refresh: "changed",         // 见下表；默认 every
            body: "<system-reminder>\n# 团队规矩\n……\n</system-reminder>",
        }],
        suppress: ["todo.watch"],       // 压掉这一步里 id 对得上的条目（全名或 前缀*）
    }
});
```

| `refresh` | 什么时候真的进历史 |
| --- | --- |
| `every` | 每次都进（催办） |
| `changed` | 和模型看得到的历史里**最近一份副本**不同才进：会话开始、内容变了、压缩吃掉副本、`/resume` 回放旧版都会补，没变就不重发（不浪费缓存） |
| `replace` | 发过副本、且这次不同才进（撤回说明） |
| `once` | 整段会话发过一次就不再发（压缩后也不补） |

认副本靠正文开头：默认是正文的标题行（以 `<system-reminder>` 开头时取头两行），所以
**标题行要稳定**；也可以给 `marker: "开头文本"`（或数组）。

`preamble` 条目在会话还没向模型发过请求时排在第一条用户消息**之前**（新会话请求头
逐字节相同，跨会话命中前缀缓存），之后和 `tail` 一样追加在尾部。

内置条目的 id：`instructions`、`memory`、`user-edits`、`mcp-apps.context`、
`mcp-apps.views`、`todo.carried`、`todo.watch`、`skills.listing`、`skills.added`、
`workflows.listing`、`workflows.added`、`subagents.roster`、`subagents.team`、`subagents.checkin`、
`chat.projects`、`mcp.catalog`、`mcp.instructions`、`goal.checkin`、`hooks.context`、`diagnostics`；脚本回字符串时是 `plugin:<插件id>`。

其中规约、记忆、两份目录、名册、日常聊天背景、MCP 工具清单、代码检查本身就是 **Dock 自带的 Rhai 插件**排的
（`instructions`、`memory`、`listings`、`roster`、`chat`、`mcp`、`diagnostics`，源码在 `$DOCK_HOME/bundled/plugins/<id>/source.rhai`），
和你写的插件用的是同一套 API：想改它们的写法，照着那份源码改一份放到 `~/.dock/plugins/<同一个 id>/`
就整颗盖住了（GUI 侧栏「插件」→「Dock 自带」→「复制一份来改」做的就是这一步）。改仓库里的自带源码、不想重编时，设 `DOCK_BUNDLED_DIR` 指向 `dynamic_runner/builtin/`，再 `cordis_plugin reload <id>`。预设的 `plugins` 名单
管不住自带插件；要关掉一颗用 `cordis_plugin disable <id>`，或在 GUI 的插件页停用。

### `agent/turn-end` 回 `#{ keep_working, suppress }`

```rhai
host.on("agent/turn-end", |e| {
    if e.rounds > 0 { return (); }
    #{
        keep_working: #{ reason: "<system-reminder>先把清单记完</system-reminder>", only_tools: ["todo_write"] },
        suppress: ["todo.bookkeeping"],
    }
});
```

- `keep_working: "理由"` = 接着干；`#{ reason, only_tools, order, id }` 带 `only_tools` 是**记账票**：
  只再采一步、只给这几颗工具，然后收尾（和内置待办记账同一种）。
- 键叫 `keep_working` 不叫 `continue`：`continue` 是 Rhai 关键字，map 字面量里当不了键。
- 内置的票：`todo.bookkeeping`、`goal.continue`、`hooks.stop`；`suppress` 压掉它们就不参选。

### `agent/step-end` 回 `#{ context, stop, suppress }`：换掉「卡住了」的判断

循环只数事实，放进载荷：`kind`（`"tools"` / `"empty"`：只有推理、没有正文也没有工具调用）、
`tools`（这一步调了哪些）、`empty_streak`（连着几次空采样）、`repeat_run`（和前面连着
几步一模一样，参数键序不算变化）、`repeat_tool`、`repeat_class`（`"tight"`：全是
`read_file` / `todo_write`；`"noop"`：只有一颗 `bash true`；其余 `"normal"`）。

内置策略是两张带 id 的票（提醒条目和停下票同 id）：

| id | 默认 |
| --- | --- |
| `loop.empty` | 空采样前两次提醒「把工具调用发出来」，第 3 次停下 |
| `loop.stationary` | tight 第 4 次提醒、第 8 次停；normal 第 8 次提醒、第 12 次停；noop 第 4 次停 |

```rhai
host.on("agent/step-end", |e| {
    if e.kind != "tools" { return (); }
    if e.repeat_run >= 5 { return #{ stop: "同一步重复 5 次，停下", suppress: ["loop.stationary"] }; }
    #{ suppress: ["loop.stationary"] }
});
```

- `stop: "理由"`（或 `#{ reason, id, order }`）= 停下这一轮：理由记成这一轮的失败原因，不进模型历史；
  不跑 `agent/turn-end`，也不排目标续跑。
- 压得掉内置票，压不掉循环的**兜底上限**（空采样 10 次、相同 32 步）：策略写错了也不会无限空转。

### `system-prompt/assemble` 回 `#{ base, replace, sections, suppress }`（插件目录里的插件）

```rhai
host.on("system-prompt/assemble", |p| {
    #{ sections: [#{ id: "team.persona", order: 1, body: "你是团队的发布助手。" }], suppress: ["persona"] }
});
```

- `sections`：加段，`#{ id, order, body }`。
- `base: "正文"`：设基座（头部）。预设的整份替换照样盖过它。
- `replace: "正文"` 或 `#{ id, body }`：整份替换头部（`id` 是 `/context` 里这一段的名字，默认 `base`）。
- `suppress`：压掉段（`base` 也算）。压掉 `base` 后剩下的段照样空一行连起来。

产品里的系统提示整份是自带插件 `system-prompt` 拼的：基座正文写在它的脚本里，人设和协作方式读
`host.view("preset")`。段：`base`、`persona`（20；`replace_prompt` 时整份替换，段名 `persona-replace`）、
`collab`（22），再加磁盘插件的 `hook:<插件id>`。想改系统提示：照着
`$DOCK_HOME/bundled/plugins/system-prompt/source.rhai` 改一份放到 `~/.dock/plugins/system-prompt/`。

## 读状态：`host.view(name)`

钩子里要知道「现在什么情况」，读只读视图（按这段代码替哪一页跑取那一页的；没有就是 `()`）：

| 视图 | 字段 |
| --- | --- |
| `session` | `identity`、`main`、`session`、`cwd`、`root`、`home`、`preset`（`#{ id, name }`）、`model`、`window`、`turns` |
| `todos` | `items`（`[#{ id, content, status, priority }]`）、`total`、`open`、`settled`、`revision` |
| `goal` | `active`、`paused`、`present`、`completed`、`objective`、`status`、`requests`、`elapsed_ms`、`owner` |
| `preset` | `id`、`name`、`replace_prompt`、`persona`（要放进系统提示的那份：`<persona>…</persona>` 段，或 `replace_prompt` 时的整份正文；没有是 `()`）、`collab`（协作方式段或 `()`） |
| `instructions` | `body`（拼好的规约块，`()` = 没有可读的 AGENTS.md）、`marker`、`layers`（`[#{ label, path, text }]`，各层原文）、`budget_chars` |
| `memory` | `enabled`、`body`（没开是 `()`）、`marker`（认完整一份的开头）。模型看得到的记忆提醒不在这份视图里：自带 `memory` 用 `host.history(#{ kind: "reminder", prefix: "<system-reminder>\n# 长期记忆" })` 还原索引，只发变了的条目 |
| `chat` | `chat`（是不是日常聊天页）、`home`、`body`（不适用是 `()`）、`marker`、`projects` |
| `skills` / `workflows` | `allowed`（这一页叫得动加载工具）、`body`（目录或 `()`）、`retract`（撤回那句）、`markers`；目录冻结之后才可用的：`added`（`[#{ name, row, brief }]`，`row` 同目录写法、`brief` 只剩名字）、`added_head`（增量开头）、`added_marker`、`budget`（一条增量能占的字数） |
| `roster` | `body`（子代理名册或 `()`）、`marker` |
| `team` | `body`（同组成员或 `()`，不在组里是 `()`）、`alone`（组里只剩自己）、`marker` |
| `mcp` | `servers`（`[#{ name, tools }]`：已启用、已连上、这一页的预设准用的服务器，按配置先后；`tools` 是启用的工具公名，排好序）。没挂 MCP 客户端是 `()`。`instructions`（`[#{ server, body, searched }]`：这一页的预设准用、给了 instructions 的服务器，`body` 里伪造框架的标签已转义，`searched` = 这一页模型看得到的 `search_tool` 结果命中过它）。自带 `mcp` 用 `host.history(#{ kind: "reminder", prefix: "<system-reminder>\n<mcp_servers" })` 还原模型眼里的清单，只发增减 |
| `diagnostics` | `total`、`files`（`[#{ path, problems: [#{ line, column, message, source }] }]`）：语言服务器这一次多报的错误，在 `agent/step-start` / `agent/turn-end` 里读。有插件 `host.provide("lspDiagnostics", #{ wait_ms: 1500 })` 才收集（自带的「代码检查」就是） |

`preset` 往下几份是自带策略插件拼上下文用的原料（内容由 Rust 渲染好、标签已中和）：想换写法就
`suppress` 掉内置 id，拿 `body` / `layers` 自己拼一条，放到想要的位置。

写错名字会抛错并列出有哪些。只读：要改状态调工具。

## 五个流程钩子

### `agent/pre-step` —— 拒掉一整轮

载荷 `#{ user, identity, main }`。

```rhai
host.on("agent/pre-step", |s| {
    if s.user.contains("别动生产") { #{ deny: "这一轮不接生产相关的活" } } else { () }
});
```

返回 `#{ deny: "理由" }`（或一个裸字符串）= 这一轮不开始。理由由循环写进
**正在开轮的那一页**的 system-reminder（子代理写进子会话，不进父会话），模型看得见为什么没跑。`()` = 没意见。

注意：用户那条消息**已经记进会话了**，拒绝只是不往下走。

### `system-prompt/assemble` —— 往系统提示加一段

载荷 `#{ tools }`：当前在册的工具名（字典序，含按需工具与 MCP 工具）。

```rhai
host.on("system-prompt/assemble", |p| {
    "本项目的约定：改动前先跑 cargo test -p dock-spine。"
});
```

返回字符串 = 加一段；`#{ sections, suppress }` 见上「效果 map」；`()` = 没意见。

- 字符串段进固定槽位（`ORDER_HOOKS`，id `hook:<插件id>`）；同 order 按 id 排 → 提示词字节稳定，前缀缓存不作废。
- 同一个 id 的段只写一次（第一次写赢）。
- 系统提示每轮开头拼一次，轮内只有换预设 / 换目录才重拼：别在这里放每步都变的东西（放 `agent/step-start`）。

### `tools/pre-execute` —— 拦一次工具调用

载荷 `#{ called, name, arguments, args, identity, main }`（`called` 是模型写的名字，
`name` 是改道后真正要跑的那个；`arguments` 是原始 JSON 文本，`args` 是解析好的 map，
直接 `c.args?.command`）。

```rhai
host.on("tools/pre-execute", |c| {
    if c.name == "bash" { #{ deny: "这个项目不让跑 shell" } }
    else if c.name == "write_file" { #{ rewrite: #{ name: "write_file", arguments: c.arguments } } }
    else { () }
});
```

| 返回 | 效果 |
| --- | --- |
| `()` | 没意见 |
| `#{ deny: "理由" }` | 拒绝这次调用，理由回到模型 |
| `#{ ask: "理由" }` | 要用户点头才跑：**自动批准、「始终允许」都不算数**，确认框里写着理由；拒了模型看到「权限被拒绝（插件要求确认：理由）」 |
| `#{ rewrite: #{ name, arguments } }` | 改道到另一颗工具（`arguments` 可以是字符串或 map） |

规矩：

- **拒绝是单调的**：先拒的赢，后来的处理器不能把它翻案。拒绝之后再改道无效。
  `ask` 也一样：第一个理由生效；任何处理器拒了，`ask` 就作废。
- 改道之后按**新名字**重过允许名单、权限门 —— 改道不能绕过门。
- 拒绝发生在权限门**之前**：脚本不让跑的东西，模型连问都不会问用户。

### `tools/execute` —— 事后改结果

载荷 `#{ name, call_id, arguments, args, content, is_error, identity, main }`：带着**这次调用的参数**，
判断「刚跑完的是哪条命令 / 改了哪个文件」不用在 pre-execute 里自己记一份。

```rhai
host.on("tools/execute", |r| {
    if r.name == "bash" && r.content.len() > 4000 { r.content.sub_string(0, 4000) + "…（已截断）" }
    else { () }
});
```

返回字符串 = 替换模型看到的内容；`()` = 不动。

判断「这条命令成没成」：`bash` 的命令退出码不为 0 时，正文开头是 `exit …`（例如
`exit exit status: 1`，被信号杀掉是 `exit signal: 9`），`is_error` 跟着是 `true`；退出码 0 时
`is_error` 是 `false`。别用 `content.contains("pytest")` 这类子串判断「跑了什么」——
`echo pytest` 也会命中；看 `r.args.command` 的命令词（`regex_is_match`，见 `http.md`）。

Rhai 没有 `slice`（字符串截取用 `sub_string(start, len)`）；写错函数名会在钩子里抛错，
这次结果就原样过去了（报错在哪看，见「全部钩子的规矩」）。

这是**事后**：工具已经跑过了，副作用已经发生，这里只改模型看到的那份文本。
改的是 `content`，改不了 `is_error`、图片和已经发生的事。所以脱敏之后 `is_error` 仍是工具原来的成败，两者可能对不上。

### `llm/stream` —— 改写采样输出

载荷 `#{ text, tool_calls }`（`tool_calls` 是工具名数组）。

```rhai
host.on("llm/stream", |o| {
    if o.text.contains("内部代号 XYZ") { o.text.replace("XYZ", "客户名") } else { () }
});
```

返回字符串 = 替换助手文本；`()` = 不动。改写发生在收尾之前，会盖掉已经流进会话的原文：界面、落盘和下一轮历史看到的都是改写后的文本。

只能改**输出**。请求那一侧（系统提示、历史、工具表）不在这个钩子里 ——
要改请求，用 `system-prompt/assemble` 那条路。

## 全部钩子的规矩

- 它们在回合里**同步**执行，会卡住采样直到返回；写短，别在里面 `host.call_tool`。
- **等的时间有上限**：一次钩子里问模型、调工具、发 HTTP 加起来最多等 60 秒（`agent/turn-end` 是 10 分钟，
  在那里跑验收用），到了就抛错，算插件出错。等用户点批准、回答问题的时间不算；用户按停止立刻中断，不算出错。
- 抛错或返回类型不对（数字、没有认得的键的 map）：回合照常，这个钩子当没意见；效果 map 里写错的单条条目跳过。
  **`tools/pre-execute` 例外**：守门的坏了不能当放行，会改东西的调用（平常要过权限门的）一律先问用户，
  自动批准也问；只读的照常。
- 出错看得见：`cordis_inspect id: "<id>"` 有 `callback error: 钩子 ×次数` 和报错原文；桌面端在输入框和插件页报警，
  终端在底栏。修好 reload 就清掉。
- 链由宿主往下传，脚本吞不掉；脚本也不能自己往会话里写，只能返回条目 / 文字由循环写入。
- 先后看槽位：`agent/step-start` 上内置的规约 5、记忆 7、待办 10、目标 20，脚本回字符串时是 50，回条目时自己定 `order`。`agent/turn-end` 上任何续跑票都排在记账票前面；同类里 order 小的赢（`tool-goal` 20，脚本默认 50）。要让内置的别出声，用 `suppress`，不用抢槽位。
- reload 换版或 `cordis_plugin disable` 会连监听一起摘掉。

## 实测踩过的坑

以下是在真实 dock（完整应用树 + 磁盘插件 autoload）上验出来的，写脚本前先看一遍：

- **插件明明写了却不生效**：多半是钩子在抛错（函数名写错、类型不匹配），先
  `cordis_inspect id: "<id>"` 看 `callback error`。字符串截取用 `sub_string(start, len)`，
  **Rhai 没有 `slice`**。
- **`tools/pre-execute` 对每颗工具都跑**，参数形状各不相同：先判 `c.name`，再取这颗才有的参数。
  直接写 `c.args.command.contains(…)`，轮到 `write_file` 时取到的是 `()`，一抛错就变成每次写文件都弹框。
- **钩子作用于所有工具结果**，包括 `cordis_inspect` 这类诊断工具。调试时先按
  `r.name` 缩小范围，否则你自己的诊断输出会被替换掉，看不出问题在哪。
- **改了源文件要再 reload**：reload 读的是那一刻的快照，之后的改动不会自己生效。
- **waterfall 链不能被掐断**：宿主插件的监听若不把控制权交给下一环，排在它后面的
  监听者（包括脚本钩子）全都拿不到这次结果 —— 表现同样是「钩子不生效」，而且不
  报错。
- **拒绝发生在权限门之前**：脚本拒掉的调用，用户连询问都看不到。改道之后按**新名字**
  重过允许名单、权限门，改道绕不过门。
- **子代理的回合也走这些钩子**：载荷里的 `main` 为 `false`。只想管主会话就判 `main`。
- **`agent/pre-step` 拒绝的是整轮**：用户那条消息已经记进会话了，拒绝只是不往下走，
  理由写进会话的 system-reminder，模型看得见为什么没跑。
