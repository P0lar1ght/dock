# Agent 预设与名册

> 属于 [TOOLS.md](../../TOOLS.md) 的一部分。改这一块只需要读本文件。

## `agent-presets`

- **ctx**：`"agentPresets"`
- **模型工具**：—

人设追加进系统提示时包在 `<agent-preset>` 里，不再写 `# Agent 预设：名字`。`minimal` 的 `replace_prompt` 关闭，base 仍在。

组装 Agent：YAML 定义人设 + 工具允许名单，运行时只过滤 live `"tools"`。**正在运行的动态包**用 `Tools::register_dynamic` 登记的 extra 工具、以及 **已开启的 MCP 工具**（`register_mcp`，公名 `mcp_{server}__{tool}`，经 `use_tool` 调度）会穿过允许名单。层：crate `presets/<id>/agent.yml` + `agents/*.yml` < `~/.dock/presets` < 项目 `.dock/presets`。仍可读旧 `<id>.yml`（目录优先）。加一个目录就是一个 Agent。内置 `code` / `minimal` / `cordis` / `warden`（守望）/ `master`（Master）。`code`/`cordis` 的 `agents/` 名册是 `general-purpose` / `explore` / `plan`（项目层可加，如 `.dock/presets/创造/agents/review.yml` 叠到 `cordis`）；`warden` 是 `岑` `锁` `甲` `乙` `丙` `衡` `验` `观` `突击`（不要用拼音 id）。发给模型的 `task` 把 `subagent_type` 收成当前名册 enum。名册本身（角色 id + 显示名 + **角色说明** + 写路径 + `reload_roster` 用法）走历史 `<system-reminder>`（`agent/step-start` 槽位 `ORDER_STEP_START_ROSTER=13`，`task` 这一页叫得动才发），工具 description 保持静态。**系统提示不再有名册段**（`ORDER_ROSTER` 已撤掉）。省略 `tools` = 全部已注册工具。`agent.yml` 可选 `icon`（客户端图标名，lucide 名如 `rocket`；TUI 不用）。新建模式默认写**当前工作区** `.dock/presets/<id>/agent.yml`（`/preset` n/d 有项目层时落到这里；名册 reminder 注入 `.dock/presets` 与 `.dock/presets/<模式>/agents`，不用绝对 `{cwd}`；id 必须 `[a-z0-9][a-z0-9-]*`，汉字目录只叠内置）。新建子代理默认写 `.dock/presets/<当前模式 id>/agents/<type>.yml`。空名册仍注入这两处路径。只有用户明确要求保存到全局才写 `~/.dock/presets/`。写完人设后 `task` 校验立刻重读；本轮刚写完时用 `task`（`reload_roster: true`）刷新 enum。新建模式写完后用 `/preset` 应用该 id。改 crate `presets/` 要重新编译

**`master`（Master）**：不绑项目的全局会话（日常聊天 + 总控合一），和目录绑定（`session/chat.rs` 的 `bound_preset`）：`$DOCK_HOME/chats/*` 下新开的会话一律 Master（网关 `thread/start { chat: true }` 点名了别的也照 Master 开），只能用 Master；项目里的会话不能用 Master，从 Master 那一页继承来的（派活、定时任务新开）换回默认 `code`；恢复旧会话照它记下的预设。`project_task` 常驻，子代理名册沿用 `code` 的三个角色。

### 按需工具（`on_demand_tools`）

- 哪些工具常驻、哪些按需，**只看预设 YAML**；改它不用改代码。
- 预设 `agent.yml` 与子代理 `agents/<id>.yml` 都可以写，写法同 `resident_tools`：

  ```yaml
  on_demand_tools:
    - scheduler_*             # 以 * 结尾 = 前缀
    - workflow                # 全名
  ```

- 作用：列在这里的工具不进模型工具表，模型只在 `search_tool` 描述末尾的
  「Built-in on-demand tools: …」里看到名字，用时按精确名搜一次拿 schema，再经 `use_tool` 调。
  - 名单按**这一页**实际藏起来、又在允许名单里的本地工具生成（`Tools::specs_for_model_on`）。
