---
name: create-agent-preset
description: 新建或修改一个 Dock 的 Agent 预设（agent.yml + agents/<id>.yml）：问清用途，起草整份配置给用户看，用户点头才写盘，写完回读核对。本文件同时是预设 YAML 的完整字段参考（人设、工具允许名单、常驻 / 按需、技能、MCP 服务、行为插件、hooks、开场示例、子代理）。用户说「帮我做一个 xx agent / 新建一个预设 / 改一下某个预设 / 给它加个子代理」或敲 `/create-agent-preset` 时用它。
metadata:
  short-description: "新建或修改 Agent 预设"
---

# 新建 / 修改 Agent 预设

预设 = 一个目录：`agent.yml` 定人设和范围，`agents/<id>.yml` 是它能派的子代理。
加一个目录就多一个 Agent，不用改代码。
跟用户说的时候叫「Agent 预设」，别说「YAML」「overlay」。

用户在用桌面端、又想自己一项项配：告诉他侧栏「Agent 预设」页能一步步建，
那里每一步都看得见，点「创建预设」之前不写盘。他要你代劳，再走下面的流程。

## 流程

每一步都不要跳。用户没点头之前**不写任何文件**。

### 1. 问清楚

用 `ask_user_question` 一次问一组，别猜：

- 做什么用、给谁用（一两句话）。
- 要不要改文件、跑命令，还是只读。
- 要哪些外部服务（MCP）、技能；不确定就先「全部」。
- 要不要子代理分活（比如只读的探索、审查）。
- 存在哪：只在当前项目用，还是所有项目都能用。

### 2. 起草给用户看

照下面的字段写出**完整**草稿：`agent.yml` 全文，每个子代理一个文件全文。
用代码块贴出来，再用几行说清取舍：
给了哪些工具、为什么不给别的，哪些设成按需，范围收窄了什么。

### 3. 等用户确认

用户要改就改草稿、再贴一遍；确认了才进下一步。
取舍说明里提到的每一项（比如 `mcp_servers: []`）都要在草稿里写出来，别只在说明里提。

### 4. 写文件

- 写的就是用户确认的那一份，一字不差。发现还要补改：先贴出改动再问，别悄悄改了再写。
- 位置：
  - 当前项目：`.dock/presets/<id>/agent.yml`（只在这个项目的新对话里能选）。
  - 所有项目：`~/.dock/presets/<id>/agent.yml`（桌面端「Agent 预设」页只管这一层）。
- `<id>` 是目录名：小写字母、数字、`-`，字母或数字开头，如 `code-reviewer`。
- 先 `ls` 看目录在不在：**已经有的别覆盖**，换个 id 或先问用户。
- 子代理写 `agents/<子代理 id>.yml`，不要写进 `agent.yml`。

### 5. 回读核对

- `read_file` 把写下的文件读回来，对一遍字段和缩进。
- 告诉用户怎么用：新对话时在预设下拉里选它；桌面端也能在「Agent 预设」页再改。
- 终端里用 `/preset` 打开名册、`a` 应用。

## 改已有的预设

- 先读它现在的文件，只改用户要改的那几项，别的原样留着。
- 内置预设（编码 `code`、极简 `minimal`、创造 `cordis`、守望 `warden`）不改安装包：
  在 `~/.dock/presets/<id>/agent.yml` 写一份覆盖，**先问用户**。
- 内置预设自带的子代理删不掉；不想要就别派它。

## `agent.yml` 字段

只写需要的字段，没写的走默认。

| 字段 | 写法 | 不写 |
| --- | --- | --- |
| `name` | 显示名，必填 | 用 id |
| `description` | 一句话：擅长什么 | 空 |
| `icon` | lucide 图标名，如 `shield`、`search` | 按 id 猜 |
| `order` | 列表排序，数字越小越前 | 不排 |
| `persona` | 角色提示词（Markdown） | 只用 Dock 的系统提示 |
| `replace_prompt` | `true` = persona 整份替换系统提示 | 追加在后面 |
| `read_only` | `true` = 只读：bash 只放行只读命令，别的都问用户 | 不限 |
| `tools` | 工具允许名单 | 全部工具 |
| `resident_tools` | 常驻名单 | 见下 |
| `on_demand_tools` | 按需名单 | 全部常驻 |
| `skills` | 技能名单 | 全部技能 |
| `mcp_servers` | MCP 服务名单 | 全部开着的服务 |
| `plugins` | 行为插件名单 | 全部已加载的插件 |
| `hooks` | `false` = 不跑 command hooks | 跑 |
| `starters` | 开场示例（字符串列表） | 没有 |

名单类字段（`tools` `skills` `mcp_servers` `plugins`）三种写法：

- 不写 = 全部。
- `[]` = 一个都不给。
- 列表 = 只给这些。

### 人设

- 写身份、做事方式、输出格式、边界，用祈使句。
- 默认追加在 Dock 系统提示后面：工具说明、基础规矩不用重写。
- `replace_prompt: true` 时 Dock 不再注入工具说明和基础指令，persona 不能空。很少需要。

### 工具

