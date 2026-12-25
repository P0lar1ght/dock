//! dock.1 protocol constants, method names, and JSON-RPC error helpers.

use serde::Serialize;
use serde_json::{json, Value};

pub const PROTOCOL_VERSION: &str = "dock.1";
pub const LIVE_THREAD_ID: &str = "live";
pub const DEFAULT_WORKSPACE_ID: &str = "default";
pub const SERVER_NAME: &str = "dock";
pub const SERVER_VERSION: &str = env!("CARGO_PKG_VERSION");

pub const WS_PATH: &str = "/api/ws";

/// Capabilities actually implemented in this crate.
pub const CAPABILITIES: &[(&str, bool)] = &[
    ("turns", true),
    ("permissions", true),
    ("transcriptEvents", true),
    ("threadSubscriptions", true),
    ("threads", true),
    ("hostTools", false),
    ("imageInputs", true),
    ("slash", true),
    // 多线程：`thread/list {scope:"all"}` / `thread/open` / `thread/close` /
    // `thread/start {cwd}`，其它线程级方法接受任意开着的线程的会话 id。
    ("openThreads", true),
    // `preset/list`：新对话选预设（只读，预设在创建会话时定下）。
    ("presets", true),
    // `browser/view/*`：看会话正在用的浏览器标签页（CDP 画面流）并能接手操作。
    ("browserView", true),
    // `browser/view/open` 的 `url` / `viewport` + `browser/view/resize`：没标签页时替会话开页，
    // 画面按屏幕像素截静止帧，用户能在画面里改页面尺寸（全网关共用一份，开画面不改尺寸）。
    ("browserViewport", true),
    // `browser/view/tabs`（会话的标签页列表推送）+ `browser/view/tab`（切换 / 新开 / 关闭）：
    // 面板的标签栏。和 agent 共用当前页。
    ("browserTabs", true),
    // `browser/view/navigate` 的 `action: "hard_reload"`：强制重新加载（绕过缓存）。
    ("browserHardReload", true),
    // `desktop/view/*`：桌面面板的实时画面（agent 操作的窗口，经 cua-driver 只截图）。
    ("desktopView", true),
    // `desktop/view/cursor` / `desktop/view/status`：agent 光标（画在实时画面上）和画面状态
    // （没有窗口、截图失败）。
    ("desktopCursor", true),
    // `desktop/view/windows` / `pin` / `input`：钉住一个窗口，并把点击、滚动、打字送回去。
    // 只认受信连接。没这个能力的网关只能看画面。
    ("desktopControl", true),
    // `fs/list` / `fs/read` / `fs/find`：只读看会话工作区里的文件（文件面板）。
    ("workspaceFiles", true),
    // `fs/read { raw: true, offset?, length? }` → `kind:"bytes"`：分块原样读字节（表格 / 文档预览）。
    ("workspaceFilesRaw", true),
    // `fs/read` / `fs/write` 收绝对路径和 `~`：进程打得开就能读、能改，不需要开会话。
    // 只认受信连接。相对路径仍限在会话 cwd 里。
    ("workspaceFilesOutside", true),
    // `fs/write` / `fs/mkdir` / `fs/rename` / `fs/trash`：文件面板里直接改工作区（保存文本、
    // 新建、改名 / 移动、移到废纸篓）。只认受信连接；改了的下一步提醒 agent。
    ("workspaceEdit", true),
    // `fs/write` 收 `data`（base64 字节）/ `uploadId`，`fs/upload` 分块暂存：表格之类的二进制
    // 文件、超过一帧的大文件。
    ("workspaceEditBytes", true),
    // `fs/dirs { path?, hidden? }`：列任意绝对路径下的子目录（远程 GUI 选会话目录）。
    // 只认受信连接（`trusted_only`）。
    ("directoryPicker", true),
    // `item/tool_completed.attachments` + `item/image`：工具结果里的截图等。
    ("toolImages", true),
    // `context/compacted`（压缩进展推送）+ `item/compaction`（压缩完成标记）+
    // `thread/environment/get` 的 `context.lastCompaction`。
    ("compactionProgress", true),
    // 推送 `item/tool_input_delta`：模型还在写工具调用的参数时，参数一段段推过来（只推不记）。
    // 收尾的 `item/tool_started` 才算数。
    ("toolInputStream", true),
    // 推送 `item/tool_output_delta`：前台 `bash` 跑着时，输出一段段推过来（只推不记）。
    // 结果以 `item/tool_completed` 为准。
    ("toolOutputStream", true),
    // `job/list` / `output` / `kill` + 推送 `job/updated`：一个线程的后台任务（后台 bash、
    // 转入后台的命令、`monitor`，含它派的子代理起的）。只在 Dock 内存里。
    ("jobs", true),
    // `subagent/list` / `history` / `send` / `interrupt` / `stop` + 推送 `subagent/updated`
    // （状态）与 `subagent/event`（子代理自己的对话事件，包在父线程上）。
    ("subagents", true),
    // `workflow/list` / `stop` + 推送 `workflow/updated`：工作流 run 的阶段、子代理行、
    // 日志与结果（挂在起它的那一页；它派的子代理照常走 `subagents`）。
    // `workflow/catalog { cwd? }`：目录里的脚本（内置 + 磁盘），给界面画流程图。只认受信连接。
    // `workflow/outline { threadId, runId }`：这条 run 启动时那份脚本的流程图（运行卡点亮用）。
    ("workflows", true),
    // `turn/changes/list` / `diff` / `revert` + 推送 `turn/changes/updated`：每轮 agent 用
    // `search_replace` / `write_file` 改了哪些文件（行数、diff、撤销）。
    ("turnChanges", true),
    // `turn/cards/list` / `action` + 推送 `turn/cards/updated`：插件挂在一轮回答下面的卡片
    // （标题、正文、视图树、按钮）。
    ("turnCards", true),
    // `vcs/worktree/diff`：项目 git 仓库相对 HEAD 的改动 + 未跟踪的新文件（受信连接）。
    ("worktreeDiff", true),
    // `sandbox/status` / `sandbox/trace` / `sandbox/http` / `sandbox/flow`：一页沙箱的现状、
    // 行为链路图（会话 → 工具 → 程序 → 主机）、时间线、HTTP 历史和每次出网的请求 / 响应包。
    // 开关、导出等走 `/sandbox` 斜杠。
    ("sandboxTrace", true),
    // `thread/context/get`：上下文窗口按类别拆开（系统提示 / 工具定义 / 消息 / 其余 / 空闲，
    // 各带明细）+ 按需加载、不占窗口的 MCP / 本地工具。
    ("contextBreakdown", true),
    // `thread/model/prewarm`：用户开始打字时先建好到模型服务的连接。
    ("modelPrewarm", true),
    // `schedule/list` / `create` / `update` / `delete` + 连接级推送 `schedule/changed`：
    // 定时任务（落盘、属于某个会话、跨重启继续跑）。
    ("schedules", true),
    // 审批多一档 `smart`（智能授权）+ 推送 `item/tool_approval`（判断模型放行 / 无人值守时
    // 等审批超时，挂到那次工具调用上）+ 定时任务的 `approval` / `approvalTimeoutSecs`。
    ("smartApproval", true),
    // `vcs/pr/list` / `vcs/pr/get`：项目的 GitHub PR（只读，经本机 gh）。gh 用不了回
    // `available: false` + `reason` / `hint`，不是错误。
    ("pullRequests", true),
    // `thread/rewind`：撤回任意一条用户消息——它和之后的对话全部删掉，正文和图片还回来。
    ("threadRewind", true),
    // `thread/fork { threadId, turnId? }`：把一个会话分叉成一份新会话（截到 `turnId` 那一轮
    // 结束，不给就是整份），来源不动；回新会话的摘要（开着的页）。
    ("threadFork", true),
    ("subagentPromote", true),
    // `turn/steer` 是插话（下一个步骤边界并进正在跑的一轮，不打断）而不是停止并发送；
    // 另有 `turn/queue/steer`，`turn/queue/list` 列出等着送达的插话（`kind: "steer"`），
    // `item/user_message` / 被它收尾的 `turn/completed` 带 `steered`。
    ("turnSteer", true),
    // `thread/aside/start` / `handback` / `merge`：侧边聊天（从一个会话分叉的只读旁问，
    // 不落盘、不进 `thread/list`），主会话里写进来的笔记投成 `item/side_note`。
    ("sideChat", true),
    // `surface/list` / `get` / `action` + 连接级推送 `surface/changed { id }`：插件的面板
    // （`"tui.slots"`）。正文是文本，动作是按钮；`action` 只认受信连接。
    ("surfaces", true),
    // `surface/web { id }` → `{ html }`：面板自带的 web 界面（`surface/list` / `get` 带 `web`）。
    // GUI 放进沙箱 iframe，经窄桥读会话数据。只认受信连接。
    ("surfaceWeb", true),
    // `status/list` + 连接级推送 `status/changed { id }`：插件的状态项（短文字 + 色调，
    // 点它开插件面板）；`hud` 插槽也在里面。只认受信连接。
    ("statusItems", true),
    // `tool/views` / `tool/view` + 推送 `tool/views/changed`：插件给工具登记的卡片视图，
    // 展开工具卡时按需取（`tool/view` 只认受信连接）。
    ("toolViews", true),
    // `plugin/settings/list|get|set` + 推送 `plugin/settings/changed`：插件声明的设置卡，
    // 设置页按 schema 生成表单。只认受信连接。
    ("pluginSettings", true),
    // `mcp/app/tools|resource|read|call|result|context`：MCP Apps 宿主接口（`ui://` 界面、界面发起
    // 的调用、模型那次调用的原始结果、界面交给模型的上下文）。只认受信连接。
    ("mcpApps", true),
    // `mcp/app/view/expose|result` + 推送 `mcp/app/view/call`（只推受信连接）：界面自己登记的
    // 工具（规范 `appCapabilities.tools`）交给模型，模型调用时由桌面端交给界面跑。
    ("mcpAppViewTools", true),
    // `memory/graph|search` + `memory/note/get|save|create|rename|move|forget` +
    // `memory/link|unlink` + 推送 `memory/changed`：记忆笔记的关系图（`[[链接]]` 与相似建议）
    // 和在界面里管理笔记。只认受信连接。
    ("memoryGraph", true),
    // `thread/start { chat: true, presetId? }`：不选项目开日常聊天，网关在
    // `$DOCK_HOME/chats/` 下给它建一个空目录；会话摘要（`thread/list` / `thread/start`）
    // 里这种会话带 `chat: true`。
    ("chatThreads", true),
    // `preset/get` / `preset/update` 带 `skills` / `mcpServers` / `plugins` / `hooks` /
    // `starters`（预设管技能、MCP 服务、行为插件、hooks 的范围和开场示例），`preset/list`
    // 每项带 `starters`；`preset/create { preset }` 一次写下整份定义。
    ("presetScopes", true),
    // `preset/get` / `preset/update` / `preset/create` 带 `teams`（子代理分组：`name` /
    // `members` / `hub?` / `note?`）和 `sharedState`（`path` 或 `memory`、`owner?`、`note?`）；
    // `preset/preview { id?, preset?, cwd?, role?, prompt? }` 拼出第一次采样的完整请求（不发）。
    // 预览只认受信连接。
    ("presetPreview", true),
];

