// 界面层的数据形状，由 dock.1 事件投影过来（见 dock/store.ts）。

export interface SessionSummary {
  /** dock.1 的 threadId = 落盘会话 id。 */
  id: string;
  projectId: string;
  title: string;
  /** agent 预设的显示名，会话头的 chip 显示它（如「编码」）。创建时定下，不中途换。 */
  preset: string;
  presetId: string | null;
  /** 这一页的当前目录（工作树里的页是工作树里的路径）：相对路径按它解析。 */
  cwd: string;
  /** 会话归在哪个项目下（工作区的项目目录）：侧栏按它分组。工作树里的页也归原项目。 */
  home: string;
  /** 在 Dock 里开着（占一页，能直接发消息）。 */
  open: boolean;
  updatedAt: number;
  /** 派过的子代理数（内存里的 + 落盘的；老 Dock 没有就是 0）。 */
  subagentCount: number;
  /** 正在跑的子代理数（只有开着的页才可能不为 0）。 */
  subagentsRunning: number;
  /** 日常聊天：没选项目开的（目录是 Dock 给它建的空目录）。 */
  chat: boolean;
  /** 从哪分出来的（docs/SUBAGENT-FORK.md 第 4 节）；根会话、老 Dock 是 `null`。 */
  lineage: import("dock-core").Lineage | null;
}

export interface Project {
  /** `${presetId}:${cwd}`：同一目录在不同预设下各算一个项目节点。 */
  id: string;
  name: string;
  /** 工作目录；每个会话跟随自己所属项目的 cwd。 */
  path: string;
  sessions: SessionSummary[];
  /** 置顶（GUI 本地记的）：排在同组最上面。 */
  pinned?: boolean;
  /** 这个预设下所有日常聊天合成的节点（`path` 为空）：侧栏「项目」不列它。 */
  chat?: boolean;
}

/** 侧栏最外层：预设 → 项目 → 会话。 */
export interface PresetGroup {
  id: string;
  label: string;
  projects: Project[];
}

/** 不绑项目的会话（日常聊天 + 总控）专用的内置预设：Master。和目录绑死（Dock 侧 `bound_preset`）。 */
export const MASTER_PRESET = "master";

/**
 * 这种会话能选的预设：不绑项目的只有 Master（连的是还没有 Master 的老 Dock 就照旧全列），
 * 项目里的去掉 Master。
 */
export function presetsFor(list: PresetOption[], chat: boolean): PresetOption[] {
  const usable = list.filter((p) => p.available);
  if (!chat) return usable.filter((p) => p.id !== MASTER_PRESET);
  const master = usable.filter((p) => p.id === MASTER_PRESET);
  return master.length ? master : usable;
}

export interface PresetOption {
  id: string;
  label: string;
  description: string;
  origin: "shipped" | "user" | "project";
  /** agent.yml 里记的图标名（自定义预设）；内置的没有，按 id 用语义图标。 */
  icon?: string | null;
  /** 内置预设的 id；`origin` 不是 shipped 时是用户改过的覆盖层，删掉 = 恢复内置。 */
  builtin?: boolean;
  available: boolean;
  error?: string | null;
  /** 新对话页选中它时给的示例提问（Dock `presetScopes` 起才有）。 */
  starters?: string[];
}

/** 预设编辑器里的一个子代理（`agents/<id>.yml`）。`tools`：`null` = 全部工具，`[]` = 不用。 */
export interface SubagentDraft {
  id: string;
  name: string;
  description: string;
  persona: string;
  tools: string[] | null;
  replacePrompt: boolean;
  listings: boolean;
  /** 只读角色（explore / plan）：给了 bash 也只放行只读命令，别的问用户，自动批准也不算。 */
  readOnly?: boolean;
  /** 常驻工具（全名或 `前缀*`）：本来按需的工具直接进它的工具表。不传 = 保持原样。 */
  residentTools?: string[];
  /** 按需工具；`null` = 继承所属预设的。不传 = 保持原样。 */
  onDemandTools?: string[] | null;
  /** 常驻角色：空闲下来也不参与 15 分钟回收清扫。观察者一类的角色要整场会话保持可继续。 */
  keepAlive?: boolean;
  /** 内置预设自带的角色：删不掉、id 不能改。 */
  builtin: boolean;
  /** 这次编辑里新建的（id 还能改）。 */
  fresh?: boolean;
}