- 名字只能是**这台 Dock 的工具名**：你自己工具表里的，加上 `search_tool` 描述末尾列的按需工具。
- MCP 工具不写进 `tools`，用 `mcp_servers` 管。
- 只读的 Agent 别给 `write_file`、`search_replace`，再标 `read_only: true`：
  `bash` 照给，只读命令直接跑，会改东西的一律问用户（自动批准也不算）。
- 要派子代理就得给 `task`（还有 `send_message`、`list_agents`）。

### 常驻 / 按需

- 按需的工具不进工具表（省上下文），模型用 `search_tool` 找到再经 `use_tool` 调。
- 写全名，或以 `*` 结尾的前缀（`canvas_*`）；不收单独的 `*`。
- `search_tool`、`use_tool` 不能设成按需。
- 两边都命中时常驻优先。
- 只写 `tools` 里有的工具：允许名单外的写进按需名单也叫不动，白占地方。
- 低频的设按需：`canvas_*`、`workflow`、`lsp`、`monitor`、`kill_task`、`scheduler_*`。
- 只读子代理用的 `web_*`、`memory_*`、`send_message` 留常驻（它们没有 `use_tool`）。
- 让某个 MCP 服务的工具常驻：`resident_tools: [mcp_<服务名>__*]`。

### 技能

- 名字就是技能目录 reminder 里列的那些；也收 `前缀*`。
- 名单外的技能不进目录，`skill` 工具加载会被拒；用户自己敲 `/名字` 不受限。

### MCP 服务

- 名字是 MCP 服务名（`config.toml` 的 `[mcp_servers.<名>]`；MCP 提醒里按服务分组列着）。
- 名单外的服务：工具不进工具表、`search_tool` 搜不到、调了被挡。

### 行为插件与 hooks

- `plugins` 写插件目录名（`.dock/plugins/<id>/`、`~/.dock/plugins/<id>/`，`ls` 看）。
- 名单外的插件在这个预设的会话里不跑钩子，它的工具也叫不到。
- `hooks: false`：Claude Code / Codex 格式的 command hooks 一条都不跑。
- 插件本身的启停、信任在设置里管，这里只定在哪些预设里生效。

### 开场示例

- 新对话页选中这个预设时显示，点了填进输入框，不直接发。
- 最多 6 条，每条最多 300 字。写两三条最常见的用法。

## `agents/<id>.yml` 字段（子代理）

文件名就是子代理 id（主 Agent 用 `task` 派它时的 `subagent_type`）：
小写字母、数字、`-`，或 1–16 个汉字。

| 字段 | 写法 |
| --- | --- |
| `name` | 显示名（不写用 id） |
| `description` | 一句话职责：主 Agent 按它决定派给谁 |
| `persona` | 它的提示词 |
| `tools` | 工具允许名单，写法同上 |
| `resident_tools` / `on_demand_tools` | 不写 `on_demand_tools` 就跟所属预设 |
| `replace_prompt` | 同上 |
| `read_only` | `true` = 只读角色：bash 只放行只读命令，别的都问用户 |
| `listings` | `true` = 带技能 / 工作流目录（默认不带，省上下文） |
| `keep_alive` | `true` = 空闲 15 分钟也不回收（观察者一类） |

- 技能、MCP 服务、插件、hooks 的范围跟着所属预设走，子代理文件里不写。
- 探索、规划、审查这类只看不改的角色打开 `read_only`。

## 例子

只读的代码审查员，带一个只读的探索子代理，存在当前项目：

`.dock/presets/code-reviewer/agent.yml`

```yaml
name: 代码审查员
description: 只读审代码，按严重程度列问题
icon: shield
read_only: true
persona: |
  你是代码审查员，只读仓库，不改文件。
  先弄清改动的目的，再看实现。问题按「阻塞 / 建议 / 小问题」分组，
  每条给出文件和行号、为什么是问题、怎么改。
tools:
  - read_file
  - grep
  - bash
  - web_fetch
  - task
  - send_message
  - list_agents
on_demand_tools:
  - list_agents
skills:
  - review-*
mcp_servers:
  - github
starters:
  - 审一下 main 上最新的提交，按严重程度列问题
  - 这个 PR 有没有安全问题？
```

`.dock/presets/code-reviewer/agents/explore.yml`

```yaml
name: 探索
description: 只读地找代码、读调用链，回报位置和结论
persona: 你只读，不改任何文件。找到就给文件路径和行号，说清依据。
tools:
  - read_file
  - grep
  - bash
read_only: true
```

## 常见错误

- 目录名带大写、空格、汉字（汉字目录只用来叠加内置预设）。
- `replace_prompt: true` 但 persona 空着。
- 名单里写单独的 `*`，或中间带 `*`。
- 把 `search_tool` / `use_tool` 写进 `on_demand_tools`。
- `on_demand_tools` 里写了 `tools` 没给的工具。
- 写盘的内容和用户确认的草稿不一样。
- 开场示例超过 6 条或单条超过 300 字。
- 子代理写进了 `agent.yml`。
- 工具名照别的产品写（`Read`、`Edit`）：只用这台 Dock 的工具名。