pub fn capabilities_object() -> Value {
    let mut map = serde_json::Map::new();
    for (k, v) in CAPABILITIES {
        map.insert((*k).into(), Value::Bool(*v));
    }
    Value::Object(map)
}

pub const CONNECTION_AUTHENTICATE: &str = "connection/authenticate";
pub const INITIALIZE: &str = "initialize";
pub const WORKSPACE_LIST: &str = "workspace/list";
pub const THREAD_LIST: &str = "thread/list";
pub const THREAD_SEARCH: &str = "thread/search";
pub const PRESET_LIST: &str = "preset/list";
pub const PRESET_CREATE: &str = "preset/create";
pub const PRESET_DELETE: &str = "preset/delete";
pub const PRESET_GET: &str = "preset/get";
pub const PRESET_UPDATE: &str = "preset/update";
pub const PRESET_PREVIEW: &str = "preset/preview";
pub const TOOL_CATALOG: &str = "tool/catalog";
pub const VCS_PR_LIST: &str = "vcs/pr/list";
pub const VCS_PR_GET: &str = "vcs/pr/get";
/// 一个 PR 的统一 diff（`gh pr diff`）。
pub const VCS_PR_DIFF: &str = "vcs/pr/diff";
/// 在线程目录里跑一条只读的 diff 命令（code-review 记下的那条）：只认 `git diff` /
/// `git show` / `gh pr diff`，不经 shell。
pub const VCS_DIFF: &str = "vcs/diff";
/// 线程项目所在 git 仓库相对 HEAD 的全部改动 + 未跟踪的新文件（受信连接）。
pub const VCS_WORKTREE_DIFF: &str = "vcs/worktree/diff";
pub const SANDBOX_STATUS: &str = "sandbox/status";
pub const SANDBOX_TRACE: &str = "sandbox/trace";
pub const SANDBOX_HTTP: &str = "sandbox/http";
pub const SANDBOX_FLOW: &str = "sandbox/flow";
pub const SANDBOX_SET: &str = "sandbox/set";
pub const SANDBOX_EXPORT: &str = "sandbox/export";
/// 线程每轮改了哪些文件（`search_replace` / `write_file`）；推送 `turn/changes/updated`。
pub const TURN_CHANGES_LIST: &str = "turn/changes/list";
/// 一轮改动的统一 diff。
pub const TURN_CHANGES_DIFF: &str = "turn/changes/diff";
/// 撤销一轮改动（受信连接）：还是那一轮改完样子的文件恢复成原文。
pub const TURN_CHANGES_REVERT: &str = "turn/changes/revert";
/// 线程上插件挂的卡片（按轮次）；推送 `turn/cards/updated`。
pub const TURN_CARDS_LIST: &str = "turn/cards/list";
/// 点卡片上的按钮（受信连接）：跑插件的回调，回一句提示。
pub const TURN_CARDS_ACTION: &str = "turn/cards/action";
pub const SCHEDULE_LIST: &str = "schedule/list";
pub const SCHEDULE_CREATE: &str = "schedule/create";
pub const SCHEDULE_UPDATE: &str = "schedule/update";
pub const SCHEDULE_DELETE: &str = "schedule/delete";
pub const SCHEDULE_RUN: &str = "schedule/run";
/// 连接级推送（不用订阅线程）：定时任务变了，重拉 `schedule/list`。
pub const SCHEDULE_CHANGED: &str = "schedule/changed";
/// 记忆图谱与笔记管理（只给受信连接，见 `handlers/memory.rs`）。
pub const MEMORY_GRAPH: &str = "memory/graph";
pub const MEMORY_SEARCH: &str = "memory/search";
pub const MEMORY_NOTE_GET: &str = "memory/note/get";
pub const MEMORY_NOTE_SAVE: &str = "memory/note/save";
pub const MEMORY_NOTE_CREATE: &str = "memory/note/create";
pub const MEMORY_NOTE_RENAME: &str = "memory/note/rename";
pub const MEMORY_NOTE_MOVE: &str = "memory/note/move";
pub const MEMORY_NOTE_FORGET: &str = "memory/note/forget";
pub const MEMORY_LINK: &str = "memory/link";
pub const MEMORY_UNLINK: &str = "memory/unlink";
/// 连接级推送（只推受信连接）：有记忆笔记变了，重拉 `memory/graph`。
pub const MEMORY_CHANGED: &str = "memory/changed";
pub const SURFACE_LIST: &str = "surface/list";
pub const SURFACE_GET: &str = "surface/get";
pub const SURFACE_ACTION: &str = "surface/action";
pub const SURFACE_WEB: &str = "surface/web";
/// 连接级推送：插件面板增删了、被操作了或正文要重画（`{ id }`），重拉 `surface/get`。
pub const SURFACE_CHANGED: &str = "surface/changed";
pub const STATUS_LIST: &str = "status/list";
/// 连接级推送：状态项增删改了（`{ id }`），重拉 `status/list`。
pub const STATUS_CHANGED: &str = "status/changed";
pub const TOOL_VIEWS: &str = "tool/views";
pub const TOOL_VIEW: &str = "tool/view";
/// 连接级推送：有工具的卡片视图登记或卸下了（`{ name }`），重拉 `tool/views`。
pub const TOOL_VIEWS_CHANGED: &str = "tool/views/changed";
pub const PLUGIN_SETTINGS_LIST: &str = "plugin/settings/list";
pub const PLUGIN_SETTINGS_GET: &str = "plugin/settings/get";
pub const PLUGIN_SETTINGS_SET: &str = "plugin/settings/set";
/// 连接级推送：插件的设置卡登记 / 卸下了或值改了（`{ pluginId }`）。
pub const PLUGIN_SETTINGS_CHANGED: &str = "plugin/settings/changed";
pub const THREAD_START: &str = "thread/start";
pub const THREAD_OPEN: &str = "thread/open";
pub const THREAD_CLOSE: &str = "thread/close";
/// 连接级推送 `thread/closed { threadId }`：某一页关掉了（不管是谁关的：网关自己的 `thread/close`、
/// 终端 `/tab close`、定时任务驱动收闲页）。会话还在盘上，再发消息前先 `thread/open`。
pub const THREAD_CLOSED: &str = "thread/closed";
pub const THREAD_RENAME: &str = "thread/rename";
pub const THREAD_ARCHIVE: &str = "thread/archive";
pub const THREAD_RESTORE: &str = "thread/restore";
pub const THREAD_DELETE: &str = "thread/delete";
pub const THREAD_HISTORY: &str = "thread/history";
pub const THREAD_REWIND: &str = "thread/rewind";
/// 把会话分叉成一份新会话（新开一页、落盘），截到某一轮结束。见 `handlers/thread.rs::fork`。
pub const THREAD_FORK: &str = "thread/fork";
/// 侧边聊天（只读旁问页）：开 / 起草写进主线的笔记 / 写进主线。见 `handlers/side_chat.rs`。
pub const THREAD_ASIDE_START: &str = "thread/aside/start";
pub const THREAD_ASIDE_HANDBACK: &str = "thread/aside/handback";
pub const THREAD_ASIDE_MERGE: &str = "thread/aside/merge";
/// 一条工具结果里的一张图的像素（`item/tool_completed` 的 `attachments` 只带元数据）。
pub const ITEM_IMAGE: &str = "item/image";
pub const THREAD_SUBSCRIBE: &str = "thread/subscribe";
pub const THREAD_UNSUBSCRIBE: &str = "thread/unsubscribe";
pub const THREAD_ENVIRONMENT_GET: &str = "thread/environment/get";
pub const THREAD_MODEL_SET: &str = "thread/model/set";
pub const THREAD_MODEL_REFRESH: &str = "thread/model/refresh";
/// 用户开始打字了：先把这一页下一次请求要用的连接建好。
pub const THREAD_MODEL_PREWARM: &str = "thread/model/prewarm";
pub const THREAD_REASONING_SET: &str = "thread/reasoning/set";
pub const THREAD_APPROVAL_SET: &str = "thread/approval/set";
pub const THREAD_MEMORY_SET: &str = "thread/memory/set";
pub const THREAD_GOAL_SET: &str = "thread/goal/set";
pub const THREAD_GOAL_EDIT: &str = "thread/goal/edit";
pub const THREAD_GOAL_PAUSE: &str = "thread/goal/pause";
/// 接着做暂停的目标。只改状态，不开新的一轮。
pub const THREAD_GOAL_RESUME: &str = "thread/goal/resume";
pub const THREAD_GOAL_COMPLETE: &str = "thread/goal/complete";
pub const THREAD_GOAL_CLEAR: &str = "thread/goal/clear";
pub const THREAD_CONTEXT_COMPACT: &str = "thread/context/compact";
pub const THREAD_CONTEXT_GET: &str = "thread/context/get";
pub const TURN_START: &str = "turn/start";
pub const TURN_ENQUEUE: &str = "turn/enqueue";
pub const TURN_STEER: &str = "turn/steer";
pub const TURN_CANCEL: &str = "turn/cancel";
pub const TURN_QUEUE_LIST: &str = "turn/queue/list";
pub const TURN_QUEUE_REMOVE: &str = "turn/queue/remove";
pub const TURN_QUEUE_STEER: &str = "turn/queue/steer";
pub const PERMISSION_RESOLVE: &str = "permission/resolve";
pub const INTERACTION_RESPOND: &str = "interaction/respond";
pub const ELICIT_RESOLVE: &str = "elicit/resolve";
pub const ELICIT_OPEN: &str = "elicit/open";
pub const MCP_RELOAD: &str = "mcp/reload";
pub const MCP_LIST: &str = "mcp/list";
pub const MCP_RECONNECT: &str = "mcp/reconnect";
pub const MODEL_LIST: &str = "model/list";
/// 订阅通道的账号状态（`auth/status`，**只给受信连接**：里面有账号邮箱）。
pub const AUTH_STATUS: &str = "auth/status";
/// 订阅通道登录（`auth/login`）：后台开始登录，授权页地址立刻回给客户端。
pub const AUTH_LOGIN: &str = "auth/login";
/// 订阅通道登出（`auth/logout`）：撤销 refresh token、清本地 token（注册留着）。
pub const AUTH_LOGOUT: &str = "auth/logout";
/// 中断正在跑的订阅通道登录（`auth/cancel`）。
pub const AUTH_CANCEL: &str = "auth/cancel";
/// 重拉活动账号能用的模型并入模型目录（`auth/models`）。
pub const AUTH_MODELS: &str = "auth/models";
/// 活动账号的订阅额度（`auth/usage`）：已用百分比、周期、套餐名。查不了是 `usage: null`。
pub const AUTH_USAGE: &str = "auth/usage";
/// 连接级推送（只推受信连接）：订阅通道的账号或登录状态变了（`{ provider }`），
/// 重拉 `auth/status`。
pub const AUTH_CHANGED: &str = "auth/changed";

