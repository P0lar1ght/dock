# 子代理

> 属于 [TOOLS.md](../../TOOLS.md) 的一部分。改这一块只需要读本文件。

## `tool-task`

- **ctx**：`"subagents"` + `"tools"`
- **模型工具**：`task` `send_message`；`list_agents` `interrupt_agent`（`code` / `cordis` 的 `on_demand_tools` 里按需；`warden` 不写，常驻）

Grok `ChannelBackend` + coordinator actor；dock `ChildRunner` isolate `"sessions"`+`"turn"`+`"agentPresets"`。提供 named `"subagents"`。**只有一个 spawn 工具**：`task`。`subagent_type` = 当前模式 `agents/<id>.yml` 角色 id（模型侧参数 enum 即这份名册）。名册正文（角色 id、显示名、说明、写路径、`reload_roster` 用法）走 `agent/step-start` 的 `<system-reminder>`（槽位 `ORDER_STEP_START_ROSTER=13`），只在这一页叫得动 `task` 时发；工具 description 与 schema 保持静态（schema 只带 enum）。参数只有 prompt / description / subagent_type / context / run_in_background / resume_from / reload_roster / team；`cwd` / `isolation` / `model` 已删（dock 不实现，别再加回来当摆设）。子代理**每轮结束**都会 park idle 并把回合结束推到父级（`<system-reminder>`，本轮没给父级发过消息时带上回合正文）；前台 spawn 内联拿到结果时会消费掉自己那条通知。

**出生方式（fork，docs/SUBAGENT-FORK.md 第 2 节）**：`subagent_type` 的 enum 第一项是 `self`（分出自己：沿用这一页的预设、系统提示、工具表、模型），名册空着也有；`context` 是 `fork`（带上这一页到此刻的整段对话）或 `empty`（空白起步，只有 `prompt`），不写时 `self` 是 fork、角色是 empty（就是原来的派发）。
- **前缀不动**：`self` 或角色 + fork 时，派活那一刻从发起调用的那一页拍下它**最近一次请求实际发出**的系统提示、工具表和历史（`Sessions::fork_head`，后台排队稍后才跑也不变）；子代理一生都用这份系统提示和工具表（`Sessions::set_fixed_head`，不再自己拼），fork 时历史就是那次请求带的那几条，后面才是分支任务——请求前缀和父会话逐字节一致，上游前缀缓存才命中。前缀锁住（`Sessions::lock_prefix`）后前导提醒只追加在尾部，不往抄来的前缀中间插。
- **预设叠加**（角色 + `context: fork`）：系统提示和工具表照抄父会话，角色的人设与可用工具以 `Role overlay` 系统提醒追加在历史后面；角色工具集外的工具 schema 里看得见，执行时由角色那份预设挡掉（`Tools::outside_allowlist`），硬约束不靠模型自觉。
- **独立会话**（`detach: true`，只对 `self`）：先过权限门（`request_strict`，自动批准不算数）让用户点头，再分出一个平级的新会话（`tools/task/detach.rs` 的 `spawn_independent`）：fork 带这一页最近一次请求的历史并冻结那次的系统提示和工具表（首轮前缀和这一页逐字节一致）、empty 空白起步，用这一页此刻的预设和工作目录，来源记成模型分的、没有 owner，第一条消息说明不用交回再接任务。不交回结果，用户在它的页面里接着推进。
- **升格**（`promote: "<agent_id>"`）：把这一页派的一个停下的子代理转成独立会话（`detach::promote`），模型提议的先过权限门；用户在界面上点走网关 `subagent/promote`。新会话带它的对话，原来是角色的叠加角色说明；来源另记 `from` / `promoted`，子代理那边记 `promoted_to`、`owner` 清掉、收掉；在跑的、转过的不让转。
- **工作区**（[7.4](../SUBAGENT-FORK.md)）：子代理（角色解析完后）和独立会话（开页前）先过 `session/spawn` waterfall 问策略。内置插件 `workspace`（`$DOCK_HOME/bundled/plugins/workspace/`）的默认：git 项目里能写的隔离进自己的工作树（`$DOCK_HOME/worktrees/` 下，分支 `dock/…`，带上父会话没提交的改动），只读的共用目录，非 git 能写的共用并提醒。隔离的子代理每轮结束时结果后面带 `[worktree]` 一段（分支、改动统计、合回命令），不自动合回；收掉 / 会话删掉时没改动或已经合回的树删掉，还有没合的留着。
- **压缩**（P4）：fork 不在分出前替它压缩，子代理带着整段对话起步，到了自动压缩门槛自己压（窗口跟父会话的走，摘要请求带冻结的系统提示，前缀缓存照样命中）。
- **到点提醒**（P4）：子代理一轮里步数 / 用时 / token 过了预设 `subagents.checkin` 的间隔（默认 30 步 / 10 分钟 / 100 万），`agent/step-start` 上追加一条 `Check-in` 提醒，要它先 `send_message` 汇报进展、没做完接着做、做完补上剩下的；不停它。嵌套深度看发起页预设的 `subagents.max_depth`（默认 1）。见 [agent-presets](agent-presets.md)「子代理规矩」。
- **限制**：fork 不能和 `resume_from` 一起用；这一页还没发出过请求（没有可抄的头）时 fork 回错，换角色 + `context: empty`。`self` 分支复活时用这一页此刻的请求头，对话从它自己的记录接上。界面上 `self` 的角色名显示「分支」。来源记成 `context: fork|empty`、`agent: self|<角色>`（见 [P1 血缘](../SUBAGENT-FORK.md)）。

