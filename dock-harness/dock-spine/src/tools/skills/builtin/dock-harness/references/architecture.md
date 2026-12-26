# Dock 是怎么实现的

读这份是为了：解释「你为什么会这样做 / 这段提醒从哪来」，判断一个需求该落在哪一层，
写插件钩子前知道它挂在一轮的哪个位置。代码是 Dock 源码（Rust，仓库 `P0lar1ght/Dockon`）的节选，
为了看清结构删掉了错误处理。

## 目录

1. 内核：插件树、具名服务、事件、waterfall
2. 一轮怎么跑（从用户一句话到收尾）
3. 模型每一步看到什么：系统提示、消息、工具表
4. 工具、权限门、能力档位
5. 页、会话、落盘
6. 预设与子代理怎么生效
7. 扩展点对照表（插件能挂哪儿）
8. 宿主：终端、桌面端、网关、命令行
9. 自查：看自己的上下文和插件

## 1. 内核：插件树、具名服务、事件、waterfall

Dock 的内核叫 Cordis（`cordis` crate）。整个进程是一个 `Context` 根，上面挂插件；插件互相不
import，**按名字**提供和取用服务：

```rust
pub fn user_edits() -> Plugin {
    // 插件 = 名字 + 依赖（inject）+ apply。依赖的服务都在了才跑 apply；依赖消失就卸载，回来再装。
    plugin("user-edits", Inject::new(), |ctx, _: &()| {
        let edits = UserEdits::default();
        ctx.provide(USER_EDITS, edits.clone())?;            // 提供一个具名服务 "user.edits"
        let handle = ctx.on_waterfall(STEP_START, move |start: StepStart, args| {
            let mut next = args.next::<StepStart>().unwrap_or(start); // 先让后面的人处理
            if let Some(body) = edits.take_reminder(&next.identity) {
                // 往这一步前排一条带 id 的条目；放哪、要不要重发由循环判
                next.put(ContextItem::tail("user-edits", ORDER_STEP_START_USER_EDITS, body));
            }
            next                                                     // 必须交回去，链不能吞
        })?;
        Ok(Some(handle)) // 返回的 Disposable 是这个插件的「副作用」，卸载时自动撤销
    })
}
```

几条不变式，Dock 的所有行为都建立在它们上面：

- **具名服务**：`"tools"`、`"sessions"`、`"agentPresets"`、`"subagents"`、`"llm"`……调用点
  `ctx.get` / `ctx.require` 现查，不把 `Arc` 关进长生命周期的闭包——提供者换了，用的人自动跟着换。
- **事件**：`ctx.emit` / `ctx.on`，单向通知（`session/event`、`job/finished`）。
- **waterfall**：一串可以改写载荷的处理器，每一环拿 `args.next()` 的结果再加工后交回。
  一轮里的扩展点都是 waterfall（见第 7 节）。
- **副作用可撤销**：监听、服务、子插件都登记成 effect；卸掉一个插件 = 世界回到它没挂过的样子。
  所以插件可以热装热卸（`cordis_plugin reload`）。
- **isolate**：`ctx.isolate("sessions")` 开一个只隔离这个名字的 realm，其余服务照旧落回根。
  分页、子代理都靠它：同一张工具表，但各自的会话、预设、能力档位。

## 2. 一轮怎么跑

`agent::runtime::grok_turn`，删繁就简：

