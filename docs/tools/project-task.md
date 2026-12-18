# 派任务到项目

> 属于 [TOOLS.md](../../TOOLS.md) 的一部分。改这一块只需要读本文件。

## `tool-project-task`

- **ctx**：→ `"tools"`（live `"tabs"` `"subagents"` `"roster"`）
- **模型工具**：`project_task`（`master` 预设常驻；`code` 不再带它——派活统一由 Master 做）
- **源码**：`dock-orchestration/dock-orchestrator/src/project_task.rs`（跨会话的能力归 Orchestration；由 `dock-cli` 挂，`install_app` 不含）
- **认项目 / 聊天背景**：spine 的 `session/projects.rs`、`session/chat.rs`（`host.view("chat")`）
- **权限键**：工具登记时自带（`Tools::register_with_permission`），按项目分

日常聊天（不选项目的会话）是想清楚之前的头脑风暴入口。
想清楚之后，聊天里的 agent 用 `project_task` 让某个项目真的动手。
开出来的是那个项目下的一份**普通会话**：落盘、进侧栏、用户能点进去接着聊。
不是子代理：不归派活的会话管（没有 owner），`send_message` / `list_agents` 管不到它；
但来源照记（`lineage`：父会话 = 派活那段，`by: model`，`task` = 这次调用的 id），Spatial / 侧栏按它连线。

### 参数

| 参数 | 说明 |
|---|---|
| `list` | `true` = 不发任务，列出最近的会话（按项目、新到旧，每个项目最多 8 个、一共 40 个）：thread_id、在跑 / 排着消息 / 开着闲着 / 关着、多久前、是不是你派的、最后一句。只读，不过权限门 |
| `prompt` | 任务。那边没有这段聊天的上下文，要写成自成一体的简报（`list` 时不用） |
| `project` | 项目名或目录。名字按名册里用过 Dock 的目录的文件夹名匹配（不分大小写）；也可以给绝对路径 / `~/`。`list` 时 = 只列这个项目 |
| `title` | 新会话的标题（侧栏显示） |
| `preset` | 新会话的预设 id，按那个项目找（项目层预设也认）；不给就继承 |
| `thread_id` | 发进一个已有的会话（`list` 里的、或之前派过的），不开新的；这时 `project` 可以不给 |

- 名字匹配不到：报错并列出认识的项目（最多 20 个，新到旧）。
- 同名的有几个：报错列出路径，让模型用绝对路径。
- 日常聊天自己的目录（`$DOCK_HOME/chats/*`）不算项目；`/`、家目录太宽，拒。
- `thread_id` 那个会话还在跑（或有排队的消息）：拒，等结果回来再发。
- 关着的会话按名册开回来；开着的直接用那一页。
- 不能派给自己所在的会话。

### 怎么跑

1. 从**派活那一页**继承模型、权限档位、预设开新页（`Tabs::open_new_session_from`）。
   - 不是终端当前页：GUI 里聊天页不一定是终端看着的那页。
   - 开页发 `tabs/page-opened`，网关照 `thread/open` 纳入投影，GUI 侧栏出现这个会话。
2. 给那条提问挂一段提醒（`arm_user_addon`）：从哪个会话派来的、做完要写能单独读懂的结论。
3. 记下这一页（按页身份 `main#N`），再 `submit`。调用马上返回：

   ```
   已在项目 dock 开了新会话，任务已发出。
   project: /Users/me/dock
   thread_id: <会话 id>
   …
   ```

   `project:` / `thread_id:` 两行是给桌面端工具卡认的，改格式要同步 GUI。
4. 那一页的 `session/turn-end` 到了（跑完 / 出错 / 被停下），或那一页被关掉（`tabs/page-closed`）：
   - 取这一轮（提问之后）最后一条有正文的回复，超过 12000 字截断并说明。
   - 通知进派活那段会话的信箱（和后台任务、子代理回报同一个），主会话页闲着就叫醒。
   - 通知跟着会话走（同后台任务）：那段会话眼下哪一页都没显示，就替它收着，回到某一页再送。
   - 每次派活只回报一次：之后用户在项目会话里自己接着聊，不再往聊天里送。

### 日常聊天里的背景提醒

- 只在日常聊天的页（`$DOCK_HOME/chats/*`）、主会话、这一页叫得到 `project_task` 时发。
- `agent/step-start` 的 preamble（槽位 14，名册之后、目标之前），一段会话只发一次（以「这是日常聊天」开头认）。
- 内容：这里没有项目；要在项目里动手用 `project_task`（先 `list` 看各项目在干嘛，有合适的会话就接着说）；列出认识的项目。
- 不变的那部分（Master 的职责、怎么派、怎么汇总）在 `master` 预设的人设里；这段只放会变的（这段聊天的目录、认识哪些项目）。
- 为什么要它：实测没有它时模型不知道这颗按需工具，直接拿 `bash` 跨目录去动别的项目。

### 权限

- **派活本身**过权限门，键按项目记：`project_task:<项目目录>`（工具登记时自带，`Tools::register_with_permission`）。
- **`list`** 只读，不过门（权限函数回 `None`）；沙箱要问、插件要求确认时照样问。
  - 摘要：项目、开新会话还是接着说、任务首 300 字。
  - 对一个项目「始终允许」不覆盖别的项目。
  - 智能授权下归硬清单（「派任务到别的项目」），一定问人。
  - 项目解析不出来时按工具名 `project_task` 问（执行时反正会报错）。
- **开出来的会话**里改文件、跑命令照它自己的权限门走，档位继承派活那一页。
  - 要批的请求出现在那个会话上；GUI 侧栏 / 通知菜单本来就会提示别的会话在等批准。
- 能力档位：`Execute`（同 `task`）。

### 桌面端

- `project_task` 的工具卡（`dock-gui/src/features/project-task/`）：
  - 标题行下面一行：项目名、会话标题、状态（在跑 / 等你批准 / 跑完了）。
  - 点「打开」切到那个会话（`FeatureHost.openThread`）。
- 结果通知是一条系统提醒，照常画在聊天里。

### 测试

- 单元：`cargo test -p dock-orchestrator project_task`（通知正文、只取这一轮的回复、权限键）；
  项目解析在 `cargo test -p dock-spine projects`；只读调用不过门在 `cargo test -p dock-spine read_only_calls_without_asking`。
- 端到端：`cargo test -p dock-cli --test tabs -- project_task`。
  - 聊天页派活 → 项目目录开新页、继承档位、记来源 → 回复回到聊天页并叫醒；接着说进同一份、不改来源；
    `list` 列出刚派的会话并标「你派的」、不列自己；派给自己被拒。

### 没做的

- 来源的标签在 GUI 里还是通用的「模型分出 · 空白」，没区分 `task` 和 `project_task`。
- 不支持一次派到多个项目；要多个就调多次（异步，可以并行）。
