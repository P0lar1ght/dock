// dock.1 线程事件的类型化契约。来源：dock-gateway 的 `transcript.rs`（每个
// `push` 的方法名与载荷）。实时推送（`method` + 平铺的 `params`）和
// `thread/history` 的 `events`（`method` + `payload` + `seq`）都先过
// `parseEvent`，之后只和这里的类型打交道。

/** 每条事件共有的字段。`at` 是毫秒时间戳（网关给的是毫秒数字串）。 */
export interface EventBase {
  seq: number;
  threadId: string;
  turnId: string;
  at: number;
}

export type TurnEndStatus = 'completed' | 'cancelled' | 'failed';
/** `denied`：用户在权限门拒绝了这次调用（工具没跑）。 */
export type ToolEndStatus = 'completed' | 'failed' | 'cancelled' | 'denied';
/** 谁替用户做的这次权限决定：判断模型放行，或无人值守时等审批超时。 */
export type ToolApprovalBy = 'judge' | 'timeout';

export interface ImageAttachment {
  type: 'image';
  mimeType: string;
  width: number;
  height: number;
  byteLength: number;
}

/**
 * 用户消息里的一张图：除了元数据还有内容摘要（sha256 十六进制）。
 *
 * 摘要用来取像素：`item/image { threadId, digest }`（客户端刷新后没有本地预览时用）。
 * 老网关不带这个字段 → 拿不到像素，只显示尺寸。
 */
export interface UserImage extends ImageAttachment {
  /** 在这条消息里的位置。 */
  index: number;
  /** 内容的 sha256（十六进制）。 */
  digest: string;
}

/** 工具结果里的一张图（截图等）：只有元数据，像素用 `item/image { itemId, index }` 取。 */
export interface ToolImage extends ImageAttachment {
  /** 在这次工具结果里的位置；空图不投影也不占号，所以不能按数组下标算。 */
  index: number;
}

export interface Question {
  id: string;
  header: string;
  question: string;
  options: { label: string; description: string; recommended: boolean }[];
  /** 多选题：可以选多个选项。旧网关不带这个字段，算单选。 */
  multiSelect: boolean;
}

export type CompactionStatus = 'running' | 'completed' | 'failed' | 'cancelled';
/** `memory` 整理记忆 → `summary` 生成摘要 → `apply` 替换历史。 */
export type CompactionPhase = 'memory' | 'summary' | 'apply';

/** 一次压缩的进展：`context/compacted` 推送与 `context.lastCompaction` 同一个外形。 */
export interface CompactionProgress {
  status: CompactionStatus;
  trigger: 'auto' | 'manual';
  phase: CompactionPhase;
  /** 第几次尝试，从 1 起。 */
  attempt: number;
  maxAttempts: number;
  /** 上一次尝试为什么没成（重试时才有）。 */
  retryReason: string | null;
  /** 这次尝试摘要已输出的 token（估算）。 */
  outputTokens: number;
  beforeTokens: number;
  /** 压成了才有。 */
  afterTokens: number | null;
  elapsedMs: number;
  /** 失败原因（`status === 'failed'`）。 */
  error: string | null;
}

/** `context/compacted` 的载荷（或 `context.lastCompaction`）→ 进展。认不出状态返回 `null`。 */
export function parseCompaction(params: Record<string, unknown>): CompactionProgress | null {
  const status = str(params.status);
  if (!['running', 'completed', 'failed', 'cancelled'].includes(status)) return null;
  const after = params.afterTokens;
  return {
    status: status as CompactionStatus,
    trigger: oneOf(params.trigger, ['auto', 'manual'] as const, 'auto'),
    phase: oneOf(params.phase, ['memory', 'summary', 'apply'] as const, 'summary'),
    attempt: num(params.attempt) || 1,
    maxAttempts: num(params.maxAttempts) || 1,
    retryReason: str(params.retryReason) || null,
    outputTokens: num(params.outputTokens),
    beforeTokens: num(params.beforeTokens),
    afterTokens: after == null ? null : num(after),
    elapsedMs: num(params.elapsedMs),
    error: str(params.error) || null,
  };
}

export type SubagentStatus = 'running' | 'idle' | 'completed' | 'failed' | 'cancelled';

/** 在跑的子代理此刻在做什么（快照；实时的从它的对话里算，见 `subagents.ts`）。 */
export type SubagentActivity =
  | { kind: 'tool'; toolName: string; arguments: Record<string, unknown> }
  | { kind: 'replying' }
  | { kind: 'thinking' };