```rust
async fn grok_turn(ctx: &Context, prompt: String) -> Result<TurnOutcome> {
    let sessions = ctx.require::<Sessions>(SESSIONS)?;
    sessions.append(LogEvent::User(prompt.clone().into()));
    // agent/pre-step：插件可以否决这一轮（用户的 UserPromptSubmit hooks 也在这里跑）
    if !ctx.waterfall(PRE_STEP, PreStep::new(prompt, true, sessions.identity()), ..).enter {
        return Err(Error::PreStepRejected);
    }
    let system = system_prompt.assemble_on(ctx);            // 系统提示：每轮拼一次
    loop {
        drain_parent_mailbox(ctx, &sessions);               // 子代理的回报 / 回合结束通知进来
        drain_steers(ctx, &sessions);                       // 用户在这一轮里插的话
        compact.maybe_auto(ctx).await?;                     // 到阈值就自动压缩
        // agent/step-start：各插件排带 id 的条目，循环对照历史决定发不发、放哪
        let (preamble, tail) = items::step_start(ctx, &sessions, steps);
        for r in preamble { sessions.insert_preamble(LogEvent::SystemReminder(r)); }
        for r in tail { sessions.append(LogEvent::SystemReminder(r)); }
        let output = llm.stream_on(ctx, PromptRequest {
            system: system.clone(),
            history: sessions.model_history(),             // Notice 等只给人看的事件被滤掉
            tools: tools.specs_for_model_on(ctx),          // 这一页模型的工具表
        }).await;
        match Sampled::of(output) {
            Sampled::Tools(calls) => run_tools(ctx, calls).await, // 见第 4 节
            Sampled::Reply(text) => {
                // agent/turn-end：插件投票「还不许收尾，接着干」（完成标准、/goal 就是这么做的）
                match turn_end_decision(ctx, &sessions, &text, rounds) {
                    Some(round) => { sessions.append(round.reminder()); continue; }
                    None => return Ok(TurnOutcome::Text(text)),
                }
            }
            Sampled::Empty => { /* 只有推理没交东西：补一条提醒重采，连续 3 次就停 */ }
        }
    }
}
```

要点：没有步数上限；原地打转（连着几步一模一样的调用）会先提醒、再停下（`agent::stationarity`）。
Esc / Stop 在每个采样边界检查。

## 3. 模型每一步看到什么

### 系统提示：只由预设决定，整份稳定

整份系统提示是 Dock **自带的 Rhai 插件** `system-prompt` 在 `system-prompt/assemble` 上拼的（源码在
`$DOCK_HOME/bundled/plugins/system-prompt/source.rhai`，基座正文就写在里面），**没有一段跟着 cwd 或轮次变**——
前缀缓存因此能跨会话命中：

| 段（id / 槽位） | 内容 |
| --- | --- |
| `base` | Dock 的基座：身份与不随预设变的工作底线，不点名工具 |
| `persona` 20 | 当前预设的 `persona`（`replace_prompt: true` 时整份替换，段名 `persona-replace`） |
| `collab` 22 | 预设声明的分组与共享状态（`<collaboration>` 段，见 `presets.md`） |
| `hook:<id>` 45 | 磁盘插件 `host.on("system-prompt/assemble")` 回字符串加的段 |

想换系统提示：在 `~/.dock/plugins/system-prompt/` 放一份同名插件盖住它（照着自带那份改）。

### 消息：会变的背景走 `<system-reminder>`，只追加不改写

每一步采样前跑 `agent/step-start`，各插件排**带 id 的上下文条目**（id、前导 / 尾部、槽位、正文、
`refresh`），循环对照模型看得到的历史统一决定发不发、放哪。**前导**（standing context）在会话还没发过
请求时插到第一句用户话**之前**，之后的版本追加在尾部；`changed` 的条目内容和历史里最近一份一样就不再发：

| 槽位 | id | 来源 |
| --- | --- | --- |
| 5 | `instructions` | 工程规约（`AGENTS.md`、`USER.md`，`<agents>` 包裹）——自带插件 `instructions` |
| 7 | `memory` | 长期记忆（各范围的 `MEMORY.md` 索引；记忆开着时）——自带插件 `memory`：先发完整的一份，之后只发变了的条目 |
| 8 | `user-edits` | 用户在 GUI 里改过的文件 |
| 9 | `mcp-apps.*` | MCP App 界面交给模型的状态 |
| 10 | `todo.*` | 待办（`todo_write`）该更新了的提醒 |
| 11 / 12 | `skills.*` / `workflows.*` | 技能目录 / 工作流目录（`.listing`），目录之后才可用的另发增量（`.added`）——自带插件 `listings` |
| 13 | `subagents.*` | 子代理名册（这一页叫得动 `task` 时）、同组组员名册——自带插件 `roster`；到点汇报 |
| 14 | `chat.projects` | 日常聊天页的背景——自带插件 `chat` |
| 15 / 16 | `mcp.catalog` / `mcp.instructions` | 连着的 MCP 服务器和工具公名（主会话；先发完整的一份，之后只发增减）、`search_tool` 命中的服务器的 instructions 全文——自带插件 `mcp` |
| 20 | `goal.checkin` | `/goal` 目标自查 |
| 50 | `plugin:<id>` | 磁盘插件回字符串时 |