**子代理不是作业**：`kill_task` 只看后台命令，列不出、处置不了子代理。子代理只走 `send_message` / `list_agents` / `interrupt_agent`，结果靠回合结束通知送达，不轮询。整个撤掉一个子代理是用户的事（TUI `/tasks` 里 `x`，走 `Subagents::kill`），或随会话 Stop / 结束。

**回收**：普通角色跑完一轮 park idle，**空闲满 15 分钟**就被回收——`list_agents` 不再列它，`send_message` 报 `is done; message was not delivered`，但对话还在盘上，`task`（`resume_from: "<agent_id>"`）能把它复活接着聊。要整场会话都留着的角色，在 `agents/<id>.yml` 写 `keep_alive: true`（内置 `warden` 的 `观` 默认开着，见 [agent-presets](agent-presets.md)「常驻角色」）。常驻孩子不回收，所以**同一页最多 8 个**：超出的按普通孩子算。

**校验用发起调用的那一页**：名册校验跑在协调器的后台 task 里，task-local 的执行 ctx 到不了那儿，所以校验请求带着**发起调用的那一页**的 ctx 过去——第 2 页切了模式，角色表就是第 2 页那份（`agent/presets.rs` 的 `AgentPresets` 每页一份），不是根上那份。

**`send_message({agent_id, message})` 方向中立**：父子拿同一份定义（`report` 已并入）。服务层按调用方会话身份（`Tools::execute_on` 递下来的 exec ctx）授权**相邻的一条边**：父（`main` / `main#2`）只能发给自己启动的直接子，子只能发给启动它的会话（槽位上记的 `parent`）；同组组员之间那一条另算（见下「组员互发」）；别的兄弟、别的分页、自己一律拒绝。没有优先级参数：目标在跑就在它下一步边界读到（`drain_parent_mailbox` 在子代理的每一步开头取走队列，包成 `Agent <parent> sent a message:`），idle 就开下一轮。子→父的消息进父信箱；workflow 的孩子进 run 自己的队列（见 [workflow](workflow.md)）。`interrupt_agent` 只停调用方自己的孩子；`list_agents` 列自己的孩子，组员还会列出同组兄弟（见下「组员互发」）。父信箱按会话分账（见下「父信箱按页」）。旧参数名 `subagent_id` 继续收。TUI 框底输入 / 网关 `subagent/send` 是用户在说话，不走相邻授权，用 urgent：孩子在跑就作为**插话**进它自己会话的收件箱（`Sessions::push_steer`），在下一个步骤边界并进这一轮，不取消、不另起一轮，前台 bash 转后台让路（同主会话的插话）；这一轮收尾后才到的，作为下一轮的开头。idle 就开下一轮。

`send_message` 在能力档位里归元工具（所有档位放行）：只读子代理也得能回话。受限子代理派不出孙代理；兄弟之间只有同组才能互发，而组员叫醒的那一轮按两边能力档位的交集跑（见下），所以放开仍然安全。用户自己写的 `agents/<type>.yml` 里还列着 `report` 的，按 `send_message` 的别名放行。