/** 会话 / 子代理的来源（docs/SUBAGENT-FORK.md 第 4 节）：出生时写一次，永不修改。 */
export interface Lineage {
  /** 父会话 id。 */
  parent: string;
  /** 整棵树的根会话 id。 */
  root: string;
  /** 分叉点：父会话第几条显示事件之后；`turn` 是第几条用户消息（从 0 数）。 */
  at: { events: number; turn: number | null };
  /** 带了完整历史（`fork`），还是空白起步（`empty`）。 */
  context: 'fork' | 'empty';
  /** `self`（沿用父会话的身份），或预设角色名。 */
  agent: string;
  by: 'model' | 'user' | 'workflow' | 'plugin';
  /** 模型 / 工作流派的：那次 `task` 的工具调用 id，或工作流的 run id。 */
  task: string | null;
  /** 出生时刻（unix 毫秒）。 */
  time: number;
  /** 升格：这个会话是从哪个子代理（agent id）接着来的；不是升格来的是 `null`。 */
  from: string | null;
  /** 升格的时刻（unix 毫秒）。 */
  promoted: number | null;
  /** 分出来时隔离进了工作树：那棵树的基线提交；共用工作区的是 `null`。 */
  base: string | null;
}

/** 一次回流：结果 / 笔记并进了哪个会话的哪里。 */
export interface LineageMerge {
  session: string;
  events: number;
  time: number;
  kind: 'result' | 'note';
}

/** `lineage` 字段 → 来源；没有（根会话、老 Dock）返回 `null`。 */
export function parseLineage(raw: unknown): Lineage | null {
  const l = obj(raw);
  const parent = str(l.parent);
  if (!parent) return null;
  const at = obj(l.at);
  return {
    parent,
    root: str(l.root) || parent,
    at: { events: num(at.events), turn: typeof at.turn === 'number' ? at.turn : null },
    context: oneOf(l.context, ['fork', 'empty'] as const, 'empty'),
    agent: str(l.agent),
    by: oneOf(l.by, ['model', 'user', 'workflow', 'plugin'] as const, 'model'),
    task: str(l.task) || null,
    time: num(l.time),
    from: str(l.from) || null,
    promoted: typeof l.promoted === 'number' ? l.promoted : null,
    base: str(l.base) || null,
  };
}

function parseMerges(raw: unknown): LineageMerge[] {
  return list(raw).flatMap((m) => {
    const o = obj(m);
    const session = str(o.session);
    if (!session) return [];
    return [{ session, events: num(o.events), time: num(o.time), kind: oneOf(o.kind, ['result', 'note'] as const, 'result') }];
  });
}

/** 一个子代理：`subagent/updated` 的 `agent`、`subagent/list` 的一项。 */
export interface SubagentInfo {
  agentId: string;
  /** 派它的那次 `task` 调用；workflow 派的是 `null`。 */
  toolCallId: string | null;
  subagentType: string;
  /** 预设里的显示名（如「探索」）。 */
  role: string;
  description: string;
  /** `idle`：这一轮做完了，还能接着聊；`completed`：收掉了。 */
  status: SubagentStatus;
  startedAt: number;
  /** 在跑时是到那次快照为止；停下就定住。 */
  durationMs: number;
  toolCalls: number;
  /** 最近一轮的回复（网关截到 4000 字）。 */
  output: string;
  error: string | null;
  activity: SubagentActivity | null;
  /** 只在盘上（不在 Dock 内存里）：会话关过、Dock 重启过、早就收掉的。发消息会同一个 id 接着聊。 */
  persisted: boolean;
  /** 审批档位：`inherit` 跟这一页走（默认）/ `ask` / `smart`（智能授权）/ `auto`（`subagent/approval/set` 单独设的）。 */
  approval: SubagentApproval;
  /** 它的角色是只读的（落在自动批准上时，会改东西的命令直接拒）。关着的线程一律 `false`。 */
  readOnly: boolean;
  /** 它自己那份上下文的占用。没算出来（没跑过一步 / 没有模型配置）时是 `null`。 */
  context: SubagentContext | null;
  /** 它实际在用的模型（workflow 的 `agent(model:)` 覆写优先，否则父会话的）。 */
  model: string | null;
  /** 它实际在用的推理强度。 */
  effort: string | null;
  /** 来源：从哪个会话的哪一刻派出来的。老 Dock 没有（`null`）。 */
  lineage: Lineage | null;
  /** 归谁管：派它的会话 id。升格成独立会话后没有。 */
  owner: string | null;
  /** 回流：每次把结果交回父会话。 */
  merges: LineageMerge[];
  /** 升格成了哪个独立会话（之后不再归父会话管）。 */
  promotedTo: string | null;
}

/** 一个子代理的上下文占用。算法跟主会话同一套。 */
export interface SubagentContext {
  /** 已用 token。 */
  used: number;
  /** 上下文窗口。 */
  window: number;
  /** 自动压缩门槛（窗口 × 85%）。 */
  compactAt: number;
}

