// 一个线程的状态：按轮组织的时间线 + 还在等用户的交互。纯函数、不可变更新
// （每次返回新对象，没变的部分共享引用），UI 层可以直接按引用比较。
//
// 保真：工具的原始参数、完整输出都留着——脱敏、截断是展示层的事。

import type {
  CompactionProgress,
  DockEvent,
  Question,
  ToolApprovalBy,
  ToolEndStatus,
  ToolImage,
  UserImage,
  TurnEndStatus,
} from './events.ts';
import { parseHistoryItem } from './events.ts';
import { visibleReasoningText } from './reasoning.ts';

export type TurnStatus = 'running' | TurnEndStatus;
export type ToolStatus = 'running' | ToolEndStatus;

export type TurnItem =
  | {
      kind: 'user';
      id: string;
      text: string;
      at: number;
      attachments: UserImage[];
      /** 子代理的对话里父级在它跑的时候发来的话；其余没有。 */
      origin?: 'parent';
      /** 插话：一轮进行中送达、并进那一轮。 */
      steered?: true;
    }
  /** 助手文字。工具 / 交互之后的文字另起一条，保持出现顺序。 */
  | { kind: 'text'; id: string; text: string }
  /**
   * 模型的思考过程。连续的增量并成一条；这一轮里接着来了别的事（正文、工具、结束）
   * 就算想完了，`endedAt` 记那件事的时间（回放历史也算得出想了多久）。
   */
  | { kind: 'reasoning'; id: string; text: string; startedAt: number; endedAt: number | null }
  | {
      kind: 'tool';
      id: string;
      name: string;
      arguments: Record<string, unknown>;
      output: string;
      status: ToolStatus;
      startedAt: number;
      endedAt: number | null;
      /** 结果里的图（截图等）；跑完之前是空的。 */
      images: ToolImage[];
      /** 智能授权替用户做的决定（判断模型放行的理由 / 无人值守时等审批超时）。没有就是人批的或不用批。 */
      approval?: { by: ToolApprovalBy; reason: string };
    }
  | {
      kind: 'permission';
      id: string;
      toolName: string;
      summary: string;
      /** 发起请求的子代理（agent id）；主会话自己发的是 `null`。 */
      agentId: string | null;
      /** `null` = 还在等用户；`cancelled` = 没等到回答这一轮就结束了。 */
      decision: 'approve' | 'deny' | 'cancelled' | null;
      always: boolean;
    }
  | { kind: 'question'; id: string; questions: Question[]; resolved: boolean; browserHandoff: boolean }
  | {
      kind: 'elicit';
      id: string;
      server: string;
      message: string;
      heading: string;
      resolved: boolean;
      /** URL 模式：完整地址（老网关不带：`null`）。 */
      url: string | null;
      /** URL 模式：域名（老网关不带：`null`）。 */
      urlDomain: string | null;
      /** URL 模式：可疑警告（老网关不带：`null`）。 */
      urlWarning: string | null;
    }
  /** 侧边聊天写进主线的笔记（主会话里画成一张可折叠的卡）。 */
  | { kind: 'sideNote'; id: string; text: string; at: number }
  /** 子代理发给主会话的一条（`item/agent_message`）：它说的话，或它跑完一轮。 */
  | {
      kind: 'agentMessage';
      id: string;
      /** 子代理的 agent id。 */
      from: string;
      /** 同组组员之间直接发的：收件组员的 agent id。`null` = 发给主会话。 */
      to: string | null;
      type: 'message' | 'turn_end';
      text: string;
      interrupted: boolean;
      durationMs: number | null;
      at: number;
    }
  /** harness 注入、模型看得见的一块（`item/system_reminder`）。不是聊天消息。 */
  | {
      kind: 'systemReminder';
      id: string;
      text: string;
      truncated: boolean;
      chars: number;
      placement: 'preamble' | 'tail';
      at: number;
    }
  /**
   * 上下文在这里压缩过。谁发起的、前后占用、用时只有实时看着它压完才有
   * （`context/compacted` 带来的）；回放历史时是 `null`。
   */
  | {
      kind: 'compaction';
      id: string;
      at: number;
      trigger: 'auto' | 'manual' | null;
      beforeTokens: number | null;
      afterTokens: number | null;
      elapsedMs: number | null;
    };

export interface Turn {
  id: string;
  status: TurnStatus;
  /** 失败原因（`status === 'failed'`）。 */
  error: string | null;
  startedAt: number;
  endedAt: number | null;
  items: TurnItem[];
  /** 这一段被插话截开（`turn/completed { steered }`）：下一轮接着跑，不是真的结束。 */
  steered?: true;
}

