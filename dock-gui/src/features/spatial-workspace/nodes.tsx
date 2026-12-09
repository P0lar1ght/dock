// 画布上的三种节点：会话卡、卡片右边分叉出去的 TODO、卡片下面的子代理椭圆。
// 节点自己订阅它那一台 store 里这个会话的派生值：流式增量只让这一张卡重画。
// 缩放分级：缩到 FAR_ZOOM 以下只剩放大的字（短名、标题、状态），不画框；往上是完整卡。
// 字、颜色、线全从 theme.ts 取（规则见 STYLE.md），这里不另写一套。

import { createContext, memo, useContext, useEffect, useState, useSyncExternalStore, type ReactNode } from "react";
import { Handle, Position, useViewportStore, type Node, type NodeProps } from "@xyflow/react";
import { Brain, Check, Maximize2, MessageCircleQuestion, MessageSquareText, X } from "lucide-react";
import { pendingItems, type PendingItem, type SubagentStatus, type ThreadState, type TurnItem } from "dock-core";
import { basename, gatewayStore, type DockStore } from "../../dock/store";
import { calledTool } from "../../components/toolCall";
import { specFor, todoItems, type TodoStatus } from "../../components/tools/specs";
import { formatElapsed } from "../../components/chrome";
import type { CardStatus } from "./hosts";
import { AGENT_H, AGENT_W, CARD_H, CARD_W, TODO_H, TODO_W } from "./layout";
import { roughLine, RoughShape, seedOf } from "./rough";
import { StampIcon, stampForTool, type StampId } from "./stamps";
import { AGENT_TONES, hostColor as hostColorOf, INK, LINE_SOFT, ROUGHNESS, STROKE, TODO_TONES, TONES, TYPE } from "./theme";

export { INK, PRIMARY, TONES } from "./theme";

/** 缩到这以下只剩字。 */
export const FAR_ZOOM = 0.5;

// ---- 卡片要的动作（画布给，节点不认识 App） ----

export interface WorkspaceActions {
  /** 设成底部输入框的目标（发给这个会话）。 */
  target: (host: string, sessionId: string) => void;
  /** 进 1D 聊天视图。 */
  open: (host: string, sessionId: string) => void;
  hide: (host: string, sessionId: string, updatedAt: number) => void;
  /** 在 1D 视图里打开一个子代理（`agentId` 为 null = 那个会话本身）。 */
  openAgent: (host: string, sessionId: string, agentId: string | null) => void;
}

const noop = () => {};
export const ActionsContext = createContext<WorkspaceActions>({ target: noop, open: noop, hide: noop, openAgent: noop });
const useActions = () => useContext(ActionsContext);

export const statusColor = (s: CardStatus) => TONES[s].stroke;
export const hostColor = (host: string) => hostColorOf(host, seedOf);
export const agentColor = (s: SubagentStatus) => AGENT_TONES[s].stroke;
export const todoColor = (s: TodoStatus) => TODO_TONES[s].stroke;

// ---- 这一轮在干嘛 ----

type ToolItem = Extract<TurnItem, { kind: "tool" }>;

/** 卡片上一行动作：调了个工具 / 想了一段 / 说了一段。 */
export type Action = { kind: "tool"; item: ToolItem } | { kind: "thinking" | "reply"; text: string };

/** 卡片要的：最近几个动作、第几步、待处理、TODO。按线程对象缓存：没变就是同一个引用。 */
interface Live {
  loaded: boolean;
  startedAt: number | null;
  steps: number;
  /** 这一轮最近的动作，新的在前，最多 3 个（列 TODO 不算动作，它在分叉里）。 */
  actions: Action[];
  pending: PendingItem | null;
  todos: { status: TodoStatus; text: string }[];
}

const liveCache = new WeakMap<ThreadState, Live>();