// 设置页（只给受信连接，见 `handlers::settings::is_settings_method`）。
pub const CONFIG_STATUS: &str = "config/status";
pub const CONFIG_GET: &str = "config/get";
pub const CONFIG_SET: &str = "config/set";
pub const CONFIG_ENV: &str = "config/env";
pub const MODEL_GET: &str = "model/get";
pub const MODEL_SAVE: &str = "model/save";
pub const MODEL_DELETE: &str = "model/delete";
pub const MODEL_DEFAULT: &str = "model/default";
pub const MODEL_TEST: &str = "model/test";
pub const PROFILE_GET: &str = "profile/get";
pub const PROFILE_SET: &str = "profile/set";
pub const PROVIDER_LIST: &str = "provider/list";
pub const PROVIDER_SAVE: &str = "provider/save";
pub const PROVIDER_DELETE: &str = "provider/delete";
pub const PROVIDER_MODELS: &str = "provider/models";
pub const PROVIDER_CATALOG: &str = "provider/catalog";
pub const MCP_GET: &str = "mcp/get";
pub const MCP_SAVE: &str = "mcp/save";
pub const MCP_DELETE: &str = "mcp/delete";
pub const MCP_ENABLE: &str = "mcp/enable";
pub const MCP_TOOL_ENABLE: &str = "mcp/tool/enable";
pub const MCP_LOGIN: &str = "mcp/login";
pub const CUA_STATUS: &str = "cua/status";
pub const CUA_ACTION: &str = "cua/action";
pub const BROWSER_STATUS: &str = "browser/status";
pub const PLUGIN_LIST: &str = "plugin/list";
pub const PLUGIN_ENABLE: &str = "plugin/enable";
pub const PLUGIN_DELETE: &str = "plugin/delete";
pub const PLUGIN_CUSTOMIZE: &str = "plugin/customize";
pub const SKILL_LIST: &str = "skill/list";
pub const SKILL_ENABLE: &str = "skill/enable";
pub const SKILL_DELETE: &str = "skill/delete";
pub const SECRET_LIST: &str = "secret/list";
pub const SECRET_SET: &str = "secret/set";
pub const SECRET_DELETE: &str = "secret/delete";
pub const PAIRING_LIST: &str = "pairing/list";
pub const PAIRING_RESOLVE: &str = "pairing/resolve";
pub const PAIRING_REVOKE: &str = "pairing/revoke";
pub const PAIRING_ACCEPT: &str = "pairing/accept";
pub const DEVICE_LIST: &str = "device/list";
pub const DEVICE_ADD: &str = "device/add";
pub const DEVICE_REVOKE: &str = "device/revoke";
pub const SLASH_LIST: &str = "slash/list";
pub const SLASH_EXECUTE: &str = "slash/execute";
pub const IMAGE_INPUTS_SYNC: &str = "imageInputs/sync";
pub const IMAGE_INPUTS_PUT: &str = "imageInputs/put";