export interface ThreadState {
  /** 已经吃进来的最大 `seq`；不大于它的事件视为重复，跳过。 */
  seq: number;
  turns: Turn[];
  /** 正在进行（或最近一次）的压缩；没见过压缩是 `null`。 */
  compaction: CompactionProgress | null;
  /** 当前正在进行的采样重试 / 故障切换实时提示（只推不记，回合结束自动清零）。 */
  retryStatus: string | null;
}

export const EMPTY_THREAD: ThreadState = { seq: 0, turns: [], compaction: null, retryStatus: null };

/** 从 `thread/history` 的 `events` 重建（开着、关着的会话同一条路）。 */
export function replayHistory(events: readonly Record<string, unknown>[]): ThreadState {
  let state = EMPTY_THREAD;
  for (const raw of events) {
    const event = parseHistoryItem(raw);
    if (event) state = reduceThread(state, event);
  }
  return state;
}

export function reduceThread(state: ThreadState, event: DockEvent): ThreadState {
  // 子代理、工作流 run 的推送不属于这个线程自己的时间线（各有自己的 reducer）。
  // 还在写的工具参数、命令跑着时的输出只是实时预览，不进时间线（随后的 item/tool_started /
  // item/tool_completed 才算数，见 toolInput.ts、toolOutput.ts）。
  if (event.method === 'subagent/updated' || event.method === 'subagent/event' || event.method === 'workflow/updated' || event.method === 'job/updated' || event.method === 'turn/changes/updated' || event.method === 'item/tool_input_delta' || event.method === 'item/tool_output_delta') return state;
  if (event.seq && event.seq <= state.seq) return state;
  const seq = event.seq || state.seq;

  if (event.method === 'turn/started') {
    const existing = state.turns.find((t) => t.id === event.turnId);
    if (existing) return { ...state, seq };
    const turn: Turn = { id: event.turnId, status: 'running', error: null, startedAt: event.at, endedAt: null, items: [] };
    // 没压成 / 被停掉的压缩只交代到下一轮开始：用户已经往下走了。
    const settled = state.compaction?.status === 'failed' || state.compaction?.status === 'cancelled';
    return { ...state, seq, turns: [...state.turns, turn], compaction: settled ? null : state.compaction, retryStatus: null };
  }

  if (event.method === 'turn/status') {
    return { ...state, retryStatus: event.status };
  }

  if (event.method === 'context/compacted') {
    const progress = event.progress;
    const next = { ...state, compaction: progress };
    // 完成标记（`item/compaction`）先到，带前后占用的完成推送随后：补到最近那个标记上。
    return progress.status === 'completed' ? withLastCompaction(next, progress) : next;
  }

  const nextState = withTurn({ ...state, seq }, event, (turn) => {
    switch (event.method) {
      case 'turn/completed':
        return {
          ...turn,
          status: event.status,
          error: event.error ?? null,
          endedAt: event.at,
          ...(event.steered ? { steered: true as const } : {}),
        };

      case 'item/user_message':
        return push(turn, {
          kind: 'user',
          id: `u${event.seq}`,
          text: event.content,
          at: event.at,
          attachments: event.attachments,
          ...(event.origin ? { origin: event.origin } : {}),
          ...(event.steered ? { steered: event.steered } : {}),
        });

      case 'item/reasoning_delta': {
        if (!event.delta) return turn;
        const last = turn.items[turn.items.length - 1];
        if (last?.kind === 'reasoning' && last.endedAt === null) {
          // Re-strip the cumulative card text so orphan `AQEA…</signature>` leftovers
          // from a prior chunk (or a leaky server payload) never stick on the card.
          const text = visibleReasoningText(last.text + event.delta);
          return replaceLast(turn, { ...last, text });
        }
        const text = visibleReasoningText(event.delta);
        if (!text) return turn;
        return push(turn, { kind: 'reasoning', id: `r${event.seq}`, text, startedAt: event.at, endedAt: null });
      }

      case 'item/message_delta': {
        if (!event.delta) return turn;
        const last = turn.items[turn.items.length - 1];
        if (last?.kind === 'text') return replaceLast(turn, { ...last, text: last.text + event.delta });
        return push(turn, { kind: 'text', id: `a${event.seq}`, text: event.delta });
      }

      case 'item/tool_started':
        if (turn.items.some((i) => i.kind === 'tool' && i.id === event.toolCallId)) return turn;
        return push(turn, {
          kind: 'tool',
          id: event.toolCallId,
          name: event.toolName,
          arguments: event.arguments,
          output: '',
          status: 'running',
          startedAt: event.at,
          endedAt: null,
          images: [],
        });

      case 'item/tool_approval': {
        const approval = { by: event.by, reason: event.reason };
        return update(turn, (i) => (i.kind === 'tool' && i.id === event.toolCallId ? { ...i, approval } : i));
      }

      case 'item/tool_completed': {
        const done = { output: event.output, status: event.status, endedAt: event.at, images: event.images };
        if (turn.items.some((i) => i.kind === 'tool' && i.id === event.toolCallId)) {
          return update(turn, (i) => (i.kind === 'tool' && i.id === event.toolCallId ? { ...i, ...done } : i));
        }
        // 没见过 started（比如订阅晚了）：补一张没有参数的卡。
        return push(turn, {
          kind: 'tool',
          id: event.toolCallId,
          name: event.toolName,
          arguments: {},
          startedAt: event.at,
          ...done,
        });
      }

      case 'permission/requested':
        return push(turn, {
          kind: 'permission',
          id: event.requestId,
          toolName: event.toolName,
          summary: event.summary,
          agentId: event.agentId,
          decision: null,
          always: false,
        });
      case 'permission/resolved':
        return update(turn, (i) =>
          i.kind === 'permission' && i.id === event.requestId ? { ...i, decision: event.decision, always: event.always } : i,
        );

      case 'interaction/requested':
        return push(turn, {
          kind: 'question',
          id: event.interactionId,
          questions: event.questions,
          resolved: false,
          browserHandoff: event.browserHandoff,
        });
      case 'interaction/resolved':
        return update(turn, (i) => (i.kind === 'question' && i.id === event.interactionId ? { ...i, resolved: true } : i));

      case 'elicit/requested':
        return push(turn, {
          kind: 'elicit',
          id: event.elicitId,
          server: event.server,
          message: event.message,
          heading: event.heading,
          resolved: false,
          url: event.url,
          urlDomain: event.urlDomain,
          urlWarning: event.urlWarning,
        });
      case 'elicit/resolved':
        return update(turn, (i) => (i.kind === 'elicit' && i.id === event.elicitId ? { ...i, resolved: true } : i));

      case 'item/side_note':
        if (turn.items.some((i) => i.kind === 'sideNote' && i.id === event.itemId)) return turn;
        return push(turn, { kind: 'sideNote', id: event.itemId, text: event.text, at: event.at });

      case 'item/agent_message':
        if (turn.items.some((i) => i.kind === 'agentMessage' && i.id === event.itemId)) return turn;
        return push(turn, {
          kind: 'agentMessage',
          id: event.itemId,
          from: event.from,
          to: event.to,
          type: event.kind,
          text: event.text,
          interrupted: event.interrupted,
          durationMs: event.durationMs,
          at: event.at,
        });

      case 'item/system_reminder':
        if (turn.items.some((i) => i.kind === 'systemReminder' && i.id === event.itemId)) return turn;
        return push(turn, {
          kind: 'systemReminder',
          id: event.itemId,
          text: event.text,
          truncated: event.truncated,
          chars: event.chars,
          placement: event.placement,
          at: event.at,
        });

      case 'item/compaction':
        if (turn.items.some((i) => i.kind === 'compaction' && i.id === event.itemId)) return turn;
        return push(turn, {
          kind: 'compaction',
          id: event.itemId,
          at: event.at,
          trigger: null,
          beforeTokens: null,
          afterTokens: null,
          elapsedMs: null,
        });
    }
  });
  if (
    nextState.retryStatus !== null &&
    (event.method === 'turn/completed' ||
      event.method === 'item/message_delta' ||
      event.method === 'item/reasoning_delta' ||
      event.method === 'item/tool_started')
  ) {
    return { ...nextState, retryStatus: null };
  }
  return nextState;
}