export function liveOf(thread: ThreadState): Live {
  const hit = liveCache.get(thread);
  if (hit) return hit;
  const turn = thread.turns[thread.turns.length - 1];
  let steps = 0;
  const actions: Action[] = [];
  if (turn) {
    for (const it of turn.items) if (it.kind === "tool") steps += 1;
    for (let i = turn.items.length - 1; i >= 0 && actions.length < 3; i--) {
      const it = turn.items[i];
      if (it.kind === "tool" && it.name !== "todo_write") actions.push({ kind: "tool", item: it });
      else if (it.kind === "reasoning" && it.text.trim()) actions.push({ kind: "thinking", text: it.text });
      else if (it.kind === "text" && it.text.trim()) actions.push({ kind: "reply", text: it.text });
    }
  }
  // TODO 清单：整段对话里最近一次 todo_write 的结果。
  let todos: Live["todos"] = [];
  outer: for (let t = thread.turns.length - 1; t >= 0; t--) {
    const items = thread.turns[t].items;
    for (let i = items.length - 1; i >= 0; i--) {
      const it = items[i];
      if (it.kind === "tool" && it.name === "todo_write" && it.output) {
        todos = todoItems(it.output);
        break outer;
      }
    }
  }
  const live: Live = {
    loaded: thread.turns.length > 0,
    startedAt: turn && turn.status === "running" ? turn.startedAt : null,
    steps,
    actions,
    pending: pendingItems(thread)[0] ?? null,
    todos,
  };
  liveCache.set(thread, live);
  return live;
}

const EMPTY_LIVE: Live = { loaded: false, startedAt: null, steps: 0, actions: [], pending: null, todos: [] };

export function useLive(store: DockStore | null, id: string): Live {
  return useSyncExternalStore(store ? store.subscribe : subscribeNothing, () => (store ? liveOf(store.getThread(id)) : EMPTY_LIVE));
}
const subscribeNothing = () => () => {};

function useGoal(store: DockStore | null, id: string): string | null {
  return useSyncExternalStore(store ? store.subscribe : subscribeNothing, () => (store ? store.getEnv(id).goal?.summary || null : null));
}