/// 一个线程启动的子代理（当前状态，和推送 `subagent/updated` 的 `agent` 同形）。
pub const SUBAGENT_LIST: &str = "subagent/list";
/// 一个子代理的对话事件（和推送 `subagent/event` 的 `event` 同形）。只在内存里：
/// Dock 重启后没有。
pub const SUBAGENT_HISTORY: &str = "subagent/history";
/// 用户对子代理说一句：在跑就在下一步读到，空闲就开下一轮。
pub const SUBAGENT_SEND: &str = "subagent/send";
/// 打断子代理这一轮（留着，能接着聊）。
pub const SUBAGENT_INTERRUPT: &str = "subagent/interrupt";
/// 收掉子代理（不能再接着聊）。
pub const SUBAGENT_STOP: &str = "subagent/stop";
/// 把一个停下的子代理转成独立会话（docs/SUBAGENT-FORK.md 第 3 节）。
pub const SUBAGENT_PROMOTE: &str = "subagent/promote";
/// 单独给一个子代理设审批档位（inherit / ask / auto）。
pub const SUBAGENT_APPROVAL_SET: &str = "subagent/approval/set";

/// 一个线程的后台任务（当前状态，和推送 `job/updated` 的 `job` 同形）。
pub const JOB_LIST: &str = "job/list";
/// 一条后台任务的输出（落盘文件的结尾）。
pub const JOB_OUTPUT: &str = "job/output";
/// 停下一条在跑的后台任务。
pub const JOB_KILL: &str = "job/kill";