/**
 * 最近那个压缩标记补上谁发起的、前后占用、用时。连着压两次、中间没别的事时 Dock
 * 只留一个标记（不重复追加），这时它该显示的是最新那次，所以补过的也照样覆盖。
 */
function withLastCompaction(state: ThreadState, progress: CompactionProgress): ThreadState {
  for (let t = state.turns.length - 1; t >= 0; t--) {
    const turn = state.turns[t];
    let i = turn.items.length - 1;
    while (i >= 0 && turn.items[i].kind !== 'compaction') i--;
    if (i < 0) continue;
    const item = turn.items[i];
    if (item.kind !== 'compaction') return state;
    const items = [...turn.items];
    items[i] = {
      ...item,
      trigger: progress.trigger,
      beforeTokens: progress.beforeTokens,
      afterTokens: progress.afterTokens,
      elapsedMs: progress.elapsedMs,
    };
    const turns = [...state.turns];
    turns[t] = { ...turn, items };
    return { ...state, turns };
  }
  return state;
}

// ---- 查询 ----

/**
 * 这一轮有没有真在干活的痕迹：用户消息、正文、思考、工具。
 *
 * 光有交互（权限 / 提问 / 计划 / MCP elicitation）在等用户不算：那是模型停下来等用户，
 * 不是在跑任务。网关在没有轮可挂时会给这类交互单开一轮（见 `elicit/requested`），
 * 那一轮只有交互项 —— 拿它当「运行中」会让界面显示成 agent 正在忙。
 *
 * 这里用白名单列「干活类」kind：没列到的 kind 默认不算在干活（宁可少报忙碌，不误报）。
 * 以后给 `TurnItem` 加新的干活类 kind（比如子代理活动）时，记得同步加到这里。
 */
