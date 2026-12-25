# Dock 怎么用

Dock 有终端（`dock`）和桌面端两个界面，背后是同一个 agent。终端里底部输入框发消息，
`/` 唤出命令下拉，`/help` 看全部命令，`Ctrl+X` 看快捷键。桌面端的同名功能在侧栏和输入框菜单里。

## 快捷键

| 键 | 作用 |
|---|---|
| `Enter` | 发送；下拉打开时先补全 |
| `Shift+Tab` | 切换权限模式（询问 / 始终允许） |
| `Ctrl+W` 或 `/new` | 新会话（归档当前会话，用量清零） |
| `F3` 或 `/resume` | 恢复本工作区的历史会话 |
| `Ctrl+Q` | 退出 |
| `Esc` | 停止当前回答 / 关闭 overlay / 放弃审批 |
| `↑` / `↓` | 输入历史；`/history` 搜索提示词 |
| `Tab` | 下拉补全（命令名、参数都支持） |

进程入口：`dock --resume` 启动即恢复最近会话，`--resume <id>` 指定 id。

## 权限模式

默认「询问」：模型执行会改东西的 bash、kill_task 等操作前弹批准框（允许一次 /
始终允许 / 拒绝）；只读命令（`ls`、`rg`、`git status`…）不问。`Shift+Tab` 在
询问 → 智能授权 → 始终允许之间切换。想先看方案再动手，直接跟模型说「先给方案，
别改」，或者让它派只读的 plan 子代理。

## 会话与上下文

- 会话落盘在 `$DOCK_HOME/sessions/<工作区>/<id>/`，跨重启可恢复。
- `/compact [说明]` 手动压缩历史；上下文用到窗口 85% 时自动压缩。
- `/context` 看占用明细（系统提示 / 消息 / 工具定义 / 技能 / 工作流 / MCP）。
- `/usage` 看本会话 token 用量与 API 耗时（费用仅在上游上报时显示）。
- `/export [path]` 导出对话。

## 模型

`/model` 切换模型；模型目录在 config.toml 的 `[models]` /
`[model.<id>]`，配法见 `config.md`。`/effort` 调推理强度，
`/timestamps` 开关时间戳，`/theme` 换配色。

`/auth` 管订阅通道（ChatGPT 套餐）：`login` 打开官方授权页登录（`login new`
再加一个账号），`status` 看当前账号与套餐授权，`list` 列已保存的账号，`use`
切账号，`logout` 撤销并清本地 token（账号的注册留着，下次登录直接复用），
`cancel` 中断等授权的登录，`models` 重拉可用模型。登录后活动账号能用的模型
自动出现在 `/model` 里（`chatgpt/<slug>`），不用写 config；手写的模型条目写
`auth = "chatgpt"` 也走这条通道，不写的照旧用 `api_key` / `env_key`，两者可以并存。

## 任务与子代理

- 模型可以用 `task` 工具把活派给子代理（后台跑，完成后主动汇报）。
- `/tasks` 打开分组面板（Workflows → Subagents → Tasks → Watchers）；
  回车或点击子代理行进入其对话视图，底部输入框可以直接给它发消息。
- `/goal <目标>` 设一个持续目标，模型会跨多轮推进直到完成；
  `/goal status` 查看进度，`/goal pause` / `/goal clear` 暂停或清除。
- `/loop [间隔、时间或条件] <提问>` 建定时任务（`/loop 工作日 9 点 汇总提交`、`/loop 明天 10:00 提醒我回邮件`、`/loop CI 挂了就叫我`、`/loop docs 有改动就同步英文版`），`/tasks` 的 Watchers 里 `x` 关闭、`p` 暂停、`r` 立即运行；桌面端侧栏「定时任务」；脚本里 `dock schedule run <id>`。

## 技能与 workflow

- `/skills` 列出已发现技能；`/<技能名> [参数]` 直接调用（如
  `/dock 怎么接 MCP`）；模型也会按任务自动调用匹配的技能。
- 想装新技能：把「目录 + SKILL.md」放进 `{cwd}/.dock/skills/`（项目）、
  `~/.dock/skills/`（全局）或 `~/.agents/skills/`（全局，Codex 等工具共用），下一轮就能用。
  桌面端 设置 › 技能 能看全文、关掉、卸载。
- `/<工作流名> [参数]` 运行 workflow 脚本（放 `.dock/workflows/` 或
  `~/.dock/workflows/`）；`/deep-research <查询>` 是内置的深度调研，`/code-review [范围或关注点]` 是内置的代码审查。

## 浏览器与桌面控制

- `/browser` 看内置浏览器（需 Chromium）的状态，按 `h` 切换有头 / 无头；不渲染网页。
  让模型操作网页用 `mcp_browser__browser_*` 工具（经 `search_tool` / `use_tool` 调用）。
- `/computer` 查看本机桌面控制（cua-driver MCP）状态。
- `/pair` 开启回环网关，配对后在浏览器里用 companion 页面联动。

## MCP 与 LSP

- `/mcps` 管理 MCP 服务器：启停（写回 config.toml）、OAuth 认证、
  逐工具开关。
- 改完代码，语言服务器新报的错误会自动告诉 agent。装了哪种语言的服务器就支持哪种
  （Rust、TypeScript、Python、Go、Java、C/C++、Swift、C#……），不用配置。
- 项目里的 `.dock/config.toml`、`.dock/lsp.json` 第一次用之前会弹确认，写明要跑的命令和要连的地址；
  没同意就当没有这个文件，改了内容会再问。
- `/lsp status` 看认出了哪些；`/lsp setup` 把它们写入项目 `.dock/lsp.json`，好改选项。
- 不要自动报错：侧栏「插件」→「Dock 自带」里停用「代码检查」；只关一种语言在 `lsp.json` 里写 `"diagnostics": false`。

## 记忆

默认关；`config.toml` 写 `[memory] enabled = true`（或 `DOCK_MEMORY=1`）打开。开着时每一步开头会带上
全局与当前工作区 `MEMORY.md` 索引（`# 长期记忆` 提醒），模型用 `memory_search` / `memory_get` 读全文，
写笔记就是在记忆目录的 `topics/` 或 `observations/_inbox/` 下写 `.md`（笔记之间用 `[[文件名]]` 链接）。

- `/remember <一句话>` 记一条；`/flush` 把本会话要点沉淀成观察；`/dream` 把观察整理成主题。
- `/memory` 浏览；桌面端侧栏「记忆」页有关系图，能改、能链接、能遗忘。
- 记忆是历史不是规矩：要 agent 一定照做的写插件钩子（见 `plugins.md`）。

## 插件与 hooks

- `/cordis` 查看插件目录与状态（项目 `.dock/plugins/` 覆盖用户 `~/.dock/plugins/`）。
- `/hooks` 查看这个项目生效的 command hooks（Dock / Claude Code / Codex 格式）。

## 桌面端

- 侧栏：新对话、项目、定时任务、记忆、插件、Agent 预设、设置。会话按项目归档，也能不选项目开「日常聊天」。
- 「Agent 预设」页一步步配预设；概览里有按配置画的协作图和**第一次采样的完整上下文**。
- 右侧面板：改动审查、子代理、文件、画布、浏览器 / 桌面实时画面。
- `/btw <问题>` 侧边聊天：从当前会话分叉出只读的一页回答插话，`/tab merge` 把结论带回主线。