/// 一个线程起的工作流 run（当前状态，和推送 `workflow/updated` 的 `run` 同形）。
pub const WORKFLOW_LIST: &str = "workflow/list";
/// 能启动的工作流目录（内置 + 磁盘），每份带整段脚本。不需要开会话。
pub const WORKFLOW_CATALOG: &str = "workflow/catalog";
/// 一条 run 启动时那份脚本的流程图（同 `rhai/outline` 的结果）。只认起它的那一页。
pub const WORKFLOW_OUTLINE: &str = "workflow/outline";
/// 用 Rhai 语法树看一份脚本：`meta`、流程图节点和 register_tool 登记。不需要开会话。
pub const RHAI_OUTLINE: &str = "rhai/outline";
/// 停下一条在跑的 run（连同它派的子代理）。
pub const WORKFLOW_STOP: &str = "workflow/stop";

pub const BROWSER_VIEW_OPEN: &str = "browser/view/open";
pub const BROWSER_VIEW_INPUT: &str = "browser/view/input";
pub const BROWSER_VIEW_NAVIGATE: &str = "browser/view/navigate";
pub const BROWSER_VIEW_CLOSE: &str = "browser/view/close";
/// 面板大小变了：按新的 CSS 尺寸和设备像素比改页面视口（agent 看到的也一起变）。
pub const BROWSER_VIEW_RESIZE: &str = "browser/view/resize";
/// 面板的标签栏：切到 / 新开 / 关掉会话的一个标签页（经浏览器 MCP，agent 也跟着切）。
pub const BROWSER_VIEW_TAB: &str = "browser/view/tab";
/// 有头浏览器（`[browser] headed`）：把它的窗口切到最前，用户直接在真窗口里操作。
pub const BROWSER_VIEW_FOCUS: &str = "browser/view/focus";
/// 推送：一帧画面（base64 JPEG + 视口元数据）。
pub const BROWSER_VIEW_FRAME: &str = "browser/view/frame";
/// 推送：视图换了标签页，或页面地址 / 标题变了。
pub const BROWSER_VIEW_STATUS: &str = "browser/view/status";
/// 推送：会话的标签页列表变了（`tabs`：`[{targetId, url, title, active}]`，按标签栏顺序）。
pub const BROWSER_VIEW_TABS: &str = "browser/view/tabs";
/// 推送：视图结束了（`reason`：`no_tab` 会话的标签页都关了 / `browser_exited`）。
pub const BROWSER_VIEW_CLOSED: &str = "browser/view/closed";

