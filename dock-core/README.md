# dock-core

dock.1 协议核心：线程事件的类型化契约 + 线程状态 reducer。纯 TypeScript，无 DOM、无运行时依赖。任何 dock.1 客户端都在它上面做展示。

## 为什么单独一层

网关投影出的线程事件（`dock-surfaces/dock-gateway/src/transcript.rs` 里每个 `push`）以前只有松散的 `Record<string, unknown>`，各客户端各自解析。这里把它写成一份类型（`src/events.ts`），状态怎么随事件变化也只写一份（`src/thread.ts`）。

- **保真**：工具的原始参数、完整输出都留着。脱敏、截断是展示层的事（embed-sdk 嵌进第三方页面要脱敏，就在自己那层做）。
- **按轮组织**：`Turn { status, error, startedAt, endedAt, items }`，`items` 按出现顺序排：用户消息、助手文字、工具、权限、提问、计划、elicitation。
- 工具项带 `images`（结果里的截图等，只有元数据）；像素用 `item/image` 按需取。
- 用户消息带 `attachments`（用户自己发的图）：元数据 + **内容摘要 `digest`**（sha256 十六进制）
  + 在这条消息里的 `index`；像素用 `item/image { threadId, digest }` 取。老网关不带这两个字段，
  客户端就只显示尺寸。
- 压缩：`item/compaction` 是轮里的 `compaction` 项；`context/compacted` 是线程级的
  `ThreadState.compaction`（只推不记，`seq` 为 0）。
  - 完成推送把发起方、前后占用、用时补到最近那个标记上；回放历史时它们是 `null`。
  - 连压两次只有一个标记（Dock 不重复追加），它跟着最新那次覆盖。
  - 没压成 / 被停掉的进展在下一轮 `turn/started` 时清掉。
- 重试 / 自愈进展：`turn/status` 是线程级的 `ThreadState.retryStatus`（一句中文，`null` = 没在重试；
  只推不记，`seq` 为 0）。下一轮 `turn/started` 时清掉。
- 侧边聊天笔记：`item/side_note` 是轮里的 `sideNote` 项（`text` 是笔记原文）。
  - 挂在它落下时的那一轮上；已经结束的轮不会因为它重新跑起来。
- 子代理发给主会话的话：`item/agent_message` 是轮里的 `agentMessage` 项。
  - `type: 'message'` 是它说的话，`type: 'turn_end'` 是它跑完一轮。
  - `from` 是子代理的 agent id；对话里的叫法用 `subagentHandle`（如 `explore-1`）。
- 注入块：`item/system_reminder` 是轮里的 `systemReminder` 项（不是聊天消息）。
- 后台任务：`job/updated` / `job/list` 归 `jobs.ts`（`JobsState`），不进线程自己的时间线。
- 权限项带 `agentId`：子代理发的请求是它的 id，主会话发的是 `null`（旧网关不带也是 `null`）。
- 工具项可带 `approval { by, reason }`（`item/tool_approval`）：智能授权替用户做了决定——
  `judge` 是判断模型放行（`reason` 是理由），`timeout` 是定时任务那一轮等审批超时（状态是 `denied`）。
  没有就是人批的、规则放行的或不用批。旧网关不推。
- 子代理（`src/subagents.ts`）：`subagent/updated` 是状态，`subagent/event` 是它自己的对话。
  - 每个子代理的对话用同一个 `reduceThread`；父线程的 `reduceThread` 忽略这两种事件。
  - 中途接入时对话不全（`complete: false`），实时事件先攒着；`withHistory` 回放
    `subagent/history` 再接上。
  - `taskPrompt` 去掉 Dock 给任务加的开头和回报说明。
- 插件给界面的东西（`src/plugins.ts`，契约见 `docs/PLUGIN-VIEWS.md`）：
  - `parseView`：视图树 dock.view.1，规范化与 `dock-bus/dock-base/src/view.rs` 一一对应
    （深度 8、节点含条目 500、文字 20000，超出截掉补一行说明；链接只放行 http / https / mailto）。
  - `viewActions`：能点的动作，默认跳过折叠的 `section`。
  - `splitPanelFooter`：根 `stack` 最后一行全是按钮 → 固定在面板底部。
  - 面板 `surface/*`、状态项 `status/list`、工具卡 `tool/views` / `tool/view` 的结果解析；
    `viewToolName` 透过 `use_tool` 找视图（同 spine 的 `effective_call`）。
  - `parsePluginPush`：`surface/changed`、`status/changed`、`tool/views/changed`（连接级，不用订阅）。
- 插件设置卡（`src/pluginSettings.ts`）：`plugin/settings/*` 的结果解析；
  `checkSettingsField` / `settingsErrors` 与 `dock-bus/dock-base/src/plugin_settings.rs` 同一套校验与文案，
  界面先标错、禁用保存，最终以 Dock 回的 `errors` 为准。