export function turnHasActivity(turn: Turn | undefined): boolean {
  if (!turn) return false;
  return turn.items.some(
    (i) => i.kind === 'user' || i.kind === 'text' || i.kind === 'reasoning' || i.kind === 'tool',
  );
}

/**
 * 最后一轮还在跑（真在干活，不是在等用户回答交互）。
 *
 * 交互在等用户时看 `pendingItems`：那一轮照样在 `running`，但 agent 并没有在做事。
 */
export function isRunning(state: ThreadState): boolean {
  const last = state.turns[state.turns.length - 1];
  return last?.status === 'running' && turnHasActivity(last);
}

export type PendingItem = Extract<TurnItem, { kind: 'permission' | 'question' | 'elicit' }>;

/** 还在等用户处理的交互（最多各一条：网关一次只报队首）。 */
export function pendingItems(state: ThreadState): PendingItem[] {
  const out: PendingItem[] = [];
  for (const turn of state.turns) {
    const pending = turnPending(turn);
    if (pending.length) out.push(...pending);
  }
  return out;
}

// 轮次是不可变的（没变的轮次是同一个引用）：按轮次记下它还挂着的交互，流式增量时
// 只重扫在跑的那一轮，不用每个增量把整段历史的条目都过一遍。
const pendingCache = new WeakMap<Turn, PendingItem[]>();
const NONE: PendingItem[] = [];

function turnPending(turn: Turn): PendingItem[] {
  let hit = pendingCache.get(turn);
  if (hit) return hit;
  hit = NONE;
  for (const item of turn.items) {
    if (
      (item.kind === 'permission' && item.decision === null) ||
      (item.kind === 'question' && !item.resolved) ||
      (item.kind === 'elicit' && !item.resolved)
    ) {
      hit = hit === NONE ? [item] : [...hit, item];
    }
  }
  pendingCache.set(turn, hit);
  return hit;
}

/** 一轮结束后，还挂着的交互不会再有 resolved（网关换页 / 取消时直接丢了）。 */
function settle(turn: Turn): Turn {
  if (turn.status === 'running') return turn;
  let changed = false;
  const items = turn.items.map((i): TurnItem => {
    if (i.kind === 'tool' && i.status === 'running') {
      changed = true;
      return { ...i, status: 'cancelled', endedAt: turn.endedAt };
    }
    if (i.kind === 'permission' && i.decision === null) {
      changed = true;
      return { ...i, decision: 'cancelled' };
    }
    if ((i.kind === 'question' || i.kind === 'elicit') && !i.resolved) {
      changed = true;
      return { ...i, resolved: true };
    }
    return i;
  });
  return changed ? { ...turn, items } : turn;
}

// ---- 内部 ----

function withTurn(state: ThreadState, event: DockEvent, f: (turn: Turn) => Turn): ThreadState {
  // 事件几乎都落在最后一轮：从后往前找。
  let index = state.turns.length - 1;
  while (index >= 0 && state.turns[index].id !== event.turnId) index--;
  let turns = state.turns;
  if (index < 0) {
    // 订阅晚了、没见过这一轮的 turn/started：补一轮。
    turns = [...turns, { id: event.turnId, status: 'running', error: null, startedAt: event.at, endedAt: null, items: [] }];
    index = turns.length - 1;
  }
  const before = turns[index];
  const after = settle(f(closeReasoning(before, event)));
  if (after === before && turns === state.turns) return state;
  const next = turns === state.turns ? [...turns] : turns;
  next[index] = after;
  return { ...state, turns: next };
}

/** 这一轮来了思考以外的事：还开着的思考算想完了。 */
function closeReasoning(turn: Turn, event: DockEvent): Turn {
  if (event.method === 'item/reasoning_delta') return turn;
  const last = turn.items[turn.items.length - 1];
  if (last?.kind !== 'reasoning' || last.endedAt !== null) return turn;
  return replaceLast(turn, { ...last, endedAt: event.at });
}

function push(turn: Turn, item: TurnItem): Turn {
  return { ...turn, items: [...turn.items, item] };
}

function replaceLast(turn: Turn, item: TurnItem): Turn {
  return { ...turn, items: [...turn.items.slice(0, -1), item] };
}

function update(turn: Turn, f: (item: TurnItem) => TurnItem): Turn {
  let changed = false;
  const items = turn.items.map((i) => {
    const n = f(i);
    if (n !== i) changed = true;
    return n;
  });
  return changed ? { ...turn, items } : turn;
}