/// 桌面（CUA）面板的实时画面：agent 正在操作的窗口，经 cua-driver 只截图。
/// `windows` / `pin` / `input` 能钉住一个窗口并操作它（能力 `desktopControl`）。
pub const DESKTOP_VIEW_OPEN: &str = "desktop/view/open";
pub const DESKTOP_VIEW_CLOSE: &str = "desktop/view/close";
pub const DESKTOP_VIEW_WINDOWS: &str = "desktop/view/windows";
pub const DESKTOP_VIEW_PIN: &str = "desktop/view/pin";
pub const DESKTOP_VIEW_INPUT: &str = "desktop/view/input";
/// 推送：一帧画面（base64 PNG + 窗口信息 + `source`：`agent` / `front` / `pin`）。
pub const DESKTOP_VIEW_FRAME: &str = "desktop/view/frame";
/// 推送：视图结束了（`reason`：`driver_unavailable` / `replaced`）。
pub const DESKTOP_VIEW_CLOSED: &str = "desktop/view/closed";
/// 推送：agent 做了一次桌面动作——光标在窗口里的相对位置（0–1）+ 动作类型。
pub const DESKTOP_VIEW_CURSOR: &str = "desktop/view/cursor";
/// 推送：画面状态变了（`state`：`live` / `no_window` / `capture_failed`，带 `message`）。
pub const DESKTOP_VIEW_STATUS: &str = "desktop/view/status";