export type SubagentApproval = 'inherit' | 'ask' | 'smart' | 'auto';

/** `subagent/updated` 的 `agent`（或 `subagent/list` 的一项）→ 子代理。没有 id 返回 `null`。 */
export function parseSubagent(raw: Record<string, unknown>): SubagentInfo | null {
  const agentId = str(raw.agentId);
  if (!agentId) return null;
  const a = obj(raw.activity);
  const c = obj(raw.context);
  const kind = str(a.kind);
  const activity: SubagentActivity | null =
    kind === 'tool'
      ? { kind, toolName: str(a.toolName), arguments: obj(a.arguments) }
      : kind === 'replying' || kind === 'thinking'
        ? { kind }
        : null;
  return {
    agentId,
    toolCallId: str(raw.toolCallId) || null,
    subagentType: str(raw.subagentType),
    role: str(raw.role) || str(raw.subagentType),
    description: str(raw.description),
    status: oneOf(raw.status, ['running', 'idle', 'completed', 'failed', 'cancelled'] as const, 'running'),
    startedAt: num(raw.startedAt),
    durationMs: num(raw.durationMs),
    toolCalls: num(raw.toolCalls),
    output: str(raw.output),
    error: str(raw.error) || null,
    activity,
    persisted: raw.persisted === true,
    approval: oneOf(raw.approval, ['inherit', 'ask', 'smart', 'auto'] as const, 'inherit'),
    readOnly: raw.readOnly === true,
    context:
      num(c.window) > 0
        ? { used: num(c.used), window: num(c.window), compactAt: num(c.compactAt) }
        : null,
    model: str(raw.model) || null,
    effort: str(raw.effort) || null,
    lineage: parseLineage(raw.lineage),
    owner: str(raw.owner) || null,
    merges: parseMerges(raw.merges),
    promotedTo: str(raw.promotedTo) || null,
  };
}

/** 一轮里 agent 用编辑工具（`search_replace` / `write_file`）改过的一个文件。 */
export interface TurnFileChange {
  /** 在会话目录里的是相对路径。 */
  path: string;
  absPath: string;
  status: 'added' | 'modified' | 'deleted';
  added: number;
  removed: number;
  /** 没存原文（太大、不是文本）：行数不算、撤销不了。 */
  skipped: string | null;
  /** 改了名 / 挪了地方：原来的路径。行数是和原来那个文件比的。 */
  renamedFrom: string | null;
  /** 说不准是不是这一轮改的（别的会话那时也在这里跑着命令），撤销不动它。 */
  unsure: boolean;
  /** 哪几次调用改的它，先发生的在前。旧版 Dock 不给，是空的。 */
  calls: TurnFileCall[];
}

/** 一次调用对一个文件的改动。 */
export interface TurnFileCall {
  /** 对话流里那次调用的 `itemId`；子代理的在它自己的对话里（看 `agentId`）。 */
  itemId: string;
  toolName: string;
  /** 编辑工具改的 / 别的调用跑的时候变的 / 后台任务跑的时候变的。 */
  via: 'edit' | 'command' | 'background';
  agentId: string | null;
  added: number;
  removed: number;
}

/** 整批进出的文件（切分支、拉取、克隆、删掉整个仓库）：只数个数。 */
export interface TurnGitMove {
  itemId: string;
  /**
   * `checkout` / `pull` / `merge` / `rebase` / `reset`；`clone` / `worktree`（新检出的）、
   * `add`（现成的仓库挪了进来）、`remove`（整个仓库删了）。
   */
  op: string;
  files: number;
  /** 哪个仓库；`null` = 会话所在的那个。 */
  dir: string | null;
}

/** 一轮的文件改动：`turn/changes/updated` 的 `changes`、`turn/changes/list` 的一项。 */
export interface TurnChanges {
  turnId: string;
  /** 空 = 改了又改回去了（或全撤销成原样）。 */
  files: TurnFileChange[];
  added: number;
  removed: number;
  reverted: boolean;
  git: TurnGitMove[];
  /** 改得太多、没列出来的文件数。 */
  omitted: number;
}