/** `preset/get` 的整份定义（编辑器的草稿同形）。 */
export interface PresetDraft {
  name: string;
  description: string;
  icon: string | null;
  order: number | null;
  persona: string;
  replacePrompt: boolean;
  tools: string[] | null;
  /** 常驻工具（全名或 `前缀*`）：按需工具、MCP 工具直接进工具表。 */
  residentTools?: string[];
  /** 按需工具：不进工具表，经 search_tool / use_tool 调。`null` = 不设名单。 */
  onDemandTools?: string[] | null;
  /** 看得到的技能（名字或 `前缀*`）；`null` = 全部。 */
  skills?: string[] | null;
  /** 能用的 MCP 服务；`null` = 全部开着的。 */
  mcpServers?: string[] | null;
  /** 生效的行为插件（`.dock/plugins/<id>`）；`null` = 全部已加载的。 */
  plugins?: string[] | null;
  /** Claude Code / Codex 格式的 hooks；`null` = 默认（跑），`false` = 不跑。 */
  hooks?: boolean | null;
  /** 新对话页的示例提问（最多 6 条）。 */
  starters?: string[];
  /** 子代理分组：同组的孩子能直接互发，`task` 派组里的角色自动入组。老 Dock 没有。 */
  teams?: TeamDraft[];
  /** 大家都看的共享状态（工作区文件 / 记忆笔记）和谁来写。老 Dock 没有。 */
  sharedState?: SharedStateDraft[];
  agents: SubagentDraft[];
}

/** 预设里的一组子代理（`agent.yml` 的 `teams`）。 */
export interface TeamDraft {
  name: string;
  /** 角色 id；一个角色只能在一组。 */
  members: string[];
  /** 枢纽：组员每一跳的结论直接发给它。 */
  hub?: string | null;
  note?: string;
}

/** 一份共享状态（`agent.yml` 的 `shared_state`）：`path` 和 `memory` 二选一。 */
export interface SharedStateDraft {
  /** 工作区里的相对路径；目录以 `/` 结尾。 */
  path?: string | null;
  /** 工作区记忆里的一篇主题笔记（文件名，不带 `.md`）。 */
  memory?: string | null;
  /** 谁写：角色 id，或 `main`（主代理）；空 = 谁都可以写。 */
  owner?: string | null;
  note?: string;
}

/** `preset/preview`：开新会话时模型第一次采样收到的完整请求（不发）。 */
export interface PresetPreview {
  presetId: string;
  role: string | null;
  cwd: string;
  model: string;
  system: { text: string; tokens: number; parts: { id: string; text: string; tokens: number }[] };
  tools: { name: string; description: string; parameters: unknown; tokens: number }[];
  messages: { kind: "reminder" | "user"; text: string; tokens: number }[];
  totals: { system: number; tools: number; messages: number; all: number };
  notes: string[];
}

export interface PresetDetail extends PresetDraft {
  id: string;
  origin: "shipped" | "user" | "project";
  builtin: boolean;
  available: boolean;
  error: string | null;
  /** 落盘的 agent.yml；内置没改过为 null。 */
  path: string | null;
}

/** `tool/catalog` 的一项：预设能选的工具（不含 MCP）。 */
export interface CatalogTool {
  name: string;
  summary: string;
  kind: "resident" | "deferred" | "dynamic" | "mcp";
  /** 发给模型的完整描述（老 Dock 没有）。 */
  description?: string;
  /** 参数的 JSON Schema；解析不了是 null（老 Dock 没有）。 */
  parameters?: unknown;
  /** MCP 工具所在的服务（`includeMcp` 时才有 MCP 行）。 */
  server?: string | null;
}

export interface ComposerSettings {
  /** 审批模式：`ask` 请求批准 / `auto` 自动批准。 */
  approval: string;
  model: string;
  modelId: string;
  /** 可选模型（`thread/environment/get` 的 `model.options`），按会话切换。 */
  /** 走订阅通道的模型带 `authProvider`（老 Dock 没有这个字段）。 */
  models: { id: string; label: string; authProvider?: string | null }[];
  /** 推理强度 id（none / low / …，各模型不同）；空 = 没指定，由上游定。 */
  reasoning: string;
  reasoningOptions: string[];
  /** 模型自己的默认档；空 = 不发，由上游定。老 Dock 不报。 */
  reasoningDefault?: string;
  /** 这一页的目标（`environment.goal`）；没有为 `null`。 */
  goal: GoalInfo | null;
  /** 下一次请求的上下文占用（`environment.context`）；还没拿到为 `null`。 */
  context: ContextUsage | null;
}

