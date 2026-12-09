// 画布上的节点：会话卡，和从它分叉出去的 TODO（右）、应用卡（右下：浏览器 / 桌面 / MCP）、子代理（下）。
// 节点自己订阅它那一台 store 里这个会话的派生值：流式增量只让这一张卡重画。
// 缩放分级：缩到 FAR_ZOOM 以下只剩放大的字（短名、标题、状态），不画框；往上是完整卡。
// 字、颜色、线全从 theme.ts 取（规则见 STYLE.md），这里不另写一套。

import { createContext, memo, useContext, useEffect, useRef, useState, useSyncExternalStore, type MouseEvent, type ReactNode } from "react";
import { Handle, NodeResizer, Position, useViewportStore, type Node, type NodeProps } from "@xyflow/react";
import { Brain, Check, GripHorizontal, Maximize2, MessageCircleQuestion, MessageSquareText, X } from "lucide-react";
import { pendingItems, type PendingItem, type SubagentStatus, type ThreadState, type TurnItem } from "dock-core";
import { basename, gatewayStore, type DockStore } from "../../dock/store";
import { calledTool } from "../../components/toolCall";
import { specFor, todoItems, type TodoStatus } from "../../components/tools/specs";
import { formatElapsed } from "../../components/chrome";
import type { CardStatus } from "./hosts";
import { AGENT_H, AGENT_W, APP_H, APP_W, BROWSER_H, BROWSER_W, CARD_H, CARD_W, CUA_H, EMBED_H, EMBED_W, TODO_H, TODO_W } from "./layout";
import { BrowserPanel } from "../../components/BrowserPanel";
import { panelFor } from "../registry";
import { roughLine, RoughShape, seedOf } from "./rough";
import { StampIcon, stampForTool, type StampId } from "./stamps";
import { AGENT_TONES, APP_TONES, hostColor as hostColorOf, INK, LINE_SOFT, PRIMARY, ROUGHNESS, STROKE, TODO_TONES, TONES, TYPE } from "./theme";

export { INK, PRIMARY, TONES } from "./theme";

/** 缩到这以下只剩字（15%）。 */
export const FAR_ZOOM = 0.15;

// ---- 卡片要的动作（画布给，节点不认识 App） ----

export interface WorkspaceActions {
  /** 设成底部输入框的目标（发给这个会话）。 */
  target: (host: string, sessionId: string) => void;
  /** 进 1D 聊天视图。 */
  open: (host: string, sessionId: string) => void;
  hide: (host: string, sessionId: string, updatedAt: number) => void;
  /** 在 1D 视图里打开一个子代理（`agentId` 为 null = 那个会话本身）。 */
  openAgent: (host: string, sessionId: string, agentId: string | null) => void;
  /** 关掉一张分叉出去的卡（`sig` 变了——有新动静——再出来）。 */
  closeBranch: (host: string, sessionId: string, branch: string, sig: string) => void;
  /** 拉完一张分叉卡的大小（连同位置，左上角拉会挪位置）。 */
  resizeBranch: (host: string, sessionId: string, branch: string, box: { x: number; y: number; width: number; height: number }) => void;
}

const noop = () => {};
export const ActionsContext = createContext<WorkspaceActions>({ target: noop, open: noop, hide: noop, openAgent: noop, closeBranch: noop, resizeBranch: noop });

/** 分叉卡的共有字段：分叉键、关掉时记的签名。 */
type BranchData = { host: string; sessionId: string; branch: string; sig: string };

/**
 * 拉大小的手柄（Excalidraw 那样的四角小方块，悬停才出来）：拉完记下大小和位置。
 * 卡片里的东西跟着重排（浏览器 / App 界面按新大小铺满）。
 */
function Resizer({ data, minW, minH }: { data: BranchData; minW: number; minH: number }) {
  const act = useActions();
  return (
    <NodeResizer
      minWidth={minW}
      minHeight={minH}
      color={PRIMARY}
      handleClassName="sw-resize-handle"
      lineClassName="sw-resize-line"
      onResizeEnd={(_e, p) => act.resizeBranch(data.host, data.sessionId, data.branch, p)}
    />
  );
}