/** `turn/changes/updated` 的 `changes`（或 `turn/changes/list` 的一项）→ 改动。没有 turnId 返回 `null`。 */
export function parseTurnChanges(raw: Record<string, unknown>): TurnChanges | null {
  const turnId = str(raw.turnId);
  if (!turnId) return null;
  const files = Array.isArray(raw.files) ? raw.files : [];
  return {
    turnId,
    files: files.map((f) => {
      const o = obj(f);
      return {
        path: str(o.path),
        absPath: str(o.absPath) || str(o.path),
        status: oneOf(o.status, ['added', 'modified', 'deleted'] as const, 'modified'),
        added: num(o.added),
        removed: num(o.removed),
        skipped: str(o.skipped) || null,
        renamedFrom: str(o.renamedFrom) || null,
        unsure: o.unsure === true,
        calls: (Array.isArray(o.calls) ? o.calls : []).map((c) => {
          const call = obj(c);
          return {
            itemId: str(call.itemId),
            toolName: str(call.toolName),
            via: oneOf(call.via, ['edit', 'command', 'background'] as const, 'edit'),
            agentId: str(call.agentId) || null,
            added: num(call.added),
            removed: num(call.removed),
          };
        }),
      };
    }),
    added: num(raw.added),
    removed: num(raw.removed),
    reverted: raw.reverted === true,
    git: (Array.isArray(raw.git) ? raw.git : []).map((g) => {
      const o = obj(g);
      return { itemId: str(o.itemId), op: str(o.op), files: num(o.files), dir: typeof o.dir === 'string' ? o.dir : null };
    }),
    omitted: num(raw.omitted),
  };
}

export type WorkflowStatus = 'running' | 'completed' | 'failed' | 'cancelled' | 'paused';
export type WorkflowAgentStatus = 'running' | 'completed' | 'failed' | 'cancelled';

/** run 里的一个子代理（一次 `agent()`）。它的对话按 `agentId` 去 `subagent/*` 取。 */
export interface WorkflowAgentRow {
  agentId: string;
  /** `agent(label:)`，没给就是角色名。 */
  label: string;
  /** `agent(title:)`：它在做什么。脚本没写、老网关不报是 `null`。 */
  title: string | null;
  /** 属于哪个阶段；脚本没声明阶段时为 `null`。 */
  phase: string | null;
  status: WorkflowAgentStatus;
  durationMs: number;
  tokensUsed: number;
  /** 它最后一次回报（网关截到 2000 字）；失败时是错误原因。 */
  latestReport: string | null;
  /** 做完交回了什么（「6 条论据」）；数不出来是 `null`。 */
  outcome: string | null;
}

/** 走过的一步。 */
export interface WorkflowPhaseRun {
  title: string;
  /** 这一步里脚本最后 `log()` 的那句：这一步的结论。 */
  note: string | null;
  /** 正在走的算到那次推送，走完定住。 */
  durationMs: number;
}

/** `complete()` 的结果里认得的几样，给界面分开摆。 */
export interface WorkflowResultView {
  /** 脚本自己定的结局：`clean` / `partial` / `verified`… */
  status: string | null;
  /** 产出的文件（绝对路径）。 */
  path: string | null;
  /** 一两句结论。 */
  summary: string | null;
  /** 正文（Markdown）。 */
  report: string | null;
}

/** 一条工作流 run：`workflow/updated` 的 `run`、`workflow/list` 的一项。 */
export interface WorkflowRun {
  runId: string;
  /** 起它的那次 `workflow` 调用。 */
  toolCallId: string | null;
  /** 每变一次加一：拉列表和推送交错到达时，旧的不盖新的。 */
  revision: number;
  /** 显示名（如 `deep-research`，重名会带 `-2`）。 */
  name: string;
  /** 给人看的名字（脚本 `meta.title`）；没写是 `null`，显示 `name`。 */
  title: string | null;
  description: string;
  builtin: boolean;
  status: WorkflowStatus;
  /** 脚本声明的阶段，整条 run 不变。 */
  phases: { title: string; detail: string }[];
  currentPhase: string | null;
  /** 走过的每一步，按第一次进去的先后；老网关不报是 `null`。 */
  phaseRuns: WorkflowPhaseRun[] | null;
  startedAt: number;
  /** 在跑时是到那次推送为止；结束就定住。 */
  durationMs: number;
  agentBudget: number;
  agentsUsed: number;
  agents: WorkflowAgentRow[];
  /** 脚本 `log()` 的最近几条，新的在后。 */
  logs: string[];
  /** 完成时的结果（网关截到 8000 字）。 */
  result: string | null;
  /** 结果里认得的几样；一样都没有、还没跑完、老网关是 `null`（退回 `result`）。 */
  resultView: WorkflowResultView | null;
  /** 失败 / 暂停的原因。 */
  error: string | null;
  /** 脚本 `complete(#{ …, data })` 的 `data`：给界面的结构化结果（code-review 的批注见 `diff.ts`）。 */
  resultData: Record<string, unknown> | null;
}