/// 只读看会话工作区：列一层目录 / 读一个文件 / 按名字找文件。
pub const FS_LIST: &str = "fs/list";
pub const FS_READ: &str = "fs/read";
pub const FS_FIND: &str = "fs/find";
/// 选目录：列这台机器上任意一个绝对路径下的子目录（远程 GUI 新建会话用）。只认受信连接。
pub const FS_DIRS: &str = "fs/dirs";
pub const FS_WRITE: &str = "fs/write";
pub const FS_MKDIR: &str = "fs/mkdir";
pub const FS_RENAME: &str = "fs/rename";
pub const FS_TRASH: &str = "fs/trash";
pub const FS_UPLOAD: &str = "fs/upload";

/// MCP Apps 宿主接口：带界面的工具 / 读界面资源 / 界面发起的调用 / 模型调用的原始结果 /
/// 界面交给模型的上下文。
pub const MCP_APP_TOOLS: &str = "mcp/app/tools";
pub const MCP_APP_RESOURCE: &str = "mcp/app/resource";
pub const MCP_APP_READ: &str = "mcp/app/read";
pub const MCP_APP_CALL: &str = "mcp/app/call";
pub const MCP_APP_RESULT: &str = "mcp/app/result";
pub const MCP_APP_CONTEXT: &str = "mcp/app/context";
/// 界面自己的工具：桌面端报上来（`expose`）、送回调用结果（`result`）；Dock 推调用（`call`）。
pub const MCP_APP_VIEW_EXPOSE: &str = "mcp/app/view/expose";
pub const MCP_APP_VIEW_RESULT: &str = "mcp/app/view/result";
pub const MCP_APP_VIEW_CALL: &str = "mcp/app/view/call";
pub const IMAGE_INPUTS_LIMITS_VERSION: u32 = 3;