- 不写 / `[]` = 全部常驻（MCP 与动态包照旧藏着）。
- 子代理角色不写就继承所属预设的（`task` 开子代理时补上）。
- 用户 / 项目层覆盖内置预设而没写这一项：沿用内置的名单。要全部常驻写 `[]`。
- 新建预设（GUI「新建」、TUI `n`）从 `code` 的名单抄一份写进自己的 YAML，
  另补 `code` 不准的 `scheduler_*` / `cordis_*`（新预设什么工具都准）。
- 允许名单外的工具写进来也叫不动：不藏、不列、`search_tool` 也不搜出来。
- `resident_tools` 优先：两边都命中时常驻。
- 守卫（代码里，不可配）：
  - `search_tool` / `use_tool` 不能写进来（`search_*`、`use_*` 这种会盖住它们的前缀也不行）。
  - 这一页的工具表上没有 `use_tool`（只读档子代理、`minimal`、`/btw`）时名单不生效：藏起来就等于拿走。
  - 坏掉的预设不藏任何东西。
- 内置：`code` / `cordis` 写了低频工具（workflow / kill_task / list_agents / interrupt_agent /
  monitor / update_goal / lsp；`cordis` 另有 cordis_*）；`warden` 不写，它的调度工具全部常驻。
- 判断标准：低频，而且不是只读子代理离不开的（`web_*`、`memory_*`、`send_message` 留常驻）。
- 核对：`cargo test -p dock-spine --test round -- search_tool_names_every_builtin_on_demand_tool`。

### 常驻工具（`resident_tools`）

- 预设 `agent.yml` 与子代理 `agents/<id>.yml` 都可以写：

  ```yaml
  resident_tools:
    - mcp_browser__*          # 以 * 结尾 = 前缀
    - lsp                     # 全名
  ```

- 作用：本来藏在 `search_tool` 后面的工具直接进模型工具表（`specs_for_model`）。
  - 覆盖 MCP、按需本地工具（`on_demand_tools` 或第三方 `register_deferred`）、运行中的动态包。
- MCP 与动态包本来就绕过允许名单，命中就上表。
- 按需本地工具仍要在 `tools` 允许名单里，常驻不会把名单外的工具带进来。
- 子代理能力档位照样挡（只读档看得到 `mcp_browser__browser_snapshot`，看不到 `…_click`）。
- 坏掉的预设不常驻任何东西。
- 不收单独的 `*`（等于把整个按需目录塞回工具表），也不收中间带 `*` 的。
- 代价：常驻的工具每轮都随工具表发送；MCP 连上 / 断开时工具表会变。
- TUI `/preset` 画布暂不编辑它；改 yml 或走网关 `preset/update`。

### 常驻角色（`keep_alive`）

- 子代理 `agents/<id>.yml` 可以写：

  ```yaml
  keep_alive: true
  ```

- 作用：这个角色空闲下来也不参与回收清扫。普通角色跑完一轮 park idle，**空闲满 15 分钟**
  就被回收（`list_agents` 不再列它，`send_message` 报 `is done`）；`keep_alive: true`
  的角色整场会话都留着，可以一直接着聊。
- 观察者一类的角色要的就是这个：内置 `warden` 的 `观` 默认开着。
- 写错了也不要紧：被回收的角色还能用 `task`（`resume_from: "<agent_id>"`）从盘上的对话
  接着聊——复活后这份 `keep_alive` 仍然生效。
- **派活时定下**：改了预设只对**之后派出的**子代理生效，已经在跑的不跟着变。
- 同一场会话里要复用同一个常驻角色（观察者），用 `send_message` 接着聊，不要反复
  `task` 派新的——每次派都会多一个常驻实例。
- **有上限**：同一页最多留 8 个常驻孩子。常驻孩子不参与回收清扫，不封顶会一直涨；
  超过上限的那一个按普通孩子算（照常 15 分钟后回收）。