/** `workflow/updated` 的 `run`（或 `workflow/list` 的一项）→ run。没有 id 返回 `null`。 */
/** 一条后台任务（后台 bash、转入后台的命令、`monitor`）：`job/updated` 的 `job`、`job/list` 的一项。 */
export interface JobInfo {
  jobId: string;
  command: string;
  /** 调用时写的说明（「等半分钟」）；没写是 `null`。 */
  description: string | null;
  kind: 'bash' | 'monitor';
  status: JobStatus;
  /** 自己退出时的退出码；被停掉、被信号结束的是 `null`。 */
  exitCode: number | null;
  startedAt: number;
  /** 跑着时是 `null`。 */
  endedAt: number | null;
  /** 输出的最后一行（实时进展）。 */
  lastLine: string;
  /** 子代理起的：它的 agent id；主会话自己起的是 `null`。 */
  agentId: string | null;
}

export type JobStatus = 'running' | 'completed' | 'failed' | 'killed' | 'expired';

export function parseJob(raw: Record<string, unknown>): JobInfo | null {
  const jobId = str(raw.jobId);
  if (!jobId) return null;
  return {
    jobId,
    command: str(raw.command),
    description: str(raw.description) || null,
    kind: oneOf(raw.kind, ['bash', 'monitor'] as const, 'bash'),
    status: oneOf(raw.status, ['running', 'completed', 'failed', 'killed', 'expired'] as const, 'running'),
    exitCode: typeof raw.exitCode === 'number' ? raw.exitCode : null,
    startedAt: num(raw.startedAt),
    endedAt: typeof raw.endedAt === 'number' ? raw.endedAt : null,
    lastLine: str(raw.lastLine),
    agentId: str(raw.agentId) || null,
  };
}

export function parseWorkflowRun(raw: Record<string, unknown>): WorkflowRun | null {
  const runId = str(raw.runId);
  if (!runId) return null;
  const agents = (Array.isArray(raw.agents) ? raw.agents : []).flatMap((a): WorkflowAgentRow[] => {
    const row = obj(a);
    const agentId = str(row.agentId);
    if (!agentId) return [];
    return [
      {
        agentId,
        label: str(row.label),
        title: str(row.title) || null,
        phase: str(row.phase) || null,
        status: oneOf(row.status, ['running', 'completed', 'failed', 'cancelled'] as const, 'running'),
        durationMs: num(row.durationMs),
        tokensUsed: num(row.tokensUsed),
        latestReport: str(row.latestReport) || null,
        outcome: str(row.outcome) || null,
      },
    ];
  });
  const phaseRuns = Array.isArray(raw.phaseRuns)
    ? raw.phaseRuns
        .map((p) => ({ title: str(obj(p).title), note: str(obj(p).note) || null, durationMs: num(obj(p).durationMs) }))
        .filter((p) => p.title)
    : null;
  const view = raw.resultView ? obj(raw.resultView) : null;
  const phases = (Array.isArray(raw.phases) ? raw.phases : [])
    .map((p) => ({ title: str(obj(p).title), detail: str(obj(p).detail) }))
    .filter((p) => p.title);
  return {
    runId,
    toolCallId: str(raw.toolCallId) || null,
    revision: num(raw.revision),
    name: str(raw.name) || runId,
    title: str(raw.title) || null,
    description: str(raw.description),
    builtin: raw.builtin === true,
    status: oneOf(raw.status, ['running', 'completed', 'failed', 'cancelled', 'paused'] as const, 'running'),
    phases,
    currentPhase: str(raw.currentPhase) || null,
    phaseRuns,
    startedAt: num(raw.startedAt),
    durationMs: num(raw.durationMs),
    agentBudget: num(raw.agentBudget),
    agentsUsed: num(raw.agentsUsed),
    agents,
    logs: (Array.isArray(raw.logs) ? raw.logs : []).map(str),
    result: str(raw.result) || null,
    resultView: view && {
      status: str(view.status) || null,
      path: str(view.path) || null,
      summary: str(view.summary) || null,
      report: str(view.report) || null,
    },
    error: str(raw.error) || null,
    resultData: raw.resultData && typeof raw.resultData === 'object' && !Array.isArray(raw.resultData) ? (raw.resultData as Record<string, unknown>) : null,
  };
}