#[derive(Clone, Debug)]
pub struct RpcError {
    pub code: i32,
    pub message: String,
    pub details_code: &'static str,
}

impl RpcError {
    pub fn method_not_found(method: &str) -> Self {
        Self {
            code: -32601,
            message: format!("method not found: {method}"),
            details_code: "method_not_found",
        }
    }

    pub fn invalid_params(message: impl Into<String>) -> Self {
        Self {
            code: -32602,
            message: message.into(),
            details_code: "invalid_params",
        }
    }

    pub fn app(details_code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code: -32000,
            message: message.into(),
            details_code,
        }
    }

    pub fn into_value(self) -> Value {
        json!({
            "code": self.code,
            "message": self.message,
            "details": { "code": self.details_code }
        })
    }
}

#[allow(dead_code)]
pub fn json_error(details_code: &'static str, message: impl Into<String>) -> Value {
    json!({ "error": { "code": details_code, "message": message.into() } })
}

#[derive(Serialize)]
pub struct HttpErrorBody {
    pub error: HttpErrorInner,
}

#[derive(Serialize)]
pub struct HttpErrorInner {
    pub code: &'static str,
    pub message: String,
}

pub fn http_error(code: &'static str, message: impl Into<String>) -> HttpErrorBody {
    HttpErrorBody {
        error: HttpErrorInner {
            code,
            message: message.into(),
        },
    }
}