标「自带插件」的是 `$DOCK_HOME/bundled/plugins/<id>/source.rhai`：内容由 Rust 渲染、经 `host.view` 交给脚本，
放哪、怎么重发写在脚本里。模型已经看到的历史用 `host.history`，不在视图里。任何插件都能按 id `suppress` 掉一条换自己的，或放同名插件整颗盖住。

用户敲 `/<技能>` 时技能正文也作为一条 `<system-reminder>` 进来（`<skill name=…>` 包裹）。

### 工具表：一张表，按这一页过滤

全进程只有一张 `"tools"` 表。`Tools::specs_for_model_on(page)` 每一步按这一页现算，过滤顺序：

1. **能力档位**（`"capability"`，见第 4 节）挡掉档位外的。
2. **预设的允许名单**（`tools`）挡掉名单外的；MCP 与动态包绕过名单，但受 `mcp_servers` / `plugins` 管。
3. **按需**（`on_demand_tools`、MCP、动态包）不进表，只在 `search_tool` 的描述末尾列名字，
   用 `search_tool` 查到 schema 后经 `use_tool` 调；`resident_tools` 把它们拉回常驻。
4. 排序：到处都允许的排前面，子代理那张表因此是主会话那张的真前缀（缓存友好）。

## 4. 工具、权限门、能力档位

注册一颗工具（Rust 插件的写法；Rhai 插件用 `host.register_tool`，见 `plugins/host-api.md`）：

```rust
let tools = ctx.require::<Tools>(TOOLS)?;
let body: ToolBody = Arc::new(|call| Box::pin(async move { ask_user(call).await }));
own_registered(ctx, vec![tools.register(
    ToolSpec { name: "ask_user_question".into(), description: …, parameters_json: … },
    body,
)?])?; // 登记的 Disposable 归这个插件：插件卸了，工具跟着撤
```

工具体捕获的是根，**执行时**用 `exec_ctx()` 找发起调用的那一页（它的会话、提问队列、权限）。

一次调用依次经过：

1. 入站检查：在不在这一页的工具集里（能力档位、允许名单）。
2. `tools/pre-execute` waterfall：插件可以 `deny` / `ask`（要用户点头）/ 改写参数或改道。
   改道后再查一次名单——插件不能替模型越界。
3. 权限门（`"permissions"`，每页一份）。三档，`Shift+Tab` 切：
   - **询问**：会改东西的命令要用户批准；只读命令（`ls`、`rg`、`git status`…）直接跑。
   - **智能授权**：固定规则先判（只读命令、项目里的编辑放行；硬清单上的——碰 `~/.ssh` / `.env`、
     派任务到别的项目等——一定问人），拿不准的交给判断模型，它也拿不准就问人。
   - **始终允许**：直接放行。
   「始终允许 / 始终拒绝」点过的某类调用，在哪一档都照旧算数。
4. 执行，结果进 `tools/execute` waterfall（只能改结果，事情已经发生了）。

**能力档位**（`CapabilityMode`）：`read-only` / `read-write` / `execute` / `all`。只读档也给 `bash`，
但只放行只读命令。工作流的 `capability_mode`、预设的 `read_only` 角色、组员被兄弟叫醒的那一轮
（取两边交集）都落在这里。

## 5. 页、会话、落盘

- **页**（tab）：终端里的分页、桌面端的每个会话都是一页。`PER_TAB_SERVICES` 里的名字每页一份
  （会话、轮次、agent 循环、预设、设置、权限、提问队列、目标、待办……），工具表、模型连接、MCP 共用。