export type DockEvent = EventBase &
  (
    | { method: 'turn/started' }
    | {
        method: 'turn/completed';
        status: TurnEndStatus;
        error?: string;
        /** 被一条插话截开的那一段：这一轮其实还在跑，不是真的结束。 */
        steered?: true;
      }
    | {
        method: 'item/user_message';
        content: string;
        attachments: UserImage[];
        /** 子代理的对话里：`parent` = 父级在它跑的时候发来的话。其余没有。 */
        origin?: 'parent';
        /** 插话：一轮进行中送达、并进那一轮的用户消息。 */
        steered?: true;
      }
    | { method: 'item/message_delta'; delta: string }
    /** 模型的思考过程（增量）。旧网关不推，就没有。 */
    | { method: 'item/reasoning_delta'; delta: string }
    | { method: 'item/tool_started'; toolCallId: string; toolName: string; arguments: Record<string, unknown> }
    /**
     * 模型还在写这次调用的参数，又流进来一段（能力 `toolInputStream`）。只推不记（`seq` 为 0），
     * 同一个 `toolCallId` 按 `chunk` 拼起来是参数 JSON 的前缀；随后的 `item/tool_started` 才算数。
     * 拼接与补全见 toolInput.ts。
     */
    | { method: 'item/tool_input_delta'; toolCallId: string; toolName: string; chunk: number; delta: string }
    /**
     * 前台命令跑着时又产出一段输出（能力 `toolOutputStream`，现在只有 `bash`）。只推不记
     * （`seq` 为 0），原样带 ANSI 转义；随后的 `item/tool_completed` 才是结果。拼接见 toolOutput.ts。
     */
    | { method: 'item/tool_output_delta'; toolCallId: string; toolName: string; chunk: number; delta: string; skipped: number }
    | {
        method: 'item/tool_completed';
        toolCallId: string;
        toolName: string;
        output: string;
        status: ToolEndStatus;
        /** 旧网关不带：空数组。 */
        images: ToolImage[];
      }
    /**
     * 智能授权替用户做的决定，挂到那次工具调用上：`judge` = 判断模型看过、放行了；
     * `timeout` = 无人值守的一轮（定时任务）里等审批超时，按拒绝处理。旧网关不推。
     */
    | { method: 'item/tool_approval'; toolCallId: string; by: ToolApprovalBy; reason: string }
    | {
        method: 'permission/requested';
        requestId: string;
        toolName: string;
        summary: string;
        /** 发起请求的子代理（agent id）；主会话自己发的是 `null`。旧网关不带：`null`。 */
        agentId: string | null;
      }
    | { method: 'permission/resolved'; requestId: string; decision: 'approve' | 'deny'; always: boolean }
    | {
        method: 'interaction/requested';
        interactionId: string;
        questions: Question[];
        /** 请用户在浏览器面板里接手（`handoff_to_user`）：客户端打开这个会话的浏览器。旧网关不带：`false`。 */
        browserHandoff: boolean;
      }
    | { method: 'interaction/resolved'; interactionId: string }
    | {
        method: 'elicit/requested';
        elicitId: string;
        server: string;
        message: string;
        heading: string;
        /** URL 模式：完整地址（老网关不带：`null`）。 */
        url: string | null;
        /** URL 模式：域名（老网关不带：`null`）。 */
        urlDomain: string | null;
        /** URL 模式：可疑警告（老网关不带：`null`）。 */
        urlWarning: string | null;
      }
    | { method: 'elicit/resolved'; elicitId: string }
    /** 压缩完成的标记（落在历史里；前后占用只在实时的 `context/compacted` 里）。 */
    | { method: 'item/compaction'; itemId: string }
    /** 侧边聊天写进主线的笔记（能力 `sideChat`）。挂在它落下时的那一轮上。 */
    | { method: 'item/side_note'; itemId: string; text: string }
    /**
     * 主会话信箱里子代理发来的一条：`message` = 它用 `send_message` 说的话；
     * `turn_end` = 它跑完一轮（`text` 是那一轮的正文，已经发过话的为空）。老网关不推。
     * 带 `to` 的是同组两个子代理之间直接发的（记在主会话里给人看，主会话的模型看不到）。
     */
    | {
        method: 'item/agent_message';
        itemId: string;
        /** 子代理的 agent id。 */
        from: string;
        /** 收件的组员 agent id；`null` = 发给这个主会话。 */
        to: string | null;
        kind: 'message' | 'turn_end';
        text: string;
        /** `turn_end`：那一轮是被打断的。 */
        interrupted: boolean;
        /** `turn_end`：那一轮的用时。没有就是 `null`。 */
        durationMs: number | null;
      }
    /**
     * harness 注入、模型看得见的一块（规约副本、记忆索引、todo 提醒、后台任务结束…）。
     * 不是聊天消息；`preamble` = 在模型历史里排在这一轮首条用户消息之前。
     */
    | {
        method: 'item/system_reminder';
        itemId: string;
        text: string;
        truncated: boolean;
        /** 原文字符数（`text` 可能被截断）。 */
        chars: number;
        placement: 'preamble' | 'tail';
      }
    /** 压缩进展。只推不记（`seq` 为 0），不进 `thread/history`。 */
    | { method: 'context/compacted'; progress: CompactionProgress }
    /** 采样重试或自愈恢复状态提示（`null` 表示已清除）。只推不记（`seq` 为 0）。 */
    | { method: 'turn/status'; status: string | null }
    /** 子代理出现了或状态变了。只推不记（`seq` 为 0）。 */
    | { method: 'subagent/updated'; agent: SubagentInfo }
    /** 子代理对话里的一条事件（包在父线程上，`seq` 为 0；`event.seq` 是子代理自己的）。 */
    | { method: 'subagent/event'; agentId: string; event: DockEvent }
    /** 工作流 run 出现了或变了。只推不记（`seq` 为 0）。 */
    | { method: 'workflow/updated'; run: WorkflowRun }
    /** 一条后台任务起了、转入后台了或者结束了。只推不记（`seq` 为 0）。老网关不推。 */
    | { method: 'job/updated'; job: JobInfo }
    /** 一轮的文件改动变了（又改了、撤销了）。只推不记（`seq` 为 0）。 */
    | { method: 'turn/changes/updated'; changes: TurnChanges }
  );