- **没写这一项就沿用下层**：内置角色的用户层覆盖文件里没写 `keep_alive`（例如升级前
  落盘的那份），不会把内置的常驻标记悄悄抹掉；写 `keep_alive: false` 才是显式不要。

### 技能 / MCP 服务 / 行为插件 / hooks 的范围

- `agent.yml` 可以写四项范围，名单写法同 `tools`：不写 = 全部，`[]` = 都不给，列表 = 只这些。

  ```yaml
  skills: [review-*, dock-config]   # 名字或 `前缀*`
  mcp_servers: [github]             # [mcp_servers.<名>] 的名字
  plugins: [guard]                  # .dock/plugins/<id>/ 的 id
  hooks: false                      # 不写 = 跑
  ```

- `skills`：名单外的不进技能目录 reminder，`skill` 工具加载被拒。
  - 用户自己敲 `/名字` 不受限。
  - 目录按「项目 + 名单」各冻结一份（`Skills::listing_text_filtered`）。
- `mcp_servers`：名单外服务的工具不上工具表、`search_tool` 搜不到、调了被挡。
  - 每页的 MCP 提醒也只列名单里的服务。
  - 闸在 `Tools::outside_scope`：MCP 本来绕过允许名单，这里给它加了边界。
- `plugins`：名单外的插件（插件目录装的）在这一页不跑钩子，它登记的工具也叫不动。
  - 钩子按发起这一步的页判断（`exec_ctx`）；`session/entry` 按页身份找主会话页。
  - `session/event` 没带页身份：认不出页（不在一轮里）时照跑。
  - 工具归属记在登记时（`Tools::register_plugin_tool`）。
- `hooks: false`：`hooks-bridge`（Claude Code / Codex 格式的 command hook）在这一页一条都不跑，也不问项目 hooks 的信任。
- 子代理不写这四项：`task` 开子代理时照所属预设抄（`AgentPreset::inherit_scope`）。
- 坏掉的预设放行一切（同允许名单）。
- `tools/pre-execute` 在 `exec` 页的 scope 里跑：不在一轮里调工具（插件定时器、网关）也按发起页判断。

### 分组与共享状态（`teams` / `shared_state`）

角色之间怎么配合写在 `agent.yml`，不写死在人设里（实现 `agent::collab`）：

```yaml
teams:
  - name: 守望
    hub: 观            # 可选：组员每一跳的结论直接发给它
    members: [观, 岑, 甲, 乙]
    note: 一句话说这组怎么配合
shared_state:
  - path: .dock/warden/STATE.md   # 工作区里的相对路径，目录以 / 结尾
    owner: 观                      # 角色 id 或 main；不写 = 谁都可以写
    note: 全局看板
  - memory: warden-findings        # 工作区记忆 topics/ 下的一篇笔记（不带 .md）
    owner: 观
    note: 跨审计仍成立的关键结论
```

- 一个角色只能在一组；组至少两人；枢纽要在组里。`owner` 只认名册里的角色或 `main`。
- 运行时两件事：
  - 渲染成系统提示里的 `<collaboration>` 段（自带插件 `system-prompt` 读视图 `preset` 放进去，槽位 22，紧跟人设）。主代理看全貌（自动入组、组员怎么交接）；组员看自己的组、枢纽是谁、共享状态归谁写。静态，只由预设决定，不影响前缀缓存。
  - `task` 派组里的角色时自动入那一组，不用传 `team`；传了别的组被拒（见 [task](task.md)「组员互发」）。
- 记忆笔记：记忆开着时每一步开头的记忆索引会带上笔记的最新标题行，所以适合放「大家要及时知道」的结论；读全文用 `memory_get`。记忆关着时协作段让代理跳过它、只用文件。
  写笔记用写文件工具：智能授权档下写全局 / 当前工作区的笔记直接放行，见 [memory](memory.md)「写笔记的权限」。