- MCP Apps（`src/mcpApps.ts`，契约见 `dock-surfaces/dock-gateway/README.md`「MCP Apps」）：
  - `mcp/app/tools|resource|result` 的结果解析；`appToolFor` 认工具卡挂哪个界面（透过 `use_tool`）；
  - `appToolArgs`：交给界面的工具输入，经 `use_tool` 调的拆出里面那颗的 `tool_input`；
  - `appCsp` / `appAllow`：按资源 `_meta.ui` 生成沙箱 iframe 的 CSP 与 `allow`，默认不联网，
    来源只认干净的 `scheme://host`（服务器给的值塞不进别的指令）。
    `resourceDomains` 比规范多放开 `worker-src`（规范只列 img / script / style / font / media）：
    Worker 也是脚本，官方 map 示例的 Cesium 从 CDN 起 Worker，不放开地球是黑的。
  - `viewToolsForExpose` / `parseViewCall`：界面自己的工具——`tools/list` 结果整理成
    `mcp/app/view/expose` 要的样子；解析推送 `mcp/app/view/call`。
- 工具参数流式（`src/toolInput.ts`，契约见 `dock-surfaces/dock-gateway/README.md`「工具参数流式」）：
  - `feedToolInput`：按 `chunk` 拼 `item/tool_input_delta`；漏了段就作废（`broken`）；
  - `partialJson`：残缺 JSON 前缀尽量补全（没写完的字符串照收、没写到值的键丢掉）；
  - `liveToolCall`：调的是哪颗、参数是什么（经 `use_tool` 的等 `tool_name` 写完才认）。
  - `reduceThread` 不收它：只是实时预览，不进时间线。
- 工具输出流式（`src/toolOutput.ts`，契约见 `dock-surfaces/dock-gateway/README.md`「工具输出流式」）：
  - `feedToolOutput`：按 `chunk` 接 `item/tool_output_delta`，只留末尾一截；漏过段记在 `gap`；
  - 同样不进时间线，跑完看 `item/tool_completed.output`。
- 每轮改动（`src/turnChanges.ts`，契约见 `dock-surfaces/dock-gateway/README.md`「每轮改动」）：
  - `turnChangesOf`：这一轮改了哪些文件；只有 git 换了一批的也算有；
  - `changesOfCall` / `changesOfAgent`：某次调用、某个子代理改了哪些，行数只算它自己那几笔。
- **不猜**：一轮的结果看 `turn/completed.status`，工具的结果看 `item/tool_completed.status`，都由 Dock 给出。


## 共用手绘引擎（`dock-core/sketch`）

画布的表演、出片和桌面端的 Spatial 画的是同一套人和东西，画法只写在 `src/sketch/`。纯函数、无 DOM：
给「谁、什么姿势、什么情绪、第几秒」，回一串笔画（`Mark[]`）；用 `paint` 画到任何 2D 画布，或用 `svgDoc` / `toSvg` 出 SVG。

- 人：`roles.ts`（长相）、`pose.ts`（姿势）、`face.ts`（表情）、`actor.ts`（把身子画出来）、`cast.ts`（`actorAt`：按时间过渡姿势、走路、呼吸、眨眼）。
- 表演：`acting.ts`（`Performer`）——只说「在干什么」（想、搜、写、等你、出错…）和正说的那句话，它自己排姿势、表情、手里的东西和头顶的记号，按时间一拍拍往下演。Spatial 的小人和画布的小搭档都用它。
- 东西：`props.ts`；布景：`backdrop.ts`；特效、头顶记号、整体动作、气泡：`fx.ts`；笔：`ink.ts`（`Pen`、`paint`、`toSvg`）。
- `catalog()` 是全部名字和说明；画布构建时写成 `assets/cast.json` 和技能里的 `cast.md`。加一样东西只改这里，再重新构建画布。
- 物件都能换色：画法不认 `color` 时换掉占地最大的那一块（彩虹除外）。

## 用法

```ts
import { parseEvent, reduceThread, replayHistory, isRunning, pendingItems } from 'dock-core';

let state = replayHistory(history.events);          // thread/history（开着、关着的会话同一种）
const event = parseEvent(note.method, note.params); // 实时推送；认不出的方法返回 null
if (event) state = reduceThread(state, event);      // seq 去重，没变的轮次保持同一引用
```

- `isRunning`：最后一轮在跑**且**这一轮真在干活（用户消息 / 正文 / 思考 / 工具）。网关在没有轮可挂时会给权限、提问、计划、MCP elicitation 这类交互单开一轮，那种轮只有交互项 —— agent 停着等用户回答，不算在跑；那种轮要等用户答的，看 `pendingItems`。
- `turnHasActivity(turn)`：单独判断某一轮有没有干活的痕迹。

## 命令

```bash
npm ci
npm test          # node --test（Node 22.18+ 直接跑 .ts）
npm run typecheck
```

## 约定

- 协议只做加法：新方法先在网关投影，再在 `events.ts` 加一支；`parseEvent` 对认不出的方法返回 `null`。
- 改了网关某个事件的载荷，同步改 `events.ts` 的类型与解析，并补测试。