export interface GoalInfo {
  /** `completed`：模型报了完成，标题和最后一条进展还留着。 */
  status: "active" | "paused" | "completed";
  summary: string;
  /** 模型最近一次 `update_goal` 报的进展。 */
  progress: string;
  /** 拿到时已经跑了多久（暂停不算）。 */
  elapsedMs: number;
  /** 这个目标用掉的请求数。 */
  requests: number;
  /** 用户用 `/goal budget` 设的上限；不限为 `null`。 */
  budget: { requests?: number; ms?: number } | null;
  /** 拿到的时刻（`Date.now()`）：`active` 时界面从这里往上走表。 */
  at: number;
}

export interface ContextUsage {
  used: number;
  total: number;
  percent: number;
  /** 到这个百分比自动压缩。 */
  triggerPercent: number;
}

/** `thread/context/get` 的一组明细。 */
export interface ContextDetailGroup {
  heading: string;
  rows: { label: string; tokens: number | null; note: string | null }[];
}

/** 上下文窗口的一片（互不重叠，加起来是整个窗口）。 */
export interface ContextSlice {
  id: "system" | "tools" | "messages" | "overhead" | "free";
  label: string;
  /** `prefix` 每轮原样重发；`session` 随对话增长。 */
  group: "prefix" | "session" | "free";
  tokens: number;
  note: string | null;
  /** 已算在这一片里的子项（技能在系统提示里、规约在消息里）。 */
  includes: { label: string; tokens: number; note: string | null }[];
  detail: ContextDetailGroup[];
}

/** 这个会话到现在一共用了多少（所有轮次、含子代理）。 */
export interface SessionUsage {
  calls: number;
  /** 全部输入，含命中缓存的。 */
  input: number;
  cached: number;
  output: number;
  reasoning: number;
}

export interface ContextBreakdown {
  /** 老 Dock 不报是 `null`。 */
  usage: SessionUsage | null;
  model: string;
  used: number;
  total: number;
  percent: number;
  triggerPercent: number;
  triggerTokens: number;
  compactions: number;
  slices: ContextSlice[];
  /** 按需加载、不占窗口的工具（MCP / 本地按需）。 */
  onDemand: { id: string; label: string; note: string | null; detail: ContextDetailGroup[] }[];
}

/**
 * 输入框里待发的一张图：已经规范成网关收的样子（PNG / JPEG / WebP、≤ 2MB、边长 ≤ 4096），
 * `digest` 是字节的 SHA-256 十六进制。`url` 是本地预览（object URL），不发给 Dock。
 */
export interface ImageInput {
  url: string;
  mimeType: string;
  width: number;
  height: number;
  byteLength: number;
  digest: string;
  base64: string;
}

/** `slash/list` 的一条。`surface`：`gateway` 这里能跑；`terminal` 只能在 Dock 终端；`embed` 是网页宿主截图。 */
export interface SlashCommand {
  name: string;
  display: string;
  aliases: string[];
  description: string;
  takesArgs: boolean;
  surface: "gateway" | "terminal" | "embed";
  /** `command` 是终端的命令；`prompt` / `tool` / `overlay` / `slot` 是扩展登记的。 */
  kind: string;
}

/** Dock 命令表里跟桌面端有关的两样。终端命令桌面端不列也不跑，只用来说明「这是终端里的」。 */
export interface CommandTable {
  /** 技能、工作流、插件登记的，各端共用。 */
  extensions: SlashCommand[];
  /** 只有终端认的命令名（含别名）。 */
  terminal: string[];
}

/** 跑一条扩展命令（`slash/execute`）的结果。 */
export type SlashResult =
  | { kind: "submitted" }
  | { kind: "filled"; fill: string }
  | { kind: "notice"; title: string; body: string }
  | { kind: "openSlot"; slot: string }
  | { kind: "passthrough" };