- 页的身份：`main`、`main#2`……子代理是 `agent-<随机>`。
- 落盘：`$DOCK_HOME/sessions/<项目>/<会话 id>/` 下 `meta.json` + `chat_history.jsonl`；
  子代理在同目录 `subagents/<agent-id>/`。`/resume`、桌面端侧栏都从这里读。
- 压缩：上下文到窗口的阈值（默认 85%）自动压成结构化摘要；`/compact` 手动。

## 6. 预设与子代理怎么生效

- `"agentPresets"` 每页一份：内置 < `~/.dock/presets/<id>/` < `<项目>/.dock/presets/<id>/`，
  每次用到都现读盘（会话里写的预设下一次就生效）。它决定系统提示的人设段、工具表的允许名单、
  技能 / MCP / 插件 / hooks 的范围、`task` 能派的角色。
- `task` 派子代理：`isolate("sessions").isolate("turn").isolate("agentPresets")` 开一个孩子，
  装上**角色的那份预设**（继承所属预设的范围、分组、共享状态），后台跑。孩子不能再派孩子
  （`MAX_SUBAGENT_DEPTH = 1`），看不到父会话的对话。来回说话、组员互发、能力档位见 `subagents.md`。
- 工作流里的 `agent()` 也是同一套孩子，只是由脚本而不是模型来派。

## 7. 扩展点对照表

| 想在什么时候做什么 | Rust 里的扩展点 | Rhai 插件里 |
| --- | --- | --- |
| 拒掉这一轮 | `agent/pre-step` | `host.on("agent/pre-step", …)`（磁盘插件） |
| 改系统提示 | `system-prompt/assemble` | 同名（磁盘插件） |
| 每步前插提醒 | `agent/step-start` | 同名，任何插件 |
| 一步收尾后：提醒 / 停下（卡住了） | `agent/step-end` | 同名，任何插件 |
| 不许收尾、接着干 | `agent/turn-end` | 同名，任何插件 |
| 拦 / 要确认 / 改写工具调用 | `tools/pre-execute` | 同名（磁盘插件） |
| 改工具结果 | `tools/execute` | 同名（磁盘插件） |
| 改模型流 | `llm/stream` | 同名（磁盘插件） |
| 观察会话 | `session/event`、`session/entry` | 同名，任何插件 |
| 新工具 / 斜杠 / 面板 / 状态栏 / 设置卡 / 回答下的卡片 | `"tools"` `"slash"` `"tui.slots"` … | `host.register_*`（`plugins/ui.md`） |

细节、载荷字段、返回值约定在 `plugins/hooks.md`。

## 8. 宿主

- **终端（TUI）**：`dock`。斜杠命令、快捷键见 `usage.md`。
- **桌面端（GUI）**：Tauri 应用，拉起 `dock serve`，经回环网关的 `dock.1` 协议（WebSocket JSON-RPC）
  驱动多个会话；侧栏有预设、记忆、定时任务、插件、设置等整页。
- **远程**：`dock serve --remote` 只绑回环，靠设备令牌（`dock device add`）+ 反向代理 / Tailscale。
- **命令行**：`dock init` / `doctor` / `upgrade` / `schedule` / `device` / `check`。
  `dock check plugin|workflow|preset` 用 Dock 自己的规则离线检查扩展（本技能的 `scripts/check.sh` 就是调它）。

## 9. 自查

- `/context`：这一页上下文按系统提示 / 消息 / 工具定义 / 技能 / 工作流 / MCP 拆开，点开看原文。
- 桌面端「Agent 预设」页的概览：任何预设（含没保存的改动）**第一次采样的完整请求**，也能看某个
  子代理被派活时收到什么；还有按配置画的主 / 子代理协作图。
- `cordis_inspect`：插件概览、某个插件登记了什么、最近的错误；`what: "events"` / `"services"` 看
  能挂的事件和够得着的服务。
- `/hooks`：这个项目生效的 command hooks。`/cordis`：插件目录与状态。