/** 一段话的最后一截（去掉 Markdown 记号），卡片上只露两行。 */
function tail(text: string, n = 120): string {
  const flat = text.replace(/[`*_#>]+/g, "").replace(/\s+/g, " ").trim();
  return flat.length > n ? `…${flat.slice(-n)}` : flat;
}

function Ticker({ since }: { since: number }) {
  const [now, setNow] = useState(() => Date.now());
  useEffect(() => {
    const t = window.setInterval(() => setNow(Date.now()), 1000);
    return () => window.clearInterval(t);
  }, []);
  return <>{formatElapsed(Math.max(0, now - since))}</>;
}

function ago(at: number): string {
  const s = Math.max(0, (Date.now() - at) / 1000);
  if (s < 60) return "刚刚";
  if (s < 3600) return `${Math.floor(s / 60)} 分钟前`;
  if (s < 86400) return `${Math.floor(s / 3600)} 小时前`;
  return `${Math.floor(s / 86400)} 天前`;
}

const HIDE_HANDLE = "!pointer-events-none !min-h-0 !min-w-0 !border-0 !bg-transparent !opacity-0";

/** 连线的挂点（看不见、不能手拉）：来源线从左进右出，TODO 从右边分叉，子代理从底下分叉。 */
function Anchors() {
  return (
    <>
      <Handle type="target" position={Position.Left} id="in" isConnectable={false} className={HIDE_HANDLE} />
      <Handle type="source" position={Position.Right} id="out" isConnectable={false} className={HIDE_HANDLE} />
      <Handle type="source" position={Position.Right} id="todos" isConnectable={false} className={HIDE_HANDLE} />
      <Handle type="source" position={Position.Bottom} id="agents" isConnectable={false} className={HIDE_HANDLE} />
    </>
  );
}

/** Excalidraw 的选中框：紫色细线 + 四角小方块，套在元素外面一圈。 */
function SelectionBox({ pad = 8 }: { pad?: number }) {
  const handle = "absolute size-[9px] rounded-[2px] border border-[#6965db] bg-white";
  return (
    <div className="pointer-events-none absolute rounded-[4px] border border-[#6965db]" style={{ inset: -pad }}>
      <span className={`${handle} -left-[5px] -top-[5px]`} />
      <span className={`${handle} -right-[5px] -top-[5px]`} />
      <span className={`${handle} -bottom-[5px] -left-[5px]`} />
      <span className={`${handle} -bottom-[5px] -right-[5px]`} />
    </div>
  );
}

export function StatusPill({ status }: { status: CardStatus }) {
  const tone = TONES[status];
  return (
    <span
      className="flex h-[22px] shrink-0 items-center gap-1.5 rounded-full border px-2 text-[11.5px] font-medium"
      style={{ background: tone.pill, color: tone.text, borderColor: `${tone.stroke}55` }}
    >
      <span className={`size-[7px] rounded-full ${status === "running" ? "animate-pulse" : ""}`} style={{ background: tone.stroke }} />
      {tone.label}
    </span>
  );
}

// ---- 会话卡 ----

export type SessionNodeData = {
  host: string;
  sessionId: string;
  /** `@本机:s1`。 */
  mention: string;
  status: CardStatus;
  title: string;
  preset: string;
  presetId: string | null;
  home: string;
  /** 从哪分出来的（「分自〈标题〉· 模型分出 · 空白」）；根会话是 null。 */
  origin: string | null;
  subagents: number;
  updatedAt: number;
  /** 是底部输入框的目标。 */
  targeted: boolean;
  /** 被顶栏筛选挡住（淡掉，不拿走）。 */
  dimmed: boolean;
};
export type SessionNode = Node<SessionNodeData, "session">;

/** 状态 → 卡片上的手绘小人：在跑的在干活、等你的摊手、完成的笑、出错的皱眉。 */
const AVATARS: Record<CardStatus, StampId> = {
  running: "person/guy",
  waiting: "person/shrug",
  done: "person/happy",
  failed: "person/sad",
  idle: "person/user",
};

/** 手绘分隔线。 */
function Divider({ seed }: { seed: string }) {
  const w = CARD_W - 32;
  return (
    <svg aria-hidden className="my-1.5 block shrink-0 overflow-visible" width={w} height={4}>
      {roughLine(`M 0 2 L ${w} 2`, seedOf(seed), "#1e1e1e40", 1, 1.2).map((p, i) => (
        <path key={i} d={p.d} stroke={p.stroke} strokeWidth={p.strokeWidth} fill="none" strokeLinecap="round" />
      ))}
    </svg>
  );
}

/**
 * 远看：只剩字（短名、标题、状态），没有框——Excalidraw 缩远了也就是一行行手写字。
 * 字号按缩放反着放大，屏幕上始终读得清；字可以比卡片宽（格子留了详情的位置，不会压到邻居）。
 */
function FarText({ data }: { data: SessionNodeData }) {
  const tone = TONES[data.status];
  const zoom = useViewportStore((v) => v.transform[2]);
  const px = (screen: number) => Math.round(screen / Math.max(zoom, 0.08));
  return (
    <div className={`sw-swap relative flex flex-col justify-center transition-opacity ${data.dimmed ? "opacity-30" : ""}`} style={{ width: CARD_W, height: CARD_H }}>
      <Anchors />
      <div className="relative flex flex-col" style={{ width: Math.max(CARD_W, px(260)), gap: px(4) }}>
        <span className="sw-hand leading-none" style={{ color: hostColor(data.host), fontSize: px(15) }}>
          {data.mention}
        </span>
        <span className="line-clamp-2 font-semibold leading-[1.2] text-ink" style={{ fontSize: px(17) }}>
          {data.title || "新对话"}
        </span>
        <span className="flex items-center font-semibold" style={{ color: tone.text, fontSize: px(13), gap: px(6) }}>
          <span className={`rounded-full ${data.status === "running" ? "animate-pulse" : ""}`} style={{ background: tone.stroke, width: px(8), height: px(8) }} />
          {tone.label}
        </span>
        {data.targeted && <SelectionBox pad={px(8)} />}
      </div>
    </div>
  );
}

export const SessionCard = memo(function SessionCard({ data }: NodeProps<SessionNode>) {
  const far = useViewportStore((s) => s.transform[2] < FAR_ZOOM);
  return far ? <FarText data={data} /> : <NearCard data={data} />;
});

/** 一行动作：图标 + 动词 + 内容（工具的路径 / 命令用等宽）；最新那行在跑时后面一个跳动的点。 */
function ActionRow({ action, latest, running }: { action: Action; latest: boolean; running: boolean }) {
  let icon: ReactNode;
  let verb: string;
  let detail: ReactNode;
  let state: string | null = null;
  if (action.kind === "tool") {
    const call = calledTool(action.item);
    const spec = specFor(call.name, call.args, action.item.output);
    icon = <StampIcon id={stampForTool(call.name)} height={16} />;
    verb = spec.verb;
    detail = spec.summary ? <span className={TYPE.body}>{spec.summary}</span> : <span className={TYPE.mono}>{spec.detail}</span>;
    if (action.item.status === "running") state = TONES.running.stroke;
    else if (action.item.status === "failed") state = TONES.failed.stroke;
  } else {
    icon = action.kind === "thinking" ? <Brain size={13} className="text-ink-4" /> : <MessageSquareText size={13} className="text-ink-4" />;
    verb = action.kind === "thinking" ? "思考" : "回复";
    detail = <span className={TYPE.body}>{tail(action.text, 80)}</span>;
    if (latest && running) state = TONES.running.stroke;
  }
  return (
    <div className={`flex h-[22px] min-w-0 items-center gap-2 ${latest ? "" : "opacity-55"}`}>
      <span className="flex w-[18px] shrink-0 justify-center">{icon}</span>
      <span className={`shrink-0 ${TYPE.bodyStrong}`}>{verb}</span>
      <span className="min-w-0 flex-1 truncate">{detail}</span>
      {state && <span className={`size-1.5 shrink-0 rounded-full ${state === TONES.running.stroke ? "animate-pulse" : ""}`} style={{ background: state }} />}
    </div>
  );
}

function NearCard({ data }: { data: SessionNodeData }) {
  const act = useActions();
  const store = gatewayStore(data.host);
  const live = useLive(store, data.sessionId);
  const goal = useGoal(store, data.sessionId);
  const tone = TONES[data.status];
  const waiting = data.status === "waiting";
  const seed = `${data.host}/${data.sessionId}`;
  const outline = waiting
    ? { stroke: tone.stroke, strokeWidth: STROKE.emphasis }
    : data.status === "failed"
      ? { stroke: tone.stroke, strokeWidth: STROKE.error }
      : { stroke: INK, strokeWidth: STROKE.card };
  const sub = goal ? `目标：${goal}` : data.origin ? `↳ ${data.origin}` : `${basename(data.home) || "日常聊天"} · ${data.preset}`;

  return (
    <div
      className={`sw-swap group relative flex flex-col rounded-[14px] px-4 pb-2.5 pt-3 shadow-[0_6px_18px_rgba(0,0,0,0.05)] transition-opacity ${data.dimmed ? "opacity-30" : ""}`}
      style={{ width: CARD_W, height: CARD_H, background: tone.bg }}
    >
      <RoughShape width={CARD_W} height={CARD_H} seed={seedOf(seed)} roughness={ROUGHNESS.frame} {...outline} />
      <span className={`pointer-events-none absolute -top-[26px] left-1 ${TYPE.handMention}`} style={{ color: hostColor(data.host) }}>
        {data.mention}
      </span>
      <Anchors />

      {/* 1. 头：手绘小人、标题 + 一行来历、状态 */}
      <div className="relative flex min-w-0 items-start gap-2.5">
        <StampIcon id={AVATARS[data.status]} height={50} className="-mt-1" />
        <div className="min-w-0 flex-1">
          <div className="flex min-w-0 items-center gap-2">
            <span className={`min-w-0 flex-1 truncate ${TYPE.title}`}>{data.title || "新对话"}</span>
            <StatusPill status={data.status} />
          </div>
          <div className={`mt-0.5 truncate ${TYPE.meta}`} title={sub}>
            {sub}
          </div>
        </div>
      </div>
      <Divider seed={`${seed}/div`} />

      {/* 2. 最近的动作（新的在上）；有待处理的交互就换成处理条 */}
      <div className="flex min-h-0 flex-1 flex-col gap-1">
        {live.pending ? (
          <PendingRow host={data.host} sessionId={data.sessionId} item={live.pending} />
        ) : live.actions.length ? (
          live.actions.map((a, i) => <ActionRow key={i} action={a} latest={i === 0} running={live.startedAt !== null} />)
        ) : (
          <span className={`${TYPE.body} text-ink-4`}>{live.loaded ? "这一轮还没有动作" : "点开看对话"}</span>
        )}
      </div>

      {/* 3. 脚：用时 / 步数 / 子代理、悬停操作 */}
      <div className={`relative mt-1.5 flex h-6 min-w-0 items-center gap-2 ${TYPE.meta}`}>
        {live.startedAt !== null ? (
          <span className="tabular-nums" style={{ color: tone.text }}>
            <Ticker since={live.startedAt} />
            {live.steps > 0 && ` · 第 ${live.steps} 步`}
          </span>
        ) : (
          // 开着、还没落盘的页 updatedAt 是占位的最大值：不报时间。
          data.updatedAt <= Date.now() && <span>{ago(data.updatedAt)}</span>
        )}
        {data.subagents > 0 && <span>· {data.subagents} 个子代理</span>}
        <div className="flex-1" />
        <div className="nodrag nopan flex items-center gap-0.5 opacity-0 transition-opacity group-hover:opacity-100">
          <IconBtn title="打开 1D 聊天（点卡片也行）" onClick={() => act.open(data.host, data.sessionId)}>
            <Maximize2 size={12} />
          </IconBtn>
          <IconBtn title="移出空间（会话照旧在，有新动静会回来）" onClick={() => act.hide(data.host, data.sessionId, data.updatedAt)}>
            <X size={12} />
          </IconBtn>
        </div>
      </div>
      {data.targeted && <SelectionBox />}
    </div>
  );
}

function IconBtn({ title, onClick, children }: { title: string; onClick: () => void; children: ReactNode }) {
  return (
    <button
      type="button"
      title={title}
      onClick={(e) => {
        e.stopPropagation();
        onClick();
      }}
      className="motion-colors flex size-6 items-center justify-center rounded-md text-ink-4 hover:bg-[#e0dfff] hover:text-[#4a47b1]"
    >
      {children}
    </button>
  );
}

// ---- TODO（卡片右边分叉出去，一项一个小手绘框） ----

export type TodoNodeData = {
  host: string;
  sessionId: string;
  text: string;
  status: TodoStatus;
  /** 「还有 N 项」那个（text 为空）。 */
  more: number;
  dimmed: boolean;
};
export type TodoNode = Node<TodoNodeData, "todo">;

function TodoMark({ status }: { status: TodoStatus }) {
  const color = TODO_TONES[status].stroke;
  if (status === "completed") return <Check size={13} strokeWidth={2.6} style={{ color }} className="shrink-0" />;
  if (status === "awaiting_user") return <MessageCircleQuestion size={13} style={{ color }} className="shrink-0" />;
  if (status === "cancelled") return <X size={13} style={{ color }} className="shrink-0" />;
  return <span className={`size-2 shrink-0 rounded-full ${status === "in_progress" ? "animate-pulse" : ""}`} style={{ background: color }} />;
}

export const TodoCard = memo(function TodoCard({ data }: NodeProps<TodoNode>) {
  const act = useActions();
  const tone = TODO_TONES[data.status];
  return (
    <button
      type="button"
      title={data.more ? `还有 ${data.more} 项，点开看对话` : `${tone.label}：${data.text}`}
      onClick={(e) => {
        e.stopPropagation();
        act.open(data.host, data.sessionId);
      }}
      className={`nodrag relative flex items-center gap-2 px-2.5 text-left transition-opacity ${data.dimmed ? "opacity-30" : ""}`}
      style={{ width: TODO_W, height: TODO_H }}
    >
      <RoughShape
        width={TODO_W}
        height={TODO_H}
        seed={seedOf(`${data.sessionId}/todo/${data.text || data.more}`)}
        stroke={data.more ? LINE_SOFT : tone.stroke}
        strokeWidth={STROKE.branch}
        roughness={ROUGHNESS.branch}
        radius={8}
        hachure={data.more ? undefined : tone.hachure}
        hachureGap={5}
        dashed={tone.dashed}
      />
      <Handle type="target" position={Position.Left} id="in" isConnectable={false} className={HIDE_HANDLE} />
      {data.more ? (
        <span className={`relative ${TYPE.handLabel}`}>+{data.more} 项</span>
      ) : (
        <>
          <span className="relative flex w-3.5 justify-center">
            <TodoMark status={data.status} />
          </span>
          <span className={`relative min-w-0 flex-1 truncate ${TYPE.body} ${tone.done ? "text-ink-4 line-through" : data.status === "in_progress" ? "font-medium text-ink" : ""}`}>
            {data.text}
          </span>
        </>
      )}
    </button>
  );
});

// ---- 子代理（卡片下面一排手绘椭圆，和 TODO 同一套样式） ----

export type AgentNodeData = {
  host: string;
  sessionId: string;
  /** `null` = 「还有 N 个」那个。 */
  agentId: string | null;
  role: string;
  description: string;
  status: SubagentStatus;
  doing: string | null;
  /** 「还有 N 个」。 */
  more: number;
  dimmed: boolean;
};
export type AgentNode = Node<AgentNodeData, "agent">;

export const AgentCard = memo(function AgentCard({ data }: NodeProps<AgentNode>) {
  const act = useActions();
  const tone = AGENT_TONES[data.status];
  const title =
    data.agentId === null
      ? `还有 ${data.more} 个子代理，点开看全部`
      : `${data.role}（${tone.label}）${data.description ? `：${data.description}` : ""}${data.doing ? ` · ${data.doing}` : ""}`;
  return (
    <button
      type="button"
      title={title}
      onClick={(e) => {
        e.stopPropagation();
        act.openAgent(data.host, data.sessionId, data.agentId);
      }}
      className={`nodrag relative flex flex-col items-center justify-center px-3 text-center transition-opacity ${data.dimmed ? "opacity-30" : ""}`}
      style={{ width: AGENT_W, height: AGENT_H }}
    >
      <RoughShape
        shape="ellipse"
        width={AGENT_W}
        height={AGENT_H}
        seed={seedOf(`${data.sessionId}/${data.agentId ?? "more"}`)}
        stroke={tone.stroke}
        strokeWidth={STROKE.branch}
        roughness={ROUGHNESS.branch}
        hachure={tone.hachure}
        hachureGap={5}
      />
      <Handle type="target" position={Position.Top} id="in" isConnectable={false} className={HIDE_HANDLE} />
      {data.agentId === null ? (
        <span className={`relative ${TYPE.handLabel}`}>+{data.more}</span>
      ) : (
        <>
          <span className="relative block max-w-full truncate text-[11px] font-semibold leading-tight text-ink">{data.role}</span>
          <span className="relative block max-w-full truncate text-[10px] leading-tight text-ink-4">{data.doing ?? tone.label}</span>
        </>
      )}
    </button>
  );
});

/** 卡片上直接处理的那条交互：权限直接允许 / 拒绝；提问、表单要点开了答。 */
function PendingRow({ host, sessionId, item }: { host: string; sessionId: string; item: PendingItem }) {
  const act = useActions();
  const box = "relative flex flex-1 flex-col justify-between gap-1.5 rounded-[10px] bg-[#fff9db] px-2.5 py-2";
  // 处理条填满卡片中间那一段（卡片高 − 头 − 分隔 − 脚 − 内边距）。
  const outline = (
    <RoughShape width={CARD_W - 32} height={CARD_H - 114} seed={seedOf(`${sessionId}/pending`)} stroke={TONES.waiting.stroke} strokeWidth={STROKE.branch} radius={10} />
  );
  if (item.kind !== "permission") {
    return (
      <div className={box}>
        {outline}
        <span className="relative line-clamp-2 text-[12px] text-ink-2">{item.kind === "question" ? "有问题等你回答" : `${item.server} 要你填一张表`}</span>
        <button
          type="button"
          onClick={(e) => {
            e.stopPropagation();
            act.open(host, sessionId);
          }}
          className="nodrag nopan motion-colors relative self-start rounded-full bg-[#f08c00] px-3 py-1 text-[12px] font-medium text-white hover:bg-[#e8590c]"
        >
          去处理
        </button>
      </div>
    );
  }
  const resolve = (allow: boolean) => gatewayStore(host)?.resolvePermission(sessionId, allow);
  return (
    <div className={box}>
      {outline}
      <span className="relative line-clamp-2 break-all text-[12px]">
        <span className="font-semibold text-[#b45309]">请求批准 · {item.toolName}</span> <span className="text-ink-3">{item.summary}</span>
      </span>
      <div className="nodrag nopan relative flex gap-1.5">
        <button
          type="button"
          onClick={(e) => {
            e.stopPropagation();
            resolve(false);
          }}
          className="motion-colors rounded-full border border-[#ffc9c9] bg-white px-3 py-1 text-[12px] font-medium text-[#c92a2a] hover:bg-[#fff5f5]"
        >
          拒绝
        </button>
        <button
          type="button"
          onClick={(e) => {
            e.stopPropagation();
            resolve(true);
          }}
          className="motion-colors rounded-full bg-[#2f9e44] px-3 py-1 text-[12px] font-medium text-white hover:bg-[#2b8a3e]"
        >
          允许
        </button>
      </div>
    </div>
  );
}