/**
 * 分叉出去的卡片外面一层：悬停出来右上角一个 ×（关掉这张卡）。卡片本身能整张拖
 * （浏览器卡只认头上那条拖手，里面要留给网页操作）。
 */
function Closable({ data, children }: { data: BranchData; children: ReactNode }) {
  const act = useActions();
  return (
    <div className="group/branch relative">
      {children}
      <button
        type="button"
        title="关掉这张卡（有新动静会再出来）"
        onClick={(e) => {
          e.stopPropagation();
          act.closeBranch(data.host, data.sessionId, data.branch, data.sig);
        }}
        className="nodrag nopan motion-colors absolute -right-2 -top-2 z-10 flex size-5 items-center justify-center rounded-full border border-[#1e1e1e33] bg-white text-ink-4 opacity-0 shadow-sm transition-opacity hover:border-[#6965db] hover:text-[#6965db] group-hover/branch:opacity-100"
      >
        <X size={11} />
      </button>
    </div>
  );
}
const useActions = () => useContext(ActionsContext);

export const statusColor = (s: CardStatus) => TONES[s].stroke;
export const hostColor = (host: string) => hostColorOf(host, seedOf);
export const agentColor = (s: SubagentStatus) => AGENT_TONES[s].stroke;
export const todoColor = (s: TodoStatus) => TODO_TONES[s].stroke;
export const appColor = (k: AppKind) => APP_TONES[k].stroke;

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
  /** 用过的应用（浏览器 / 桌面 / 每个别的 MCP 服务一项），最近用的在前。 */
  apps: AppUse[];
}

export type AppKind = "browser" | "cua" | "mcp";

/** 一个会话用过的一种应用：最近两次调用、最新截图、浏览器的当前地址。 */
export interface AppUse {
  kind: AppKind;
  /** MCP 服务名（浏览器 / 桌面也填，方便显示）。 */
  server: string;
  calls: number;
  running: boolean;
  /** 最近两次调用，新的在前。 */
  recent: ToolItem[];
  /** 浏览器最后到的地址。 */
  url: string | null;
  /** 最新一张截图（哪次调用的第几张）。 */
  shot: { itemId: string; index: number; width: number; height: number } | null;
  /** 最近一次调用的开始时间（排序用）。 */
  at: number;
}

/** 工具名 → 属于哪种应用；不是 MCP / 浏览器 / 桌面的回 null。 */
export function appOf(name: string): { kind: AppKind; server: string } | null {
  if (name.startsWith("browser_") || name.startsWith("mcp_browser__")) return { kind: "browser", server: "browser" };
  if (name === "computer" || name.startsWith("mcp_cua-driver__")) return { kind: "cua", server: "cua-driver" };
  const m = name.match(/^mcp_(.+?)__/);
  return m ? { kind: "mcp", server: m[1] } : null;
}

function appsOf(thread: ThreadState): AppUse[] {
  const map = new Map<string, AppUse>();
  for (const turn of thread.turns) {
    for (const it of turn.items) {
      if (it.kind !== "tool") continue;
      const call = calledTool(it);
      const app = appOf(call.name);
      if (!app) continue;
      const key = `${app.kind}:${app.server}`;
      const use = map.get(key) ?? { ...app, calls: 0, running: false, recent: [], url: null, shot: null, at: 0 };
      use.calls += 1;
      use.running = it.status === "running";
      use.recent = [it, ...use.recent].slice(0, 2);
      use.at = it.startedAt;
      if (app.kind === "browser") {
        const url = typeof call.args.url === "string" ? call.args.url : it.output.match(/(?:opened|navigated(?: back)? to) (\S+)/)?.[1];
        if (url) use.url = url;
      }
      const img = it.images[it.images.length - 1];
      if (img) use.shot = { itemId: it.id, index: img.index, width: img.width, height: img.height };
      map.set(key, use);
    }
  }
  return [...map.values()].sort((a, b) => b.at - a.at);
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
    apps: appsOf(thread),
  };
  liveCache.set(thread, live);
  return live;
}

const EMPTY_LIVE: Live = { loaded: false, startedAt: null, steps: 0, actions: [], pending: null, todos: [], apps: [] };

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