export type DockEventMethod = DockEvent['method'];

type Raw = Record<string, unknown>;

const str = (v: unknown): string => (typeof v === 'string' ? v : v == null ? '' : String(v));
const num = (v: unknown): number => {
  const n = typeof v === 'number' ? v : Number(v);
  return Number.isFinite(n) ? n : 0;
};
const bool = (v: unknown): boolean => v === true;
const obj = (v: unknown): Raw => (v && typeof v === 'object' && !Array.isArray(v) ? (v as Raw) : {});
const list = (v: unknown): unknown[] => (Array.isArray(v) ? v : []);

/** 网关的 `timestamp` 是毫秒数字串；也认数字与 ISO 串。认不出返回 0。 */
export function eventTime(v: unknown): number {
  if (typeof v === 'number') return v;
  const s = str(v);
  if (!s) return 0;
  if (/^\d+$/.test(s)) return Number(s);
  const t = Date.parse(s);
  return Number.isNaN(t) ? 0 : t;
}

function oneOf<T extends string>(v: unknown, allowed: readonly T[], fallback: T): T {
  return (allowed as readonly string[]).includes(str(v)) ? (v as T) : fallback;
}

/**
 * 一条原始通知 → 类型化事件。认不出的方法返回 `null`（协议只做加法，旧客户端
 * 遇到新方法应当忽略，而不是报错）。
 */