- 子代理继承所属预设的这两项（`inherit_scope`）。
- 覆盖内置预设的文件没写这两项就沿用内置的；写 `[]` 才是不要（同 `on_demand_tools`）。
- 编辑时名册里删了 / 改了角色而没同时传这两项：成员、枢纽、写入人按新名册修剪（`prune_collab`），成员不到两个的组整组去掉。
- 内置 `warden`（守望）用它：全员一组、观当枢纽，看板 / inbox / 提示 / LOCALE 是文件，跨审计结论是记忆笔记 `warden-findings`。

### 子代理规矩（`subagents`）

```yaml
subagents:
  max_depth: 1        # 嵌套深度：1 = 子代理不能再派（默认）
  checkin:            # 到点提醒，不是止损；没写的项取默认，写 0 关掉这一项
    steps: 30         # 这一轮的采样步数，默认 30
    minutes: 10       # 这一轮的用时，默认 10
    tokens: 1000000   # 这一轮用掉的输入 + 输出 token，默认 100 万
```

- `checkin`：子代理一轮里任一项过了间隔，下一步前追加一条 `Check-in` 提醒（当前步数、用时、token），
  要它有进展先 `send_message` 汇报、没做完先简短汇报再接着做、做完把剩下的补上；之后每再过一个间隔提醒一次，
  每轮重新计。不停它、不收它（docs/SUBAGENT-FORK.md 第 5 节第 4 条）。拿不到 `send_message` 的角色只提醒接着做、最后写清做了什么。
- 间隔跟**派它的那一页**的预设走（出生时定）；`max_depth` 跟发起 `task` 的那一页走，子代理继承所属预设的。
- 覆盖内置预设的文件没写就沿用内置的。界面上还不能编辑，写 YAML。

### 第一次采样预览（`preset/preview`）

GUI 预设编辑器「概览」里看「开新会话、用户说第一句话时模型收到的完整请求」，也能看任一子代理被派活时的第一次采样。

- 网关在选定项目（不选 = 日常聊天）挂一张看不见的临时页（`Tabs::mount_scratch`：不入册、`Sessions::detach_disk` 不落盘），套上要看的预设（可以是没保存的草稿，`AgentPreset::with_edit`），照真实一轮走到采样之前（`preview_first_request`）：系统提示按段、第 0 步 `agent/step-start` 的提醒（按真实位置插在第一句话前后）、这一页的工具表。用完拆掉。
- 子代理（`preview_role_request`）照 `task` 派它时搭：角色预设（`role_preset`，与派活共用）、组员挂自己那一档能力、`[角色] 描述` 和「做完要回报」那句。
- 不跑 `agent/pre-step`（`UserPromptSubmit` hooks）、`SessionStart` hooks，项目的行为插件不加载：预览不替用户执行命令。回包的 `notes` 写明这些差别。

### 开场示例（`starters`）

- `agent.yml` 的 `starters`：新对话页选中这个预设时给的几条示例提问。
- 客户端显示用，模型看不到。最多 6 条，每条最多 300 字（`MAX_STARTERS` / `MAX_STARTER_CHARS`）。
- `preset/list` 每项带 `starters`。

### 在会话里建预设

- 没有专门的模型工具（`propose_preset` 已删）。
- 内置技能 `dock-harness` 的 `references/presets.md`：问清用途 → 起草整份给用户看 → 确认后才写盘 → `dock check preset` 检查 → 回读核对。
- 名册提示（`subagent_role_hint`）和 `task` 的空名册报错都指着这个技能。

### GUI 预设编辑器

- 桌面端侧栏「Agent 预设」整页：左栏顶上切换预设 / 新建，下面是分区导航；右边整块是配置区。
- 新建：草稿只在界面里，一步步配，最后「检查并创建」一次 `preset/create { preset }` 写下整份。
  - `AgentPresets::create_from`：先校验、再占 id、再写盘；校验不过不留目录，写盘失败收回目录。
- 经网关 `preset/get` / `preset/update` / `tool/catalog` 编辑同一批文件。
- 每个工具（含各 MCP 服务下的）都能展开看完整描述和参数表：`tool/catalog` 带 `description` / `parameters`。
- `AgentPresets::update` 整份写下。
- 内置预设写成用户层覆盖。
- 损坏的预设整份重写。