/** 连线的挂点（看不见、不能手拉）：来源线从左进右出，TODO 从右边、应用从右下、子代理从底下分叉。 */
function Anchors() {
  return (
    <>
      <Handle type="target" position={Position.Left} id="in" isConnectable={false} className={HIDE_HANDLE} />
      <Handle type="source" position={Position.Right} id="out" isConnectable={false} className={HIDE_HANDLE} />
      <Handle type="source" position={Position.Right} id="todos" isConnectable={false} className={HIDE_HANDLE} />
      <Handle type="source" position={Position.Bottom} id="agents" isConnectable={false} className={HIDE_HANDLE} />
      <Handle type="source" position={Position.Right} id="apps" isConnectable={false} className={HIDE_HANDLE} style={{ top: CARD_H - 28 }} />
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
  // 缩到 10% 以下字也跟着变小：不然最小那几档字比卡片间距还大，互相压。
  const px = (screen: number) => Math.round(screen / Math.max(zoom, 0.1));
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

export type TodoNodeData = BranchData & {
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

export const TodoCard = memo(function TodoCard({ data, width, height }: NodeProps<TodoNode>) {
  const act = useActions();
  const tone = TODO_TONES[data.status];
  const w = width ?? TODO_W;
  const h = height ?? TODO_H;
  return (
    <Closable data={data}>
    <button
      type="button"
      title={data.more ? `还有 ${data.more} 项，点开看对话` : `${tone.label}：${data.text}`}
      onClick={(e) => {
        e.stopPropagation();
        act.open(data.host, data.sessionId);
      }}
      className={`relative flex items-center gap-2 px-2.5 text-left transition-opacity ${data.dimmed ? "opacity-30" : ""}`}
      style={{ width: w, height: h }}
    >
      <Resizer data={data} minW={120} minH={26} />
      <RoughShape
        width={w}
        height={h}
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
    </Closable>
  );
});

// ---- 应用卡（右下分叉：浏览器、桌面各一张定制的，别的 MCP 服务一张通用的） ----

export type AppNodeData = BranchData & {
  /** `null` = 「还有 N 个应用」那张。 */
  use: AppUse | null;
  more: number;
  dimmed: boolean;
  /** 这台是前台网关：浏览器卡才能挂真浏览器（浏览器面板认前台 store）。 */
  foreground: boolean;
  /** 带界面的 MCP App：它的面板 kind（`mcp-app:<server>:<uri>`），卡片里直接挂那个界面。 */
  panel: string | null;
};
export type AppNode = Node<AppNodeData, "app">;

const shotCache = new Map<string, string>();

/** 工具结果里的截图（按需取像素，按 主机 / 会话 / 调用 / 第几张 缓存）。取不到就不画。 */
function Shot({ host, sessionId, shot, fit = "cover" }: { host: string; sessionId: string; shot: NonNullable<AppUse["shot"]>; fit?: "cover" | "contain" }) {
  const key = `${host}\u0000${sessionId}\u0000${shot.itemId}\u0000${shot.index}`;
  const [src, setSrc] = useState<string | null>(() => shotCache.get(key) ?? null);
  useEffect(() => {
    if (shotCache.has(key)) return setSrc(shotCache.get(key)!);
    let alive = true;
    gatewayStore(host)
      ?.client.call<{ mimeType: string; data: string }>("item/image", { threadId: sessionId, itemId: shot.itemId, index: shot.index })
      .then((r) => {
        const url = `data:${r.mimeType};base64,${r.data}`;
        shotCache.set(key, url);
        if (alive) setSrc(url);
      })
      .catch(() => {});
    return () => {
      alive = false;
    };
  }, [key, host, sessionId, shot.itemId, shot.index]);
  return src ? (
    <img src={src} alt="" className={`enter-fade size-full ${fit === "cover" ? "object-cover object-top" : "object-contain"}`} />
  ) : (
    <span className="block size-full bg-[#f1f3f5]" />
  );
}

/** 一次调用写成一行：动词 + 内容。 */
function CallLine({ item, strong = false }: { item: ToolItem; strong?: boolean }) {
  const call = calledTool(item);
  const spec = specFor(call.name, call.args, item.output);
  return (
    <span className="flex min-w-0 items-center gap-1.5">
      <span className={`shrink-0 ${strong ? TYPE.bodyStrong : TYPE.body}`}>{spec.verb}</span>
      <span className={`min-w-0 truncate ${spec.summary ? TYPE.body : TYPE.mono}`}>{spec.summary ?? spec.detail}</span>
    </span>
  );
}

/** 分叉卡的头：手绘图标、手写名字、调用次数、在跑 / 出错点。`drag` = 这一条是拖手。 */
function AppHead({ use, drag = false, extra }: { use: AppUse; drag?: boolean; extra?: ReactNode }) {
  const tone = APP_TONES[use.kind];
  const name = use.kind === "mcp" ? use.server : tone.label;
  return (
    <div className={`relative flex h-5 min-w-0 shrink-0 items-center gap-1.5 ${drag ? "sw-drag cursor-grab active:cursor-grabbing" : ""}`}>
      <StampIcon id={tone.stamp} height={18} />
      <span className={`min-w-0 truncate ${TYPE.handLabel}`} style={{ color: tone.stroke }}>
        {name}
      </span>
      <span className="flex-1" />
      {extra}
      <span className={TYPE.meta}>{use.calls} 次</span>
      {use.running ? (
        <span className="size-1.5 animate-pulse rounded-full" style={{ background: TONES.running.stroke }} />
      ) : (
        use.recent[0]?.status === "failed" && <span title="最近一次调用出错了" className="size-1.5 rounded-full" style={{ background: TONES.failed.stroke }} />
      )}
    </div>
  );
}

/**
 * 桌面的实时画面（desktop/view，和桌面面板同一个接口）：只看不操作。
 * 网关不支持 / 连不上就退回最新一张截图。
 */
function DesktopScreen({ host, sessionId, fallback }: { host: string; sessionId: string; fallback: ReactNode }) {
  const img = useRef<HTMLImageElement>(null);
  const [live, setLive] = useState(false);
  useEffect(() => {
    const client = gatewayStore(host)?.client;
    if (!client || !client.capabilities.desktopView) return;
    let alive = true;
    let viewId: string | null = null;
    let got = false;
    const off = client.onNotification((n) => {
      if (n.method !== "desktop/view/frame") return;
      const p = n.params as Record<string, unknown>;
      if (p.threadId !== sessionId || (viewId && p.viewId !== viewId)) return;
      if (img.current) img.current.src = `data:${typeof p.mime === "string" ? p.mime : "image/png"};base64,${p.data}`;
      if (!got) {
        got = true;
        setLive(true);
      }
    });
    client.call<{ viewId: string }>("desktop/view/open", { threadId: sessionId, maxDimension: 720 }).then(
      (r) => {
        if (!alive) client.call("desktop/view/close", { viewId: r.viewId }).catch(() => {});
        else viewId = r.viewId;
      },
      () => {},
    );
    return () => {
      alive = false;
      off();
      if (viewId) client.call("desktop/view/close", { viewId }).catch(() => {});
    };
  }, [host, sessionId]);
  return (
    <div className="relative size-full bg-[#1e1e1e]">
      <img ref={img} alt="" className={`size-full object-contain ${live ? "" : "hidden"}`} />
      {!live && fallback}
    </div>
  );
}

export const AppCard = memo(function AppCard({ data, width, height }: NodeProps<AppNode>) {
  const act = useActions();
  const use = data.use;
  const open = (e: MouseEvent) => {
    e.stopPropagation();
    act.open(data.host, data.sessionId);
  };
  if (!use) {
    return (
      <Closable data={data}>
        <button type="button" onClick={open} className={`relative flex items-center justify-center ${data.dimmed ? "opacity-30" : ""}`} style={{ width: 88, height: 40 }}>
          <RoughShape width={88} height={40} seed={seedOf(`${data.sessionId}/apps/more`)} stroke={LINE_SOFT} strokeWidth={STROKE.branch} roughness={ROUGHNESS.branch} radius={8} />
          <Handle type="target" position={Position.Top} id="in" isConnectable={false} className={HIDE_HANDLE} />
          <span className={`relative ${TYPE.handLabel}`}>+{data.more} 个</span>
        </button>
      </Closable>
    );
  }
  if (use.kind === "browser") return <BrowserBranch data={data} use={use} w={width ?? BROWSER_W} h={height ?? BROWSER_H} />;
  if (data.panel && data.foreground) return <EmbedBranch data={data} use={use} kind={data.panel} w={width ?? EMBED_W} h={height ?? EMBED_H} />;
  const tone = APP_TONES[use.kind];
  const w = width ?? APP_W;
  const h = height ?? (use.kind === "cua" ? CUA_H : APP_H);
  return (
    <Closable data={data}>
      <div
        title={use.kind === "cua" ? "桌面画面（只看）" : `${use.server} · ${use.calls} 次调用 · 双击看对话`}
        onDoubleClick={open}
        className={`relative flex flex-col gap-1.5 rounded-[10px] bg-white px-2.5 pb-2.5 pt-2 shadow-[0_4px_14px_rgba(0,0,0,0.05)] transition-opacity ${data.dimmed ? "opacity-30" : ""}`}
        style={{ width: w, height: h }}
      >
        <Resizer data={data} minW={160} minH={use.kind === "cua" ? 110 : 90} />
        <RoughShape width={w} height={h} seed={seedOf(`${data.sessionId}/app/${use.kind}/${use.server}`)} stroke={tone.stroke} strokeWidth={STROKE.branch} roughness={ROUGHNESS.branch} radius={10} />
        <Handle type="target" position={Position.Left} id="in" isConnectable={false} className={HIDE_HANDLE} />
        <AppHead use={use} />
        {use.kind === "cua" ? (
          // 桌面：只放画面（实时，退回最新截图），不放操作。
          <div className="relative min-h-0 flex-1 overflow-hidden rounded-[6px] border-2 border-[#1e1e1e]">
            <DesktopScreen
              host={data.host}
              sessionId={data.sessionId}
              fallback={
                use.shot ? (
                  <Shot host={data.host} sessionId={data.sessionId} shot={use.shot} fit="contain" />
                ) : (
                  <span className="flex size-full items-center justify-center text-[11px] text-white/60">还没有画面</span>
                )
              }
            />
          </div>
        ) : (
          // 别的 MCP：最近两次调用，一行一个。
          <div className="relative flex min-h-0 flex-1 flex-col justify-center gap-1.5 rounded-[6px] px-0.5" style={{ background: tone.soft }}>
            {use.recent.map((it, i) => (
              <div key={it.id} className={`px-1.5 ${i ? "opacity-55" : ""}`}>
                <CallLine item={it} strong={i === 0} />
              </div>
            ))}
          </div>
        )}
      </div>
    </Closable>
  );
});

/**
 * 带界面的 MCP App 卡（白板这类）：卡片里挂的就是那个 App 的界面（和经典右侧面板同一个组件，
 * 面板自带的头栏藏掉，换成画布的手绘头），能直接在里面画、改；同一项目里 Agent 的调用照样送进来。
 * 只有头上一条是拖手，里面 nodrag / nopan / nowheel 留给界面。
 */
function EmbedBranch({ data, use, kind, w, h }: { data: AppNodeData; use: AppUse; kind: string; w: number; h: number }) {
  const act = useActions();
  const Panel = panelFor(kind)?.Panel;
  const close = () => act.closeBranch(data.host, data.sessionId, data.branch, data.sig);
  const tone = APP_TONES.mcp;
  return (
    <div
      className={`relative flex flex-col gap-1.5 rounded-[12px] bg-white p-2 shadow-[0_8px_24px_rgba(0,0,0,0.07)] transition-opacity ${data.dimmed ? "opacity-30" : ""}`}
      style={{ width: w, height: h }}
    >
      <Resizer data={data} minW={320} minH={240} />
      <RoughShape width={w} height={h} seed={seedOf(`${data.sessionId}/embed/${kind}`)} stroke={tone.stroke} strokeWidth={STROKE.branch} roughness={ROUGHNESS.branch} radius={12} />
      <Handle type="target" position={Position.Left} id="in" isConnectable={false} className={HIDE_HANDLE} />
      <div className="flex items-center gap-1 px-1">
        <div className="min-w-0 flex-1">
          <AppHead use={use} drag extra={<GripHorizontal size={13} className="text-ink-5" />} />
        </div>
        <button
          type="button"
          title="关掉这张卡"
          onClick={close}
          className="nodrag nopan motion-colors flex size-5 shrink-0 items-center justify-center rounded text-ink-4 hover:bg-[#f1f0ff] hover:text-[#6965db]"
        >
          <X size={12} />
        </button>
      </div>
      <div className="sw-embed nodrag nopan nowheel relative flex min-h-0 flex-1 overflow-hidden rounded-[8px] border border-[#1e1e1e1f]">
        {Panel ? <Panel kind={kind} sessionId={data.sessionId} onClose={close} lead={null} controls={null} /> : null}
      </div>
    </div>
  );
}

/**
 * 浏览器卡：里面挂的就是经典界面的浏览器面板（实时画面、地址栏、接手操作、标签页），能直接点能打字；
 * 只有头上那条是拖手（nodrag / nopan / nowheel 把里面的指针、滚轮都留给网页）。
 * 浏览器面板认前台网关：别的主机上的会话先放最新截图，点「切过去」再操作。
 */
function BrowserBranch({ data, use, w, h }: { data: AppNodeData; use: AppUse; w: number; h: number }) {
  const act = useActions();
  const tone = APP_TONES.browser;
  return (
    <div
      className={`relative flex flex-col gap-1.5 rounded-[12px] bg-white p-2 shadow-[0_8px_24px_rgba(0,0,0,0.07)] transition-opacity ${data.dimmed ? "opacity-30" : ""}`}
      style={{ width: w, height: h }}
    >
      <Resizer data={data} minW={360} minH={260} />
      <RoughShape width={w} height={h} seed={seedOf(`${data.sessionId}/browser`)} stroke={tone.stroke} strokeWidth={STROKE.branch} roughness={ROUGHNESS.branch} radius={12} />
      <Handle type="target" position={Position.Left} id="in" isConnectable={false} className={HIDE_HANDLE} />
      <div className="px-1">
        <AppHead use={use} drag extra={<GripHorizontal size={13} className="text-ink-5" />} />
      </div>
      <div className="nodrag nopan nowheel relative flex min-h-0 flex-1 overflow-hidden rounded-[8px] border border-[#1e1e1e26] bg-white">
        {data.foreground ? (
          <BrowserPanel sessionId={data.sessionId} onClose={() => act.closeBranch(data.host, data.sessionId, data.branch, data.sig)} />
        ) : (
          <div className="relative flex size-full flex-col">
            {use.shot ? <Shot host={data.host} sessionId={data.sessionId} shot={use.shot} /> : <span className="flex-1 bg-[#f8f9fa]" />}
            <button
              type="button"
              onClick={() => act.target(data.host, data.sessionId)}
              className="sw-island motion-colors absolute bottom-3 left-1/2 -translate-x-1/2 rounded-[8px] bg-white px-3 py-1.5 text-[12px] text-ink-2 hover:text-[#6965db]"
            >
              切到这台 Dock 再操作
            </button>
          </div>
        )}
      </div>
    </div>
  );
}

// ---- 子代理（卡片下面一排手绘椭圆，和 TODO 同一套样式） ----

export type AgentNodeData = BranchData & {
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

export const AgentCard = memo(function AgentCard({ data, width, height }: NodeProps<AgentNode>) {
  const w = width ?? AGENT_W;
  const h = height ?? AGENT_H;
  const act = useActions();
  const tone = AGENT_TONES[data.status];
  const title =
    data.agentId === null
      ? `还有 ${data.more} 个子代理，点开看全部`
      : `${data.role}（${tone.label}）${data.description ? `：${data.description}` : ""}${data.doing ? ` · ${data.doing}` : ""}`;
  return (
    <Closable data={data}>
    <button
      type="button"
      title={title}
      onClick={(e) => {
        e.stopPropagation();
        act.openAgent(data.host, data.sessionId, data.agentId);
      }}
      className={`relative flex flex-col items-center justify-center px-3 text-center transition-opacity ${data.dimmed ? "opacity-30" : ""}`}
      style={{ width: w, height: h }}
    >
      <Resizer data={data} minW={72} minH={32} />
      <RoughShape
        shape="ellipse"
        width={w}
        height={h}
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
    </Closable>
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