**组员互发**（参考 Codex v2 的 `send_message` / `followup_task` 与 Claude Code agent teams 的信箱）：
- **分组显式声明**：`task` 时给 `team`（最长 40 字），同一父级、同一组的孩子之间才能 `send_message`。不按「同一个父级」推断。组名写进 `subagent.json`（`team`，没分组不写），复活时接回原组。
- **预设里声明的组自动入**：预设 `teams` 里列了这个角色（见 [agent-presets](agent-presets.md)「分组与共享状态」），`task` 不传 `team` 就进那一组；传了别的组回错。没声明的角色照旧只认参数。
- **默认不叫醒**：对方在跑，下一步读到（包成 `Agent <发件组员> sent a message:`）；对方闲着，收着不开轮，等它下一轮开跑时排在开头（或被别人叫起来后下一步读到）。`wake: true` 才开新一轮。
- **按交集跑**：组员挂一份自己的 `"capability"`，平时就是它自己那一档：只读角色为 `ReadOnly`，否则按角色工具集算最窄一档（`CapabilityMode::covering`），再压上委派收窄。所以只读组员连父级开的那一轮也拿不到只有 `All` 才放行的 MCP / 动态包工具（不在组里的孩子没收窄时不挂这一项）。被组员叫醒的那一轮临时设成「它自己那一档 ∩ 发件组员那一档」，跑完还原。能写的叫醒只读的，这一轮仍只读；只读的叫不动能写的去写。设不上就不跑这一轮（失败，不带原档位去跑）；还原失败记日志，停在更窄的那一档，下一轮开头再设一次。
- **防来回停不下**：父级不插话时一组最多互发 24 条（`TEAM_HOP_LIMIT`），到了就拒，让它先回报父级。父级给组员发一句、或用户开新的一轮，从头计数。发给预设声明的枢纽（`hub`）不计数：组员 → 枢纽是单向汇报，转不成圈；圈里总有一条从枢纽发出去或组员之间直发的，那些照数（`ChildStore::is_declared_hub`）。
- **Stop 之后叫不醒**：Stop / 换会话关上这一页的组员叫醒，清掉收着没送的组员消息；用户开下一轮（`open_admission_for`）才放开。不叫醒的发话照收。
- **回合结束照常叫醒父级**：组员不走 #166 的「回报过就不叫醒」——组里互相等着时谁都不会再找父级，不叫醒就静默挂住。
- **父级看得见、模型看不见**：每条组员互发在派它们的那一页记一条 `Notice`（`NoticeKind::AgentMessage`，`body` = `<from>\n<to>\n<正文>`），落盘跟着父会话。父级的模型看不到（它靠回合结束通知拿结果）；网关投成带 `to` 的 `item/agent_message`，不开轮，主会话闲着时挂在最近那一轮上；GUI 画成「from → @to」，排在那一轮回复后面。
- **名册**：组员每一步看一份同组名册（`<system-reminder>` 开头 `# 同组子代理`，组员变了才重注）；`list_agents` 在自己的孩子后面列出 `teammates (team …)`。

**「做完要回报」写进子代理的初始任务**（`format::append_reply_instruction`，带 JSON 编码的父级 id），不进人设、不进工具描述、也不再每轮追加提醒：人设和工具排在请求头里，子代理专属的一段会让它的请求头和父级分叉；工具描述只在模型已经想到那颗工具时才起作用。角色的工具集里没有 `send_message` 时不写这段。

**父信箱按页**：子代理的回话与回合结束通知记在启动它的会话（`ChildSlot::parent`，`main` / `main#N`）名下。
- 每页的循环只取自己的（`Subagents::has_parent_notices(page)` / `drain_parent_notices(page)`）。
- 唤醒也按页（`parent_wake(page)`）：共用一个 `Notify` 时许可会被别的页吃掉。
- 分页派的孩子不再落到第 1 页，第 1 页也不会拿别页孩子的回报开一轮。
- workflow 的收尾通知仍交给 drain 循环所在的第 1 页（workflow 还没按页挂）。
- 页关掉（会话 actor dispose）时 `forget_parent`：丢掉那一页的唤醒和送不到的通知。
- 回合结束通知在「这一轮已回报、没失败、没被取消」时不叫醒父级（#166），照样留在信箱里，
  父级下一次采样带上；没回报（通知带回合正文）、回报后失败或被取消的照旧叫醒。

**给宿主的事件**：子代理的会话不发 `session/event`，改发 `session/child-event`（`ChildLogEvent`）；
出现或状态变了发 `subagent/changed`（`SubagentChanged { id }`）。
`SubagentSnap` 带：
- `parent`（启动它的会话身份）、`tool_call_id`（派它的 `task` 调用）；
- `failed`（最近一轮以失败收尾，含模型请求出错）、`settled_at`（停下的时刻，`elapsed()` 算到这里）。
网关据此投影 `subagent/*`（见 `dock-surfaces/dock-gateway/README.md`「子代理」）。

**权限**：子代理不另起权限队列，用派它那一页的 `"permissions"`（「始终允许」共用）。
- 审批档位默认跟这一页走；`Permissions::set_agent_mode(agent_id, Some(mode))` 可以单独设，盖过页的
  （网关 `subagent/approval/set`，GUI 子代理面板输入框上的「审批」胶囊）。只在内存里。
- `PermissionPrompt::agent_id` 记是哪个子代理发的：展示用，也用来查它单独设的档位。
- 只读角色（explore / plan）的非只读 bash：「始终允许」不算；落在自动批准上（单独设的或跟页的）
  直接拒、不弹，别的情况一定要人点头。
- 把一个子代理切到自动批准时，它已经排着的请求一并处理掉（普通的放行、只读的拒绝）。

id 参数一族一个名字：子代理这族（`send_message` / `interrupt_agent`，以及 `task` 返回的 `agent_id:`）叫 `agent_id`，作业那族叫 `job_id`。parent session id 是发起调用那一页的身份（`main` / `main#N`），所以用户 Stop / 新会话会取消本页在跑的子代理（含被 `send_message` 叫起来的后续轮），下一次 prompt 重新开放准入；这一页换了会话（`/new`、`/resume`、网关换线程）时，旧会话的子代理从页上脱离，新会话的 `list_agents` / `send_message` 看不到它们，回到原会话可按同一 id 接着聊