export function parseEvent(method: string, params: Raw): DockEvent | null {
  const base: EventBase = {
    seq: num(params.seq ?? params.transcriptSeq),
    threadId: str(params.threadId),
    turnId: str(params.turnId),
    at: eventTime(params.timestamp),
  };
  switch (method) {
    case 'turn/started':
      return { ...base, method };
    case 'turn/completed': {
      const status = oneOf(params.status, ['completed', 'cancelled', 'failed'] as const, 'completed');
      const error = str(params.error);
      const steered = params.steered === true ? { steered: true as const } : {};
      return error ? { ...base, method, status, error, ...steered } : { ...base, method, status, ...steered };
    }
    case 'item/user_message':
      return {
        ...base,
        method,
        ...(params.origin === 'parent' ? { origin: 'parent' as const } : {}),
        ...(params.steered === true ? { steered: true as const } : {}),
        content: str(params.content),
        attachments: list(params.attachments)
          .map(obj)
          .filter((a) => a.type === 'image')
          .map((a) => ({
            type: 'image' as const,
            index: num(a.index),
            digest: str(a.digest),
            mimeType: str(a.mimeType),
            width: num(a.width),
            height: num(a.height),
            byteLength: num(a.byteLength),
          })),
      };
    case 'item/message_delta':
    case 'item/reasoning_delta':
      return { ...base, method, delta: str(params.delta) };
    case 'item/tool_started':
      return {
        ...base,
        method,
        toolCallId: str(params.toolCallId),
        toolName: str(params.toolName),
        arguments: obj(params.arguments),
      };
    case 'item/tool_input_delta':
      return {
        ...base,
        method,
        toolCallId: str(params.toolCallId),
        toolName: str(params.toolName),
        chunk: num(params.chunk),
        delta: str(params.delta),
      };
    case 'item/tool_output_delta':
      return {
        ...base,
        method,
        toolCallId: str(params.toolCallId),
        toolName: str(params.toolName),
        chunk: num(params.chunk),
        delta: str(params.delta),
        skipped: num(params.skipped),
      };
    case 'item/tool_approval':
      return {
        ...base,
        method,
        toolCallId: str(params.toolCallId),
        by: oneOf(params.by, ['judge', 'timeout'] as const, 'judge'),
        reason: str(params.reason),
      };
    case 'item/tool_completed':
      return {
        ...base,
        method,
        toolCallId: str(params.toolCallId),
        toolName: str(params.toolName),
        output: str(params.output),
        status: oneOf(params.status, ['completed', 'failed', 'cancelled', 'denied'] as const, 'completed'),
        images: list(params.attachments)
          .map(obj)
          .filter((a) => a.type === 'image')
          .map((a) => ({
            type: 'image' as const,
            index: num(a.index),
            mimeType: str(a.mimeType),
            width: num(a.width),
            height: num(a.height),
            byteLength: num(a.byteLength),
          })),
      };
    case 'permission/requested':
      return {
        ...base,
        method,
        requestId: str(params.requestId),
        toolName: str(params.toolName),
        summary: str(params.summary),
        agentId: str(params.agentId) || null,
      };
    case 'permission/resolved':
      return {
        ...base,
        method,
        requestId: str(params.requestId),
        decision: oneOf(params.decision, ['approve', 'deny'] as const, 'deny'),
        always: bool(params.always),
      };
    case 'interaction/requested':
      return {
        ...base,
        method,
        interactionId: str(params.interactionId),
        browserHandoff: bool(params.browserHandoff),
        questions: list(params.questions)
          .map(obj)
          .map((q) => ({
            id: str(q.id),
            header: str(q.header),
            question: str(q.question),
            options: list(q.options)
              .map(obj)
              .map((o) => ({
                label: str(o.label),
                description: str(o.description),
                recommended: bool(o.recommended),
              })),
            multiSelect: bool(q.multiSelect),
          })),
      };
    case 'interaction/resolved':
      return { ...base, method, interactionId: str(params.interactionId) };
    case 'elicit/requested':
      return {
        ...base,
        method,
        elicitId: str(params.elicitId),
        server: str(params.server),
        message: str(params.message),
        heading: str(params.heading),
        url: str(params.url) || null,
        urlDomain: str(params.urlDomain) || null,
        urlWarning: str(params.urlWarning) || null,
      };
    case 'elicit/resolved':
      return { ...base, method, elicitId: str(params.elicitId) };
    case 'item/compaction':
      return { ...base, method, itemId: str(params.itemId) || `compaction-${base.seq}` };
    case 'item/side_note':
      return { ...base, method, itemId: str(params.itemId) || `side-note-${base.seq}`, text: str(params.text) };
    case 'item/agent_message': {
      const from = str(params.from);
      if (!from) return null;
      const duration = num(params.durationMs);
      return {
        ...base,
        method,
        itemId: str(params.itemId) || `agent-message-${base.seq}`,
        from,
        to: str(params.to) || null,
        kind: oneOf(params.kind, ['message', 'turn_end'] as const, 'message'),
        text: str(params.text),
        interrupted: params.interrupted === true,
        durationMs: typeof params.durationMs === 'number' ? duration : null,
      };
    }
    case 'item/system_reminder':
      return {
        ...base,
        method,
        // 网关不带 itemId：按序号起一个（同一份历史回放出来是同一个）。
        itemId: str(params.itemId) || `system-reminder-${base.seq}`,
        text: str(params.text),
        truncated: params.truncated === true,
        chars: num(params.chars),
        placement: oneOf(params.placement, ['preamble', 'tail'] as const, 'tail'),
      };
    case 'context/compacted': {
      const progress = parseCompaction(params);
      return progress ? { ...base, method, progress } : null;
    }
    case 'turn/status': {
      const status = typeof params.status === 'string' && params.status.trim() ? params.status : null;
      return { ...base, method, status };
    }
    case 'subagent/updated': {
      const agent = parseSubagent(obj(params.agent));
      return agent ? { ...base, method, agent } : null;
    }
    case 'job/updated': {
      const job = parseJob(obj(params.job));
      return job ? { ...base, method, job } : null;
    }
    case 'workflow/updated': {
      const run = parseWorkflowRun(obj(params.run));
      return run ? { ...base, method, run } : null;
    }
    case 'turn/changes/updated': {
      const changes = parseTurnChanges(obj(params.changes));
      return changes ? { ...base, method, changes } : null;
    }
    case 'subagent/event': {
      const agentId = str(params.agentId);
      const event = parseHistoryItem(obj(params.event));
      return agentId && event ? { ...base, method, agentId, event } : null;
    }
    default:
      return null;
  }
}

/** `thread/history` 的一条 `events`（`{method, payload, seq, timestamp}`）。 */
export function parseHistoryItem(item: Raw): DockEvent | null {
  const payload = obj(item.payload);
  return parseEvent(str(item.method), {
    ...payload,
    seq: item.seq ?? payload.seq,
    timestamp: item.timestamp ?? payload.timestamp,
    threadId: payload.threadId ?? item.threadId,
    turnId: payload.turnId ?? item.turnId,
  });
}
